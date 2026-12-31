use std::ffi::OsStr;
use std::fs;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use helmroom_core::contract::DEFAULT_APP_PORT;
use helmroom_core::error::{CaptainError, ErrorCode};
use helmroom_core::security::{is_explicit_loopback_host, validate_cli_url};
use reqwest::Client;
use reqwest::redirect::Policy;
use serde::Deserialize;
use serde_json::json;
use url::Url;

pub(crate) const APP_IDENTIFIER: &str = "org.agentoss.helmroom";
const HEALTHZ_PROBE_TIMEOUT_MS: u64 = 500;
const DAEMON_START_POLL_INTERVAL_MS: u64 = 100;
const DAEMON_START_TIMEOUT_SECS: u64 = 12;
const MAX_HEALTHZ_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone)]
pub struct OpenOptions {
    pub url_override: Option<String>,
    pub listen: SocketAddr,
    pub data_dir: Option<PathBuf>,
    pub browser: bool,
    pub no_browser: bool,
    pub json_mode: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LaunchOutcome {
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

/// Whether the desktop app is installed where `helmroom open` looks for it.
#[must_use]
pub(crate) fn has_desktop_app() -> bool {
    resolve_desktop_binary().is_some()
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
fn loopback_url_to_socket_addr(url: &Url) -> Option<SocketAddr> {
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

fn build_probe_client(is_loopback: bool) -> Result<Client, CaptainError> {
    let mut builder = Client::builder()
        .redirect(Policy::none())
        .connect_timeout(Duration::from_millis(HEALTHZ_PROBE_TIMEOUT_MS))
        .timeout(Duration::from_millis(HEALTHZ_PROBE_TIMEOUT_MS));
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

async fn probe_healthz(client: &Client, base_url: &str) -> Option<String> {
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

/// The version of the daemon that answers at `base_url`, if one does.
// why: the ready check of `helmroom setup` asks the same question in the same way as `helmroom open`, so the two never disagree about whether Helmroom is running
pub(crate) async fn running_daemon_version(base_url: &str) -> Option<String> {
    let is_loopback = Url::parse(base_url)
        .ok()
        .is_some_and(|url| url.host_str().is_some_and(is_explicit_loopback_host));
    let client = build_probe_client(is_loopback).ok()?;
    probe_healthz(&client, base_url).await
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

pub async fn handle_open_cmd(opts: OpenOptions) -> Result<(), CaptainError> {
    let (target_url, spawn_addr) =
        resolve_target_url_and_listen(opts.url_override.as_deref(), opts.listen)?;
    let is_loopback = spawn_addr.is_some();
    let probe_client = build_probe_client(is_loopback)?;

    let mut started_daemon = false;
    let version = if let Some(ver) = probe_healthz(&probe_client, &target_url).await {
        ver
    } else if let Some(listen_addr) = spawn_addr {
        let daemon_bin = resolve_helmroomd_binary().ok_or_else(|| {
            CaptainError::new(
                ErrorCode::NotFound,
                "Could not find `helmroomd` next to `helmroom`, in ~/.local/bin, or on PATH.",
                "Install the Helmroom bundle: curl -fsSL https://helmroom.dev/install.sh | sh",
            )
        })?;
        let log_dir = opts
            .data_dir
            .clone()
            .unwrap_or_else(default_daemon_data_dir);
        let log_path = log_dir.join("helmroomd.log");
        let mut child =
            spawn_detached_daemon(&daemon_bin, listen_addr, opts.data_dir.as_deref(), &log_dir)?;
        started_daemon = true;

        let deadline = Instant::now() + Duration::from_secs(DAEMON_START_TIMEOUT_SECS);
        let mut ready_version = None;
        while Instant::now() < deadline {
            if let Some(ver) = probe_healthz(&probe_client, &target_url).await {
                ready_version = Some(ver);
                break;
            }
            if let Ok(Some(status)) = child.try_wait() {
                if let Some(ver) = probe_healthz(&probe_client, &target_url).await {
                    ready_version = Some(ver);
                    break;
                }
                return Err(CaptainError::new(
                    ErrorCode::Internal,
                    format!(
                        "`helmroomd` exited early with status {status} before {target_url}/healthz became ready."
                    ),
                    format!("Inspect {} for details.", log_path.display()),
                ));
            }
            tokio::time::sleep(Duration::from_millis(DAEMON_START_POLL_INTERVAL_MS)).await;
        }

        ready_version.ok_or_else(|| {
            CaptainError::new(
                ErrorCode::Internal,
                format!(
                    "Timed out waiting {DAEMON_START_TIMEOUT_SECS}s for `helmroomd` at {target_url}/healthz."
                ),
                format!(
                    "Inspect {} or try a different loopback port with `helmroom open --listen 127.0.0.1:7711`.",
                    log_path.display()
                ),
            )
        })?
    } else {
        return Err(CaptainError::new(
            ErrorCode::ProviderUnavailable,
            format!("Remote Helmroom daemon at {target_url} is not reachable."),
            "Verify `helmroomd` is running on the remote host and check network/TLS reachability.",
        ));
    };

    let launched = if opts.no_browser {
        LaunchOutcome::None
    } else if !opts.browser
        && has_graphical_session()
        && let Some(desktop_bin) = resolve_desktop_binary()
        && spawn_detached_desktop(&desktop_bin).is_ok()
    {
        LaunchOutcome::Desktop
    } else if open_in_os_browser(&target_url) {
        LaunchOutcome::Browser
    } else {
        LaunchOutcome::None
    };

    if opts.json_mode {
        crate::emit_json(&json!({
            "url": target_url,
            "version": version,
            "started_daemon": started_daemon,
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
        clean_current_exe_path, desktop_bin_name, helmroomd_bin_name, normalize_version,
        resolve_desktop_binary_from, resolve_helmroomd_binary_from, resolve_target_url_and_listen,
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
    fn normalize_version_strips_leading_v() {
        assert_eq!(normalize_version("v1.2.3"), "1.2.3");
        assert_eq!(normalize_version(" 1.2.3 "), "1.2.3");
        assert_eq!(normalize_version(""), env!("CARGO_PKG_VERSION"));
    }
}
