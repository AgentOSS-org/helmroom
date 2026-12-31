use std::ffi::OsStr;
use std::fs;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use helmroom_core::contract::DEFAULT_APP_PORT;
use helmroom_core::error::{CaptainError, ErrorCode};
use helmroom_core::security::{is_explicit_loopback_host, redact_secrets, validate_cli_url};
use reqwest::Client;
use reqwest::redirect::Policy;
use serde::Deserialize;
use serde_json::json;
use url::Url;

use crate::config::{OpenWith, default_url, is_same_url};

pub(crate) const APP_IDENTIFIER: &str = "org.agentoss.helmroom";
const HEALTHZ_PROBE_TIMEOUT: Duration = Duration::from_millis(500);
const DAEMON_START_POLL_INTERVAL_MS: u64 = 100;
const DAEMON_START_TIMEOUT_SECS: u64 = 12;
const MAX_HEALTHZ_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone)]
pub struct OpenOptions {
    pub url_override: Option<String>,
    pub listen: SocketAddr,
    pub data_dir: Option<PathBuf>,
    /// What was asked for with a flag or saved by the setup. Without either, the app if there is one.
    pub open_with: Option<OpenWith>,
    pub json_mode: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LaunchOutcome {
    Desktop,
    Browser,
    None,
}

impl LaunchOutcome {
    fn as_str(self) -> &'static str {
        match self {
            Self::Desktop => "desktop",
            Self::Browser => "browser",
            Self::None => "none",
        }
    }
}

#[derive(Debug, Deserialize)]
struct HealthzPayload {
    ok: bool,
    #[serde(default)]
    version: String,
}

#[must_use]
pub fn default_open_listen() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], DEFAULT_APP_PORT))
}

#[must_use]
pub(crate) fn clean_current_exe_path(exe: &Path) -> PathBuf {
    // why: on Linux, replacing an active binary causes /proc/self/exe to report a trailing " (deleted)" suffix
    let raw = exe.to_string_lossy();
    if let Some(stripped) = raw.strip_suffix(" (deleted)") {
        return PathBuf::from(stripped);
    }
    exe.to_path_buf()
}

#[must_use]
fn helmroomd_bin_name() -> &'static str {
    if cfg!(windows) {
        "helmroomd.exe"
    } else {
        "helmroomd"
    }
}

#[must_use]
fn desktop_bin_name() -> &'static str {
    if cfg!(windows) {
        "helmroom-desktop.exe"
    } else {
        "helmroom-desktop"
    }
}

#[must_use]
fn user_home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if let Some(profile) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(profile));
        }
    }
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

#[must_use]
fn resolve_helmroomd_binary_from(
    env_helmroomd: Option<&str>,
    env_captaind: Option<&str>,
    current_exe: Option<&Path>,
    home_dir: Option<&Path>,
    path_var: Option<&OsStr>,
) -> Option<PathBuf> {
    for candidate_raw in [env_helmroomd, env_captaind].into_iter().flatten() {
        let trimmed = candidate_raw.trim();
        if !trimmed.is_empty() {
            let candidate = PathBuf::from(trimmed);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    let bin_name = helmroomd_bin_name();
    if let Some(exe) = current_exe {
        let cleaned = clean_current_exe_path(exe);
        if let Some(dir) = cleaned.parent() {
            let sibling = dir.join(bin_name);
            if sibling.is_file() {
                return Some(sibling);
            }
        }
    }
    if let Some(home) = home_dir {
        let local_bin = home.join(".local").join("bin").join(bin_name);
        if local_bin.is_file() {
            return Some(local_bin);
        }
    }
    if let Some(paths) = path_var {
        for dir in std::env::split_paths(paths) {
            let candidate = dir.join(bin_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

#[must_use]
pub fn resolve_helmroomd_binary() -> Option<PathBuf> {
    let env_helmroomd = std::env::var("HELMROOMD_BIN").ok();
    let env_captaind = std::env::var("CAPTAIND_BIN").ok();
    let current_exe = std::env::current_exe().ok();
    let home_dir = user_home_dir();
    let path_var = std::env::var_os("PATH");
    resolve_helmroomd_binary_from(
        env_helmroomd.as_deref(),
        env_captaind.as_deref(),
        current_exe.as_deref(),
        home_dir.as_deref(),
        path_var.as_deref(),
    )
}

#[must_use]
fn resolve_desktop_binary_from(
    current_exe: Option<&Path>,
    home_dir: Option<&Path>,
    path_var: Option<&OsStr>,
) -> Option<PathBuf> {
    let bin_name = desktop_bin_name();
    if let Some(exe) = current_exe {
        let cleaned = clean_current_exe_path(exe);
        if let Some(dir) = cleaned.parent() {
            let sibling = dir.join(bin_name);
            if sibling.is_file() {
                return Some(sibling);
            }
        }
    }
    if let Some(home) = home_dir {
        let local_bin = home.join(".local").join("bin").join(bin_name);
        if local_bin.is_file() {
            return Some(local_bin);
        }
    }
    if let Some(paths) = path_var {
        for dir in std::env::split_paths(paths) {
            let candidate = dir.join(bin_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

#[must_use]
fn resolve_desktop_binary() -> Option<PathBuf> {
    let current_exe = std::env::current_exe().ok();
    let home_dir = user_home_dir();
    let path_var = std::env::var_os("PATH");
    resolve_desktop_binary_from(
        current_exe.as_deref(),
        home_dir.as_deref(),
        path_var.as_deref(),
    )
}

/// The windows this computer can show Helmroom in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Windows {
    pub has_desktop_app: bool,
    /// Whether there is a screen to show one on.
    pub has_screen: bool,
}

impl Windows {
    pub fn here() -> Self {
        Self {
            has_desktop_app: resolve_desktop_binary().is_some(),
            has_screen: has_graphical_session(),
        }
    }

    /// Why the Helmroom at `url` cannot be shown in this one here.
    pub fn problem(self, with: OpenWith, url: &str) -> Option<&'static str> {
        match with {
            OpenWith::Terminal => None,
            _ if !self.has_screen => Some("there is no screen here"),
            OpenWith::Desktop if !self.has_desktop_app => Some("the app is not installed"),
            // why: the app has this one address built in, so at any other one it would show another Helmroom or start one
            OpenWith::Desktop if !is_same_url(url, &default_url()) => {
                Some("the app only opens port 7710 of this computer")
            }
            OpenWith::Desktop | OpenWith::Browser => None,
        }
    }

    /// What to open the Helmroom at `url` with: what was asked for, or the next best that works here.
    pub fn best(self, wanted: Option<OpenWith>, url: &str) -> OpenWith {
        let first = wanted.unwrap_or(OpenWith::Desktop);
        [first, OpenWith::Browser]
            .into_iter()
            .find(|with| self.problem(*with, url).is_none())
            .unwrap_or(OpenWith::Terminal)
    }
}

/// Shows the Helmroom at `url`, and returns what it is shown in.
pub(crate) fn launch(url: &str, wanted: Option<OpenWith>) -> LaunchOutcome {
    let with = Windows::here().best(wanted, url);
    if with == OpenWith::Desktop
        && let Some(desktop_bin) = resolve_desktop_binary()
        && spawn_detached_desktop(&desktop_bin).is_ok()
    {
        LaunchOutcome::Desktop
    } else if with != OpenWith::Terminal && open_in_os_browser(url) {
        LaunchOutcome::Browser
    } else {
        LaunchOutcome::None
    }
}

#[must_use]
pub(crate) fn data_dir_override() -> Option<PathBuf> {
    std::env::var_os("HELMROOM_DATA_DIR")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("CAPTAIN_DATA_DIR").filter(|v| !v.is_empty()))
        .map(PathBuf::from)
}

#[must_use]
pub(crate) fn default_daemon_data_dir() -> PathBuf {
    if let Some(override_dir) = data_dir_override() {
        return override_dir;
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join(APP_IDENTIFIER);
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(appdata) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
            return PathBuf::from(appdata).join(APP_IDENTIFIER);
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
            let xdg_path = PathBuf::from(xdg);
            if xdg_path.is_absolute() {
                return xdg_path.join(APP_IDENTIFIER);
            }
        }
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(home)
                .join(".local")
                .join("share")
                .join(APP_IDENTIFIER);
        }
    }
    PathBuf::from("./helmroom-data")
}

#[must_use]
pub(crate) fn loopback_url_to_socket_addr(url: &Url) -> Option<SocketAddr> {
    // why: `helmroomd` speaks plain http, so one that is started for an https address would never answer there
    if url.scheme() != "http" {
        return None;
    }
    let host = url
        .host_str()?
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']');
    let port = url.port_or_known_default().unwrap_or(DEFAULT_APP_PORT);
    if host.eq_ignore_ascii_case("localhost") {
        return Some(SocketAddr::from(([127, 0, 0, 1], port)));
    }
    host.parse::<IpAddr>()
        .ok()
        .filter(IpAddr::is_loopback)
        .map(|ip| SocketAddr::new(ip, port))
}

fn resolve_target_url_and_listen(
    url_override: Option<&str>,
    listen: SocketAddr,
) -> Result<(String, Option<SocketAddr>), CaptainError> {
    if let Some(raw) = url_override.map(str::trim).filter(|s| !s.is_empty()) {
        let parsed = validate_cli_url(raw)?;
        let normalized = parsed.as_str().trim_end_matches('/').to_string();
        let spawn_addr = if parsed.host_str().is_some_and(is_explicit_loopback_host) {
            loopback_url_to_socket_addr(&parsed)
        } else {
            None
        };
        return Ok((normalized, spawn_addr));
    }

    let raw = format!("http://{listen}");
    let parsed = validate_cli_url(&raw)?;
    let normalized = parsed.as_str().trim_end_matches('/').to_string();
    let spawn_addr = if parsed.host_str().is_some_and(is_explicit_loopback_host) {
        Some(listen)
    } else {
        None
    };
    Ok((normalized, spawn_addr))
}

fn normalize_version(raw: &str) -> String {
    let trimmed = raw.trim();
    let bare = trimmed.strip_prefix('v').unwrap_or(trimmed);
    if bare.is_empty() {
        env!("CARGO_PKG_VERSION").to_string()
    } else {
        bare.to_string()
    }
}

pub(crate) fn build_probe_client(
    is_loopback: bool,
    patience: Duration,
) -> Result<Client, CaptainError> {
    let mut builder = Client::builder()
        .redirect(Policy::none())
        .connect_timeout(patience)
        .timeout(patience);
    if is_loopback {
        builder = builder.no_proxy();
    }
    builder.build().map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed building healthz HTTP client: {err}"),
            "Verify system TLS certificates and network configuration.",
        )
    })
}

pub(crate) async fn probe_healthz(client: &Client, base_url: &str) -> Option<String> {
    let url = format!("{base_url}/healthz");
    let resp = client.get(&url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let bytes = resp.bytes().await.ok()?;
    if bytes.len() > MAX_HEALTHZ_BYTES {
        return None;
    }
    let payload = serde_json::from_slice::<HealthzPayload>(&bytes).ok()?;
    if payload.ok {
        Some(normalize_version(&payload.version))
    } else {
        None
    }
}

fn configure_detached(cmd: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // why: run detached child in its own process group so closing the CLI terminal never signals the background daemon or desktop app
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(helmroom_core::platform::WINDOWS_BACKGROUND);
    }
}

fn spawn_detached_daemon(
    daemon_bin: &Path,
    listen: SocketAddr,
    data_dir_arg: Option<&Path>,
    log_dir: &Path,
) -> Result<Child, CaptainError> {
    fs::create_dir_all(log_dir).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!(
                "Failed creating daemon data directory '{}': {err}",
                log_dir.display()
            ),
            "Check directory permissions or pass --data-dir <path>.",
        )
    })?;

    let mut cmd = Command::new(daemon_bin);
    cmd.args(["serve", "--listen", &listen.to_string()]);
    if let Some(dir) = data_dir_arg {
        cmd.arg("--data-dir").arg(dir);
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::null());

    if let Ok(log_file) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_dir.join("helmroomd.log"))
    {
        cmd.stderr(Stdio::from(log_file));
    } else {
        cmd.stderr(Stdio::null());
    }
    configure_detached(&mut cmd);

    cmd.spawn().map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!(
                "Failed starting detached daemon '{}': {err}",
                daemon_bin.display()
            ),
            "Verify `helmroomd` is executable and check permissions.",
        )
    })
}

fn has_graphical_session() -> bool {
    #[cfg(target_os = "linux")]
    {
        let has_display = std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());
        let has_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
        has_display || has_wayland
    }
    #[cfg(not(target_os = "linux"))]
    {
        true
    }
}

fn spawn_detached_desktop(desktop_bin: &Path) -> Result<(), std::io::Error> {
    let mut cmd = Command::new(desktop_bin);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    configure_detached(&mut cmd);
    let _child = cmd.spawn()?;
    Ok(())
}

fn open_in_os_browser(url: &str) -> bool {
    let trimmed = url.trim();
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://"))
        || trimmed.chars().any(char::is_control)
    {
        return false;
    }

    #[cfg(target_os = "linux")]
    {
        if !has_graphical_session() {
            return false;
        }
        let mut xdg = Command::new("xdg-open");
        xdg.arg(trimmed)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        configure_detached(&mut xdg);
        if xdg.spawn().is_ok() {
            return true;
        }
        let mut gio = Command::new("gio");
        gio.args(["open", trimmed])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        configure_detached(&mut gio);
        gio.spawn().is_ok()
    }

    #[cfg(target_os = "macos")]
    {
        let mut open_cmd = Command::new("open");
        open_cmd
            .arg(trimmed)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        configure_detached(&mut open_cmd);
        open_cmd.spawn().is_ok()
    }

    #[cfg(target_os = "windows")]
    {
        let mut open_cmd = Command::new("rundll32");
        open_cmd
            .args(["url.dll,FileProtocolHandler", trimmed])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        configure_detached(&mut open_cmd);
        open_cmd.spawn().is_ok()
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = trimmed;
        false
    }
}

/// The Helmroom that answers at an address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Answer {
    pub version: String,
    /// Whether it runs only since this call.
    pub is_new: bool,
}

/// The last thing `helmroomd` said in its log after the first `from` bytes, which are from earlier runs.
fn last_words(log: &Path, from: u64) -> Option<String> {
    const LOOK_AT: u64 = 16 * 1024;
    let mut file = fs::File::open(log).ok()?;
    file.seek(SeekFrom::Start(from)).ok()?;
    let mut raw = Vec::new();
    file.take(LOOK_AT).read_to_end(&mut raw).ok()?;
    let text = String::from_utf8_lossy(&raw);
    let line = text.lines().rev().find(|line| !line.trim().is_empty())?;
    let line = line.trim().trim_start_matches("error: ");
    let line: String = line.chars().filter(|c| !c.is_control()).collect();
    Some(redact_secrets(&line))
}

/// Makes sure that a Helmroom answers at `target_url`, and starts one at `listen` if none does.
pub(crate) async fn ensure_daemon(
    target_url: &str,
    listen: Option<SocketAddr>,
    data_dir: Option<&Path>,
) -> Result<Answer, CaptainError> {
    let probe_client = build_probe_client(listen.is_some(), HEALTHZ_PROBE_TIMEOUT)?;
    if let Some(version) = probe_healthz(&probe_client, target_url).await {
        return Ok(Answer {
            version,
            is_new: false,
        });
    }
    let Some(listen_addr) = listen else {
        return Err(CaptainError::new(
            ErrorCode::ProviderUnavailable,
            format!("Remote Helmroom daemon at {target_url} is not reachable."),
            "Verify `helmroomd` is running on the remote host and check network/TLS reachability.",
        ));
    };
    let daemon_bin = resolve_helmroomd_binary().ok_or_else(|| {
        CaptainError::new(
            ErrorCode::NotFound,
            "Could not find `helmroomd` next to `helmroom`, in ~/.local/bin, or on PATH.",
            "Install the Helmroom bundle: curl -fsSL https://helmroom.dev/install.sh | sh",
        )
    })?;
    let log_dir = data_dir.map_or_else(default_daemon_data_dir, Path::to_path_buf);
    let log_path = log_dir.join("helmroomd.log");
    let said_before = fs::metadata(&log_path).map_or(0, |log| log.len());
    let mut child = spawn_detached_daemon(&daemon_bin, listen_addr, data_dir, &log_dir)?;
    let ready = |version| {
        Ok(Answer {
            version,
            is_new: true,
        })
    };

    let deadline = Instant::now() + Duration::from_secs(DAEMON_START_TIMEOUT_SECS);
    while Instant::now() < deadline {
        if let Some(version) = probe_healthz(&probe_client, target_url).await {
            return ready(version);
        }
        if let Ok(Some(status)) = child.try_wait() {
            if let Some(version) = probe_healthz(&probe_client, target_url).await {
                return ready(version);
            }
            let why = last_words(&log_path, said_before).unwrap_or_else(|| status.to_string());
            return Err(CaptainError::new(
                ErrorCode::Internal,
                format!("`helmroomd` stopped before {target_url} was ready: {why}"),
                format!("Inspect {} for details.", log_path.display()),
            ));
        }
        tokio::time::sleep(Duration::from_millis(DAEMON_START_POLL_INTERVAL_MS)).await;
    }
    Err(CaptainError::new(
        ErrorCode::Internal,
        format!(
            "Timed out waiting {DAEMON_START_TIMEOUT_SECS}s for `helmroomd` at {target_url}/healthz."
        ),
        format!(
            "Inspect {} or try a different loopback port with `helmroom open --listen 127.0.0.1:7711`.",
            log_path.display()
        ),
    ))
}

pub async fn handle_open_cmd(opts: OpenOptions) -> Result<(), CaptainError> {
    let (target_url, spawn_addr) =
        resolve_target_url_and_listen(opts.url_override.as_deref(), opts.listen)?;
    let answer = ensure_daemon(&target_url, spawn_addr, opts.data_dir.as_deref()).await?;
    let version = answer.version;
    let launched = launch(&target_url, opts.open_with);

    if opts.json_mode {
        crate::emit_json(&json!({
            "url": target_url,
            "version": version,
            "started_daemon": answer.is_new,
            "launched": launched.as_str(),
        }))?;
    } else {
        match launched {
            LaunchOutcome::Desktop => {
                crate::print_out(&format!(
                    "Opened Helmroom desktop (v{version} at {target_url})"
                ));
            }
            LaunchOutcome::Browser => {
                crate::print_out(&format!(
                    "Opened Helmroom in your browser (v{version} at {target_url})"
                ));
            }
            LaunchOutcome::None => {
                crate::print_out(&format!("Helmroom v{version} is running at {target_url}"));
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::fs;
    use std::net::SocketAddr;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::{
        OpenWith, Windows, clean_current_exe_path, desktop_bin_name, helmroomd_bin_name,
        last_words, normalize_version, resolve_desktop_binary_from, resolve_helmroomd_binary_from,
        resolve_target_url_and_listen,
    };

    static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    struct TempTestDir {
        path: PathBuf,
    }

    impl TempTestDir {
        fn new(prefix: &str) -> Result<Self, Box<dyn std::error::Error>> {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("{prefix}-{}-{nanos}-{seq}", std::process::id()));
            fs::create_dir_all(&path)?;
            Ok(Self { path })
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempTestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn clean_current_exe_strips_linux_deleted_suffix() {
        assert_eq!(
            clean_current_exe_path(Path::new("/home/user/.local/bin/helmroom (deleted)")),
            PathBuf::from("/home/user/.local/bin/helmroom")
        );
        assert_eq!(
            clean_current_exe_path(Path::new("/home/user/.local/bin/helmroom")),
            PathBuf::from("/home/user/.local/bin/helmroom")
        );
    }

    #[test]
    fn resolve_target_url_honors_override_and_rejects_insecure_remote()
    -> Result<(), Box<dyn std::error::Error>> {
        let listen: SocketAddr = "127.0.0.1:7710".parse()?;
        let (url, spawn_addr) = resolve_target_url_and_listen(None, listen)?;
        assert_eq!(url, "http://127.0.0.1:7710");
        assert_eq!(spawn_addr, Some(listen));

        let (remote_url, remote_spawn) =
            resolve_target_url_and_listen(Some("https://devbox.example:7710/"), listen)?;
        assert_eq!(remote_url, "https://devbox.example:7710");
        assert!(remote_spawn.is_none());

        let (local_override, local_spawn) =
            resolve_target_url_and_listen(Some("http://localhost:17777/"), listen)?;
        assert_eq!(local_override, "http://localhost:17777");
        assert_eq!(local_spawn, Some("127.0.0.1:17777".parse()?));

        let (_, behind_tls) =
            resolve_target_url_and_listen(Some("https://localhost:17777"), listen)?;
        assert_eq!(
            behind_tls, None,
            "helmroomd has no TLS of its own to start with"
        );

        assert!(resolve_target_url_and_listen(Some("http://remote.example:7710"), listen).is_err());
        assert!(resolve_target_url_and_listen(None, "0.0.0.0:7710".parse()?).is_err());
        Ok(())
    }

    #[test]
    fn resolve_helmroomd_binary_respects_priority_chain() -> Result<(), Box<dyn std::error::Error>>
    {
        let root = TempTestDir::new("helmroom-open-resolve")?;
        let env_dir = root.path().join("env");
        let sib_dir = root.path().join("sib");
        let home_dir = root.path().join("home");
        let local_bin_dir = home_dir.join(".local").join("bin");
        let path_dir = root.path().join("path");
        for dir in [&env_dir, &sib_dir, &local_bin_dir, &path_dir] {
            fs::create_dir_all(dir)?;
        }

        let bin = helmroomd_bin_name();
        let env_bin = env_dir.join(bin);
        let sib_bin = sib_dir.join(bin);
        let home_bin = local_bin_dir.join(bin);
        let path_bin = path_dir.join(bin);
        for f in [&env_bin, &sib_bin, &home_bin, &path_bin] {
            fs::write(f, b"stub")?;
        }
        let fake_exe = sib_dir.join("helmroom (deleted)");
        let path_val: OsString = path_dir.as_os_str().to_os_string();

        assert_eq!(
            resolve_helmroomd_binary_from(
                Some(&env_bin.to_string_lossy()),
                None,
                Some(&fake_exe),
                Some(&home_dir),
                Some(&path_val),
            ),
            Some(env_bin)
        );
        assert_eq!(
            resolve_helmroomd_binary_from(
                None,
                None,
                Some(&fake_exe),
                Some(&home_dir),
                Some(&path_val),
            ),
            Some(sib_bin)
        );
        assert_eq!(
            resolve_helmroomd_binary_from(None, None, None, Some(&home_dir), Some(&path_val)),
            Some(home_bin)
        );
        assert_eq!(
            resolve_helmroomd_binary_from(None, None, None, None, Some(&path_val)),
            Some(path_bin)
        );
        assert_eq!(
            resolve_helmroomd_binary_from(None, None, None, None, None),
            None
        );
        Ok(())
    }

    #[test]
    fn resolve_desktop_binary_checks_sibling_local_bin_and_path()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = TempTestDir::new("helmroom-desktop-resolve")?;
        let sib_dir = root.path().join("sib");
        let home_dir = root.path().join("home");
        let local_bin_dir = home_dir.join(".local").join("bin");
        let path_dir = root.path().join("path");
        for dir in [&sib_dir, &local_bin_dir, &path_dir] {
            fs::create_dir_all(dir)?;
        }

        let bin = desktop_bin_name();
        let sib_bin = sib_dir.join(bin);
        let home_bin = local_bin_dir.join(bin);
        let path_bin = path_dir.join(bin);
        for f in [&sib_bin, &home_bin, &path_bin] {
            fs::write(f, b"stub")?;
        }
        let fake_exe = sib_dir.join("helmroom");
        let path_val: OsString = path_dir.as_os_str().to_os_string();

        assert_eq!(
            resolve_desktop_binary_from(Some(&fake_exe), Some(&home_dir), Some(&path_val)),
            Some(sib_bin)
        );
        assert_eq!(
            resolve_desktop_binary_from(None, Some(&home_dir), Some(&path_val)),
            Some(home_bin)
        );
        assert_eq!(
            resolve_desktop_binary_from(None, None, Some(&path_val)),
            Some(path_bin)
        );
        assert_eq!(resolve_desktop_binary_from(None, None, None), None);
        Ok(())
    }

    #[test]
    fn helmroom_opens_in_what_works_here() {
        const USUAL: &str = "http://localhost:7710";
        const OTHER: &str = "http://127.0.0.1:7800";
        let windows = |has_desktop_app, has_screen| Windows {
            has_desktop_app,
            has_screen,
        };
        for (here, wanted, url, best) in [
            (windows(true, true), None, USUAL, OpenWith::Desktop),
            (windows(false, true), None, USUAL, OpenWith::Browser),
            (windows(true, false), None, USUAL, OpenWith::Terminal),
            // The app would show the Helmroom at port 7710 instead of this one.
            (windows(true, true), None, OTHER, OpenWith::Browser),
            (
                windows(true, true),
                Some(OpenWith::Browser),
                USUAL,
                OpenWith::Browser,
            ),
            (
                windows(true, true),
                Some(OpenWith::Terminal),
                USUAL,
                OpenWith::Terminal,
            ),
            (
                windows(false, true),
                Some(OpenWith::Desktop),
                USUAL,
                OpenWith::Browser,
            ),
        ] {
            assert_eq!(here.best(wanted, url), best, "{here:?} {wanted:?} {url}");
        }
    }

    #[test]
    fn a_daemon_that_stopped_is_quoted_without_control_codes()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = TempTestDir::new("helmroom-open-words")?;
        let log = root.path().join("helmroomd.log");
        assert_eq!(last_words(&log, 0), None);
        fs::write(&log, "older\nerror: the \x1b[31mport is taken\n\n")?;
        assert_eq!(
            last_words(&log, 6).as_deref(),
            Some("the [31mport is taken")
        );
        let all = fs::metadata(&log)?.len();
        assert_eq!(
            last_words(&log, all),
            None,
            "an earlier run says nothing about this one"
        );
        Ok(())
    }

    #[test]
    fn normalize_version_strips_leading_v() {
        assert_eq!(normalize_version("v1.2.3"), "1.2.3");
        assert_eq!(normalize_version(" 1.2.3 "), "1.2.3");
        assert_eq!(normalize_version(""), env!("CARGO_PKG_VERSION"));
    }
}
