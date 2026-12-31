use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use helmroom_core::contract::{HealthResponse, RestartDaemonResponse};
use helmroom_core::error::{CaptainError, ErrorCode};
use helmroom_core::platform::{remove_stale_old_binaries, tar_program};
use helmroom_core::security::is_explicit_loopback_host;
use helmroom_core::update::{
    DEFAULT_UPDATE_BASE_URL, MAX_UPDATE_ARCHIVE_BYTES, MAX_UPDATE_METADATA_BYTES, ReleasesManifest,
    StreamingSha256, UPDATE_SIGNER_IDENTITY, UPDATE_SIGNER_NAMESPACE, UpgradeDecision,
    archive_name_for_target, check_upgrade_policy, constant_time_eq_bytes, current_target_triple,
    decode_sha256_hex, expected_binaries_for_target, format_version_tag, parse_semver,
    parse_sha256sums, pinned_allowed_signers, validate_archive_entry_path,
    validate_update_base_url,
};
use reqwest::redirect::Policy;
use reqwest::{Client, Method};
use serde_json::json;
use url::Url;

use crate::client::ApiClient;

const RELEASE_NOTES_URL: &str = "https://github.com/AgentOSS-org/helmroom/releases/tag/";
const MAX_ARCHIVE_ENTRIES: usize = 512;
const METADATA_TIMEOUT_SECS: u64 = 30;
const DOWNLOAD_TIMEOUT_SECS: u64 = 300;
const RESTART_HEALTH_POLL_SECS: u64 = 15;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

pub(crate) struct TempUpdateDir {
    path: PathBuf,
}

impl TempUpdateDir {
    pub(crate) fn new(prefix: &str) -> Result<Self, CaptainError> {
        let root = std::env::temp_dir();
        let pid = std::process::id();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());

        for _ in 0..16 {
            let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let candidate = root.join(format!("{prefix}-{pid}-{nanos}-{seq}"));
            #[cfg_attr(not(unix), allow(unused_mut))]
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            match builder.create(&candidate) {
                Ok(()) => return Ok(Self { path: candidate }),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => {
                    return Err(CaptainError::new(
                        ErrorCode::Internal,
                        format!("Failed creating temporary update directory: {err}"),
                        "Check temporary directory permissions and disk space.",
                    ));
                }
            }
        }
        Err(CaptainError::new(
            ErrorCode::Internal,
            "Failed allocating unique temporary update directory.",
            "Retry the command.",
        ))
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempUpdateDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn clean_current_exe_path(exe: &Path) -> PathBuf {
    // why: on Linux, replacing an active binary causes /proc/self/exe to carry a trailing " (deleted)" suffix
    let raw = exe.to_string_lossy();
    if let Some(stripped) = raw.strip_suffix(" (deleted)") {
        return PathBuf::from(stripped);
    }
    exe.to_path_buf()
}

fn resolve_cli_install_dir() -> Result<PathBuf, CaptainError> {
    let exe = std::env::current_exe().map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed locating current helmroom executable: {err}"),
            "Verify binary permissions.",
        )
    })?;
    let clean = clean_current_exe_path(&exe);
    clean.parent().map(Path::to_path_buf).ok_or_else(|| {
        CaptainError::new(
            ErrorCode::Internal,
            format!(
                "Could not determine install directory for '{}'.",
                clean.display()
            ),
            "Install helmroom into a standard user bin directory such as ~/.local/bin.",
        )
    })
}

/// Who else keeps the Helmroom at `exe` up to date, and the command that does it there.
// why: a swap under a package manager is undone by its next upgrade, or leaves it with a file it does not know
fn package_manager(exe: &Path) -> Option<(&'static str, String)> {
    let real = exe.canonicalize().unwrap_or_else(|_| exe.to_path_buf());
    let folders: Vec<String> = real
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect();
    if folders.iter().any(|name| name == "Cellar") {
        return Some(("Homebrew", "brew upgrade helmroom".to_string()));
    }
    if let Some(at) = folders.iter().position(|name| name == "node_modules") {
        let package = match folders.get(at + 1..) {
            Some([scope, name, ..]) if scope.starts_with('@') => format!("{scope}/{name}"),
            Some([name, ..]) => name.clone(),
            _ => "helmroom".to_string(),
        };
        return Some(("npm", format!("npm install -g {package}@latest")));
    }
    if real.starts_with("/nix/store") {
        return Some(("Nix", "nix profile upgrade helmroom".to_string()));
    }
    // why: `cargo install` keeps this list beside its `bin` folder, and only a program it put there is in it
    let list = real.parent()?.with_file_name(".crates.toml");
    if fs::read_to_string(list).is_ok_and(|list| list.contains("\"helmroom")) {
        let from = "https://github.com/AgentOSS-org/helmroom";
        let command = format!("cargo install --locked --git {from} helmroom helmroom-server");
        return Some(("Cargo", command));
    }
    [
        "/usr/bin",
        "/usr/sbin",
        "/bin",
        "/sbin",
        "/usr/lib",
        "/snap",
    ]
    .iter()
    .any(|folder| real.starts_with(folder))
    .then(|| {
        let command = "upgrade the package helmroom with apt, dnf, pacman or what you use";
        ("your system's package manager", command.to_string())
    })
}

fn check_dir_writable(dir: &Path) -> Result<(), String> {
    if !dir.is_dir() {
        return Err(format!(
            "Install directory '{}' does not exist.",
            dir.display()
        ));
    }
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let probe = dir.join(format!(
        ".helmroom-cli-write-probe.{}.{seq}",
        std::process::id()
    ));
    match OpenOptions::new().write(true).create_new(true).open(&probe) {
        Ok(file) => {
            drop(file);
            let _ = fs::remove_file(&probe);
            Ok(())
        }
        Err(err) => Err(format!(
            "Install directory '{}' is not writable by the current user: {err}",
            dir.display()
        )),
    }
}

fn build_http_client(base: &Url, timeout: Duration) -> Result<Client, CaptainError> {
    let base_is_https = base.scheme() == "https";
    let is_loopback = base.host_str().is_some_and(is_explicit_loopback_host);

    let policy = Policy::custom(move |attempt| {
        if attempt.previous().len() >= 5 {
            return attempt.error("too many redirects");
        }
        let target = attempt.url();
        if base_is_https && target.scheme() != "https" {
            return attempt.error("refused redirect downgrade from https to non-https");
        }
        if validate_update_base_url(target.as_str()).is_err() {
            return attempt.error("refused redirect to disallowed URL");
        }
        attempt.follow()
    });

    let mut builder = Client::builder()
        .redirect(policy)
        .connect_timeout(Duration::from_secs(10))
        .timeout(timeout)
        .user_agent(format!("helmroom/{}", env!("CARGO_PKG_VERSION")));
    if is_loopback {
        builder = builder.no_proxy();
    }
    builder.build().map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed building update HTTP client: {err}"),
            "Check system TLS certificates.",
        )
    })
}

async fn fetch_bounded_bytes(
    client: &Client,
    url: &str,
    max_bytes: u64,
    label: &str,
) -> Result<Vec<u8>, CaptainError> {
    let mut resp = client.get(url).send().await.map_err(|err| {
        CaptainError::new(
            ErrorCode::ProviderUnavailable,
            format!("Failed fetching {label} from {url}: {err}"),
            "Check internet connectivity and DNS resolution.",
        )
    })?;
    let status = resp.status();
    if status == reqwest::StatusCode::NOT_FOUND {
        return Err(CaptainError::new(
            ErrorCode::NotFound,
            format!("Release resource {label} not found at {url} (HTTP 404)."),
            "Verify the requested release version exists.",
        ));
    }
    if !status.is_success() {
        return Err(CaptainError::new(
            ErrorCode::ProviderUnavailable,
            format!("Fetching {label} failed with HTTP {}.", status.as_u16()),
            "Retry shortly.",
        ));
    }
    if let Some(cl) = resp.content_length()
        && cl > max_bytes
    {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("{label} exceeded maximum allowed size of {max_bytes} bytes."),
            "Refusing oversized release metadata.",
        ));
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|err| {
        CaptainError::new(
            ErrorCode::ProviderUnavailable,
            format!("Stream error reading {label}: {err}"),
            "Retry the update command.",
        )
    })? {
        let next_len = u64::try_from(buf.len().saturating_add(chunk.len())).unwrap_or(u64::MAX);
        if next_len > max_bytes {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("{label} exceeded maximum allowed size of {max_bytes} bytes."),
                "Refusing oversized release metadata.",
            ));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

fn verify_openssh_signature(
    payload: &[u8],
    signature: &[u8],
    allowed_signers: &str,
    label: &str,
) -> Result<(), CaptainError> {
    let dir = TempUpdateDir::new("helmroom-sig")?;
    let signers_path = dir.path().join("allowed_signers");
    let payload_path = dir.path().join("payload");
    let sig_path = dir.path().join("payload.sig");

    fs::write(&signers_path, allowed_signers).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed staging allowed_signers: {err}"),
            "Check temp directory permissions.",
        )
    })?;
    fs::write(&payload_path, payload).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed staging {label}: {err}"),
            "Check temp directory permissions.",
        )
    })?;
    fs::write(&sig_path, signature).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed staging {label}.sig: {err}"),
            "Check temp directory permissions.",
        )
    })?;

    let payload_file = File::open(&payload_path).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed opening staged {label}: {err}"),
            "Check temp directory permissions.",
        )
    })?;

    let output = Command::new("ssh-keygen")
        .args(["-Y", "verify", "-f"])
        .arg(&signers_path)
        .args([
            "-I",
            UPDATE_SIGNER_IDENTITY,
            "-n",
            UPDATE_SIGNER_NAMESPACE,
            "-s",
        ])
        .arg(&sig_path)
        .stdin(Stdio::from(payload_file))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                CaptainError::new(
                    ErrorCode::ProviderUnavailable,
                    "Required tool `ssh-keygen` was not found on PATH.",
                    "Install OpenSSH (`ssh-keygen`) so release signatures can be verified.",
                )
            } else {
                CaptainError::new(
                    ErrorCode::Internal,
                    format!("Failed invoking ssh-keygen for {label}: {err}"),
                    "Verify OpenSSH is installed and executable.",
                )
            }
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!(
                "OpenSSH signature verification failed for {label}: {}",
                stderr.trim()
            ),
            "Release signature failed verification against pinned YubiKey signers. No binaries were modified.",
        ));
    }
    Ok(())
}

async fn fetch_verified_manifest(
    client: &Client,
    base_str: &str,
    allowed_signers: &str,
) -> Result<ReleasesManifest, CaptainError> {
    let manifest_bytes = fetch_bounded_bytes(
        client,
        &format!("{base_str}/releases.json"),
        MAX_UPDATE_METADATA_BYTES,
        "releases.json",
    )
    .await?;
    let sig_bytes = fetch_bounded_bytes(
        client,
        &format!("{base_str}/releases.json.sig"),
        MAX_UPDATE_METADATA_BYTES,
        "releases.json.sig",
    )
    .await?;

    verify_openssh_signature(
        &manifest_bytes,
        &sig_bytes,
        allowed_signers,
        "releases.json",
    )?;

    serde_json::from_slice::<ReleasesManifest>(&manifest_bytes).map_err(|err| {
        CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Verified releases.json could not be parsed: {err}"),
            "Release manifest JSON is malformed.",
        )
    })
}

async fn probe_daemon_health(active_url: &str, token: Option<String>) -> Option<HealthResponse> {
    let api = ApiClient::new(active_url, token).ok()?;
    tokio::time::timeout(
        Duration::from_secs(2),
        api.request_json::<(), HealthResponse>(Method::GET, "/healthz", None),
    )
    .await
    .ok()
    .and_then(Result::ok)
}

async fn wait_for_daemon_healthy(
    api: &ApiClient,
    expected_bare_version: Option<&str>,
) -> Result<HealthResponse, CaptainError> {
    // why: give the old daemon time to flush its 200 OK response and exit after its 200ms shutdown delay
    tokio::time::sleep(Duration::from_millis(350)).await;
    let deadline = Instant::now() + Duration::from_secs(RESTART_HEALTH_POLL_SECS);
    let mut last_health: Option<HealthResponse> = None;
    let mut observed_restart_gap = false;

    while Instant::now() < deadline {
        match tokio::time::timeout(
            Duration::from_secs(2),
            api.request_json::<(), HealthResponse>(Method::GET, "/healthz", None),
        )
        .await
        {
            Ok(Ok(health)) if health.ok => {
                if let Some(expected) = expected_bare_version {
                    let got_bare = parse_semver(&health.version)
                        .map(|s| s.bare_version())
                        .unwrap_or_else(|_| health.version.clone());
                    if got_bare == expected {
                        return Ok(health);
                    }
                    last_health = Some(health);
                } else if observed_restart_gap || last_health.is_some() {
                    return Ok(health);
                } else {
                    last_health = Some(health);
                }
            }
            _ => {
                observed_restart_gap = true;
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    if let Some(health) = last_health
        && expected_bare_version.is_none()
    {
        return Ok(health);
    }

    Err(CaptainError::new(
        ErrorCode::Internal,
        format!("Daemon did not become healthy within {RESTART_HEALTH_POLL_SECS}s after restart."),
        "Check `helmroomd.log` or run `helmroom doctor`.",
    ))
}

fn optional_desktop_binary_for_target(target: &str) -> &'static str {
    if target.contains("windows") {
        "helmroom-desktop.exe"
    } else {
        "helmroom-desktop"
    }
}

struct StagedBinary {
    name: String,
    path: PathBuf,
    verify_version_cli: bool,
}

fn inspect_and_extract_archive(
    archive_path: &Path,
    unpack_dir: &Path,
    expected_bins: &[&str],
    optional_desktop_bin: &str,
) -> Result<Vec<StagedBinary>, CaptainError> {
    #[cfg(unix)]
    {
        inspect_tar_gz_unix(archive_path, expected_bins)?;
        fs::create_dir_all(unpack_dir).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed creating unpack directory: {err}"),
                "Check temp directory permissions.",
            )
        })?;
        let out = Command::new(tar_program())
            .args(["-xzf"])
            .arg(archive_path)
            .arg("-C")
            .arg(unpack_dir)
            .arg("--no-same-owner")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .map_err(|err| {
                CaptainError::new(
                    ErrorCode::Internal,
                    format!("Failed executing `tar` to extract archive: {err}"),
                    "Ensure `tar` is available on PATH.",
                )
            })?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Failed extracting release archive: {}", stderr.trim()),
                "No binaries were modified.",
            ));
        }
    }

    #[cfg(windows)]
    {
        inspect_and_extract_zip_windows(archive_path, unpack_dir, expected_bins)?;
    }

    assert_no_symlinks_recursive(unpack_dir)?;

    let mut staged = Vec::with_capacity(expected_bins.len() + 1);
    for &bin in expected_bins {
        let candidate = unpack_dir.join(bin);
        let meta = fs::symlink_metadata(&candidate).map_err(|err| {
            CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Expected binary '{bin}' missing after extraction: {err}"),
                "Refusing incomplete release archive.",
            )
        })?;
        if meta.file_type().is_symlink() || !meta.file_type().is_file() || meta.len() == 0 {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Extracted binary '{bin}' is not a non-empty regular file."),
                "Refusing unsafe release archive.",
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&candidate, fs::Permissions::from_mode(0o755)).map_err(|err| {
                CaptainError::new(
                    ErrorCode::Internal,
                    format!("Failed setting 0755 permissions on staged '{bin}': {err}"),
                    "Check temporary directory permissions.",
                )
            })?;
        }
        staged.push(StagedBinary {
            name: bin.to_string(),
            path: candidate,
            verify_version_cli: true,
        });
    }

    let optional_candidate = unpack_dir.join(optional_desktop_bin);
    match fs::symlink_metadata(&optional_candidate) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(CaptainError::new(
                    ErrorCode::WorktreeEscape,
                    format!("Extracted optional binary '{optional_desktop_bin}' is a symlink."),
                    "Refusing unsafe release archive.",
                ));
            }
            if meta.file_type().is_file() {
                if meta.len() == 0 {
                    return Err(CaptainError::new(
                        ErrorCode::InvalidInput,
                        format!("Extracted optional binary '{optional_desktop_bin}' is empty."),
                        "Refusing corrupt release archive.",
                    ));
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    fs::set_permissions(&optional_candidate, fs::Permissions::from_mode(0o755))
                        .map_err(|err| {
                            CaptainError::new(
                                ErrorCode::Internal,
                                format!(
                                    "Failed setting 0755 permissions on staged '{optional_desktop_bin}': {err}"
                                ),
                                "Check temporary directory permissions.",
                            )
                        })?;
                }
                // why: helmroom-desktop is a native GUI executable and does not implement a headless --version CLI flag, while its integrity is already verified by the signed SHA256SUMS digest
                staged.push(StagedBinary {
                    name: optional_desktop_bin.to_string(),
                    path: optional_candidate,
                    verify_version_cli: false,
                });
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(CaptainError::new(
                ErrorCode::Internal,
                format!("Failed inspecting optional binary '{optional_desktop_bin}': {err}"),
                "Check temporary directory permissions.",
            ));
        }
    }

    Ok(staged)
}

#[cfg(unix)]
fn inspect_tar_gz_unix(archive_path: &Path, expected_bins: &[&str]) -> Result<(), CaptainError> {
    let verbose = Command::new(tar_program())
        .args(["-tvzf"])
        .arg(archive_path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed running `tar -tvzf`: {err}"),
                "Ensure `tar` is installed.",
            )
        })?;
    if !verbose.status.success() {
        let stderr = String::from_utf8_lossy(&verbose.stderr);
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Archive inspection failed: {}", stderr.trim()),
            "Refusing corrupt release archive.",
        ));
    }
    let verbose_text = String::from_utf8(verbose.stdout).map_err(|err| {
        CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Archive listing contained non-UTF-8 bytes: {err}"),
            "Refusing malformed release archive.",
        )
    })?;
    for line in verbose_text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let first = line.as_bytes()[0];
        if first != b'-' && first != b'd' {
            return Err(CaptainError::new(
                ErrorCode::WorktreeEscape,
                format!(
                    "Archive contains disallowed non-regular entry '{}': {line}",
                    char::from(first)
                ),
                "Symlinks, hardlinks, and special files are strictly rejected.",
            ));
        }
        if line.contains(" -> ") || line.contains(" link to ") {
            return Err(CaptainError::new(
                ErrorCode::WorktreeEscape,
                format!("Archive contains disallowed link entry: {line}"),
                "Symlinks and hardlinks are strictly rejected.",
            ));
        }
    }

    let names = Command::new(tar_program())
        .args(["-tzf"])
        .arg(archive_path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed running `tar -tzf`: {err}"),
                "Ensure `tar` is installed.",
            )
        })?;
    if !names.status.success() {
        let stderr = String::from_utf8_lossy(&names.stderr);
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Archive path listing failed: {}", stderr.trim()),
            "Refusing corrupt release archive.",
        ));
    }
    let names_text = String::from_utf8(names.stdout).map_err(|err| {
        CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Archive entry paths contained non-UTF-8 bytes: {err}"),
            "Refusing malformed release archive.",
        )
    })?;
    validate_entry_list(names_text.lines(), expected_bins)
}

#[cfg(windows)]
fn inspect_and_extract_zip_windows(
    archive_path: &Path,
    unpack_dir: &Path,
    expected_bins: &[&str],
) -> Result<(), CaptainError> {
    let list_out = Command::new(tar_program())
        .args(["-tf"])
        .arg(archive_path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed inspecting zip archive via `tar -tf`: {err}"),
                "Ensure Windows tar.exe is available.",
            )
        })?;
    if !list_out.status.success() {
        let stderr = String::from_utf8_lossy(&list_out.stderr);
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Zip archive inspection failed: {}", stderr.trim()),
            "Refusing corrupt release archive.",
        ));
    }
    let list_text = String::from_utf8(list_out.stdout).map_err(|err| {
        CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Zip archive listing contained non-UTF-8 bytes: {err}"),
            "Refusing malformed release archive.",
        )
    })?;
    validate_entry_list(list_text.lines(), expected_bins)?;

    fs::create_dir_all(unpack_dir).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed creating unpack directory: {err}"),
            "Check temporary directory permissions.",
        )
    })?;
    let extract_out = Command::new(tar_program())
        .args(["-xf"])
        .arg(archive_path)
        .arg("-C")
        .arg(unpack_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed extracting zip archive via `tar -xf`: {err}"),
                "Ensure Windows tar.exe is available.",
            )
        })?;
    if !extract_out.status.success() {
        let stderr = String::from_utf8_lossy(&extract_out.stderr);
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Zip extraction failed: {}", stderr.trim()),
            "Refusing corrupt release archive.",
        ));
    }
    Ok(())
}

fn validate_entry_list<'a>(
    lines: impl Iterator<Item = &'a str>,
    expected_bins: &[&str],
) -> Result<(), CaptainError> {
    let mut seen = BTreeSet::new();
    let mut count = 0usize;
    for raw in lines {
        let entry = raw.trim_end_matches('\r');
        if entry.is_empty() {
            continue;
        }
        count += 1;
        if count > MAX_ARCHIVE_ENTRIES {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Release archive exceeds {MAX_ARCHIVE_ENTRIES} entry safety limit."),
                "Refusing oversized release archive.",
            ));
        }
        let normalized = validate_archive_entry_path(entry)?;
        if normalized != "." && !seen.insert(normalized.clone()) {
            return Err(CaptainError::new(
                ErrorCode::WorktreeEscape,
                format!("Archive contains duplicate entry '{normalized}'."),
                "Refusing ambiguous release archive.",
            ));
        }
    }
    for &bin in expected_bins {
        if !seen.contains(bin) {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Release archive is missing expected binary '{bin}'."),
                "Refusing incomplete release archive.",
            ));
        }
    }
    Ok(())
}

fn assert_no_symlinks_recursive(dir: &Path) -> Result<(), CaptainError> {
    for entry_res in fs::read_dir(dir).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed scanning extracted archive directory: {err}"),
            "Check temp directory permissions.",
        )
    })? {
        let entry = entry_res.map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed reading extracted directory entry: {err}"),
                "Check temp directory permissions.",
            )
        })?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed statting extracted path: {err}"),
                "Check temp directory permissions.",
            )
        })?;
        if meta.file_type().is_symlink() {
            return Err(CaptainError::new(
                ErrorCode::WorktreeEscape,
                format!(
                    "Extracted archive contained unexpected symlink '{}'.",
                    path.display()
                ),
                "Refusing unsafe release archive.",
            ));
        }
        if meta.file_type().is_dir() {
            assert_no_symlinks_recursive(&path)?;
        }
    }
    Ok(())
}

fn verify_staged_binary_version(
    bin_name: &str,
    staged_path: &Path,
    expected_bare_version: &str,
) -> Result<(), CaptainError> {
    let output = Command::new(staged_path)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|err| {
            CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Failed running staged '{bin_name} --version': {err}"),
                "The downloaded binary could not run on this platform. No installed binaries were modified.",
            )
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!(
                "Staged binary '{bin_name} --version' exited non-zero: {}",
                stderr.trim()
            ),
            "Refusing broken release binary.",
        ));
    }
    let combined = format!(
        "{} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if !combined.contains(expected_bare_version) {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!(
                "Staged binary '{bin_name} --version' reported '{}', expected '{expected_bare_version}'.",
                combined.trim()
            ),
            "Refusing version-mismatched release binary.",
        ));
    }
    Ok(())
}

fn atomic_swap_binaries(
    staged_bins: &[StagedBinary],
    install_dir: &Path,
) -> Result<(), CaptainError> {
    if let Err(reason) = check_dir_writable(install_dir) {
        return Err(CaptainError::new(
            ErrorCode::Forbidden,
            reason,
            "Ensure you own the Helmroom install directory.",
        ));
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let pid = std::process::id();
        let mut prepared = Vec::with_capacity(staged_bins.len());

        for staged in staged_bins {
            let bin_name = &staged.name;
            let staged_src = &staged.path;
            let tmp_dest = install_dir.join(format!(".{bin_name}.update.{pid}"));
            let final_dest = install_dir.join(bin_name);
            let copy_res = (|| -> Result<(), CaptainError> {
                let _ = fs::remove_file(&tmp_dest);
                let mut src = File::open(staged_src).map_err(|err| {
                    CaptainError::new(
                        ErrorCode::Internal,
                        format!("Failed reading staged '{bin_name}': {err}"),
                        "Retry the update.",
                    )
                })?;
                let mut dst = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&tmp_dest)
                    .map_err(|err| {
                        CaptainError::new(
                            ErrorCode::Internal,
                            format!("Failed staging '{}': {err}", tmp_dest.display()),
                            "Check directory permissions and free space.",
                        )
                    })?;
                std::io::copy(&mut src, &mut dst).map_err(|err| {
                    CaptainError::new(
                        ErrorCode::Internal,
                        format!("Failed copying '{bin_name}': {err}"),
                        "Check disk space.",
                    )
                })?;
                dst.sync_all().map_err(|err| {
                    CaptainError::new(
                        ErrorCode::Internal,
                        format!("Failed syncing '{bin_name}': {err}"),
                        "Check disk health.",
                    )
                })?;
                fs::set_permissions(&tmp_dest, fs::Permissions::from_mode(0o755)).map_err(
                    |err| {
                        CaptainError::new(
                            ErrorCode::Internal,
                            format!("Failed setting 0755 on '{}': {err}", tmp_dest.display()),
                            "Check directory permissions.",
                        )
                    },
                )?;
                Ok(())
            })();
            if let Err(err) = copy_res {
                let _ = fs::remove_file(&tmp_dest);
                for (prev_tmp, _) in &prepared {
                    let _ = fs::remove_file(prev_tmp);
                }
                return Err(err);
            }
            prepared.push((tmp_dest, final_dest));
        }

        for (tmp_dest, final_dest) in prepared {
            fs::rename(&tmp_dest, &final_dest).map_err(|err| {
                let _ = fs::remove_file(&tmp_dest);
                CaptainError::new(
                    ErrorCode::Internal,
                    format!("Failed replacing '{}': {err}", final_dest.display()),
                    "Check directory write permissions.",
                )
            })?;
        }
        Ok(())
    }

    #[cfg(windows)]
    {
        let mut prepared: Vec<(PathBuf, PathBuf)> = Vec::with_capacity(staged_bins.len());
        for staged in staged_bins {
            let bin_name = &staged.name;
            let new_dest = install_dir.join(format!("{bin_name}.new"));
            let copied = fs::copy(&staged.path, &new_dest);
            prepared.push((new_dest, install_dir.join(bin_name)));
            if let Err(err) = copied {
                for (prev_new, _) in &prepared {
                    let _ = fs::remove_file(prev_new);
                }
                return Err(CaptainError::new(
                    ErrorCode::Internal,
                    format!("Failed staging '{bin_name}.new': {err}"),
                    "Check write permissions and disk space in the install directory.",
                ));
            }
        }
        helmroom_core::platform::swap_files_with_rollback(&prepared).map_err(|reason| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed installing the update: {reason}"),
                "The previous version was restored. Close any program using these files and retry.",
            )
        })
    }
}

/// Where the release notes of the version with this tag are.
fn release_notes_url(tag: &str) -> String {
    format!("{RELEASE_NOTES_URL}{tag}")
}

/// The line that says where to read what changed in the version with this tag.
// why: it is printed for an update that waits and for one that was installed, in the same words, so a person finds the notes before and after
fn whats_new(tag: &str) -> String {
    format!("What's new: {}", release_notes_url(tag))
}

pub async fn handle_update_cmd(
    active_url: &str,
    token: Option<String>,
    check: bool,
    requested_version: Option<String>,
    no_restart: bool,
    base_url_flag: Option<String>,
    json_mode: bool,
) -> Result<(), CaptainError> {
    let raw_base = base_url_flag
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            std::env::var("HELMROOM_UPDATE_BASE_URL")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| DEFAULT_UPDATE_BASE_URL.to_string());

    let base_url = validate_update_base_url(&raw_base)?;
    let base_str = base_url.as_str().trim_end_matches('/').to_string();
    let allowed_signers = pinned_allowed_signers()?;
    let target_triple = current_target_triple()?;
    let archive_name = archive_name_for_target(target_triple)?;
    let expected_bins = expected_binaries_for_target(target_triple)?;
    let install_dir = resolve_cli_install_dir()?;
    let manager = std::env::current_exe()
        .ok()
        .and_then(|exe| package_manager(&clean_current_exe_path(&exe)));
    if let Some((name, command)) = manager.as_ref().filter(|_| !check) {
        if json_mode {
            return crate::emit_json(&json!({
                "status": "managed",
                "updated": false,
                "restarted": false,
                "managed_by": name,
                "update_command": command,
                "install_dir": install_dir.display().to_string(),
            }));
        }
        crate::print_out(&format!(
            "Helmroom was installed with {name}, so nothing was changed here. To update it:\n  {command}\nThen run `helmroom restart` if Helmroom is running."
        ));
        return Ok(());
    }
    let (can_self_update, cannot_self_update_reason) =
        match (&manager, check_dir_writable(&install_dir)) {
            (Some((name, command)), _) => (
                false,
                Some(format!("Installed with {name}. To update it: {command}")),
            ),
            (None, Ok(())) => (true, None),
            (None, Err(reason)) => (false, Some(reason)),
        };
    if manager.is_none() {
        remove_stale_old_binaries(&install_dir);
    }

    let meta_client = build_http_client(&base_url, Duration::from_secs(METADATA_TIMEOUT_SECS))?;
    let manifest = fetch_verified_manifest(&meta_client, &base_str, &allowed_signers).await?;

    let current_raw = env!("CARGO_PKG_VERSION");
    let current_sv = parse_semver(current_raw)?;
    let latest_sv = parse_semver(&manifest.latest)?;
    let published_ts = manifest
        .releases
        .iter()
        .find(|r| parse_semver(&r.version).is_ok_and(|sv| sv == latest_sv))
        .and_then(|r| r.published_ts)
        .or(manifest.published_ts);

    if check {
        let daemon_health = probe_daemon_health(active_url, token).await;
        let daemon_version = daemon_health
            .as_ref()
            .map(|h| format_version_tag(&h.version));
        let update_available = latest_sv > current_sv;
        let status = if update_available {
            "update_available"
        } else {
            "up_to_date"
        };

        if json_mode {
            let payload = json!({
                "status": status,
                "current_version": current_sv.canonical_tag(),
                "latest_version": latest_sv.canonical_tag(),
                "update_available": update_available,
                "daemon_version": daemon_version,
                "target_triple": target_triple,
                "install_dir": install_dir.display().to_string(),
                "can_self_update": can_self_update,
                "cannot_self_update_reason": cannot_self_update_reason,
                "base_url": base_str,
                "signed_by": UPDATE_SIGNER_IDENTITY,
                "published_ts": published_ts,
                "release_notes_url": release_notes_url(&latest_sv.canonical_tag()),
            });
            crate::emit_json(&payload)?;
        } else if update_available {
            crate::print_out(&format!(
                "Update available: {} -> {} (verified by {} via {})",
                current_sv.canonical_tag(),
                latest_sv.canonical_tag(),
                UPDATE_SIGNER_IDENTITY,
                base_str
            ));
            crate::print_out(&whats_new(&latest_sv.canonical_tag()));
            if let Some(dv) = daemon_version {
                crate::print_out(&format!("  Running daemon : {dv}"));
            }
            crate::print_out(&format!("  Target         : {target_triple}"));
            crate::print_out(&format!("  Install dir    : {}", install_dir.display()));
            if let Some(reason) = cannot_self_update_reason {
                crate::print_out(&format!("  Warning        : {reason}"));
            } else {
                crate::print_out("  Run `helmroom update` to download, verify, and install.");
            }
        } else {
            crate::print_out(&format!(
                "Up to date ({}) - verified by {} via {}",
                current_sv.canonical_tag(),
                UPDATE_SIGNER_IDENTITY,
                base_str
            ));
            if let Some(dv) = daemon_version {
                crate::print_out(&format!("  Running daemon : {dv}"));
            }
        }
        return Ok(());
    }

    let selected_raw = requested_version
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&manifest.latest);
    let target_sv = parse_semver(selected_raw)?;

    match check_upgrade_policy(current_raw, &target_sv.canonical_tag())? {
        UpgradeDecision::UpToDate => {
            if json_mode {
                crate::emit_json(&json!({
                    "status": "up_to_date",
                    "current_version": current_sv.canonical_tag(),
                    "latest_version": target_sv.canonical_tag(),
                    "updated": false,
                    "restarted": false,
                    "install_dir": install_dir.display().to_string(),
                    "signed_by": UPDATE_SIGNER_IDENTITY,
                }))?;
            } else {
                crate::print_out(&format!(
                    "Helmroom {} is already up to date.",
                    current_sv.canonical_tag()
                ));
            }
            return Ok(());
        }
        UpgradeDecision::UpgradeAvailable => {}
    }

    if !manifest.releases.is_empty()
        && !manifest
            .releases
            .iter()
            .any(|r| parse_semver(&r.version).is_ok_and(|sv| sv == target_sv))
    {
        return Err(CaptainError::new(
            ErrorCode::NotFound,
            format!(
                "Version {} was not found in signed releases.json.",
                target_sv.canonical_tag()
            ),
            "Choose a published version listed in releases.json.",
        ));
    }

    if !can_self_update {
        return Err(CaptainError::new(
            ErrorCode::Forbidden,
            cannot_self_update_reason
                .unwrap_or_else(|| "Install directory is not writable.".to_string()),
            "Ensure your user owns the Helmroom install directory or reinstall into ~/.local/bin.",
        ));
    }

    let target_tag = target_sv.canonical_tag();
    if !json_mode {
        crate::print_out(&format!(
            "Updating Helmroom {} -> {target_tag}\n{}",
            current_sv.canonical_tag(),
            whats_new(&target_tag)
        ));
    }
    let sums_bytes = fetch_bounded_bytes(
        &meta_client,
        &format!("{base_str}/{target_tag}/SHA256SUMS"),
        MAX_UPDATE_METADATA_BYTES,
        "SHA256SUMS",
    )
    .await?;
    let sums_sig_bytes = fetch_bounded_bytes(
        &meta_client,
        &format!("{base_str}/{target_tag}/SHA256SUMS.sig"),
        MAX_UPDATE_METADATA_BYTES,
        "SHA256SUMS.sig",
    )
    .await?;
    verify_openssh_signature(
        &sums_bytes,
        &sums_sig_bytes,
        &allowed_signers,
        &format!("{target_tag}/SHA256SUMS"),
    )?;

    let sums_text = String::from_utf8(sums_bytes).map_err(|err| {
        CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Verified SHA256SUMS is not valid UTF-8: {err}"),
            "Refusing malformed SHA256SUMS manifest.",
        )
    })?;
    let expected_sha_hex = parse_sha256sums(&sums_text, &archive_name)?;
    let expected_sha_bytes = decode_sha256_hex(&expected_sha_hex)?;

    if let Some(manifest_art) = manifest
        .releases
        .iter()
        .find(|r| parse_semver(&r.version).is_ok_and(|sv| sv == target_sv))
        .and_then(|r| r.artifacts.iter().find(|a| a.name == archive_name))
        && !manifest_art.sha256.trim().is_empty()
    {
        let manifest_sha_bytes = decode_sha256_hex(&manifest_art.sha256)?;
        if !constant_time_eq_bytes(&manifest_sha_bytes, &expected_sha_bytes) {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!(
                    "Checksum mismatch between releases.json and SHA256SUMS for {archive_name}."
                ),
                "Refusing inconsistent release metadata.",
            ));
        }
    }

    let work_dir = TempUpdateDir::new("helmroom-update")?;
    let archive_path = work_dir.path().join(&archive_name);
    let archive_url = format!("{base_str}/{target_tag}/{archive_name}");
    let download_client = build_http_client(&base_url, Duration::from_secs(DOWNLOAD_TIMEOUT_SECS))?;

    let mut resp = download_client
        .get(&archive_url)
        .send()
        .await
        .map_err(|err| {
            CaptainError::new(
                ErrorCode::ProviderUnavailable,
                format!("Failed downloading {archive_name} from {archive_url}: {err}"),
                "Verify network connectivity and retry.",
            )
        })?;
    if !resp.status().is_success() {
        return Err(CaptainError::new(
            ErrorCode::ProviderUnavailable,
            format!(
                "Downloading {archive_name} failed with HTTP {}.",
                resp.status().as_u16()
            ),
            "Verify the release archive exists for your platform.",
        ));
    }
    if let Some(cl) = resp.content_length()
        && cl > MAX_UPDATE_ARCHIVE_BYTES
    {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!(
                "Release archive {archive_name} ({cl} bytes) exceeds {} byte safety cap.",
                MAX_UPDATE_ARCHIVE_BYTES
            ),
            "Refusing oversized release archive.",
        ));
    }

    let mut file = File::create(&archive_path).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed creating temp archive file: {err}"),
            "Check disk space.",
        )
    })?;
    let mut hasher = StreamingSha256::new();
    let mut downloaded: u64 = 0;
    while let Some(chunk) = resp.chunk().await.map_err(|err| {
        CaptainError::new(
            ErrorCode::ProviderUnavailable,
            format!("Download stream interrupted for {archive_name}: {err}"),
            "Retry `helmroom update`.",
        )
    })? {
        let chunk_len = u64::try_from(chunk.len()).unwrap_or(u64::MAX);
        downloaded = downloaded.saturating_add(chunk_len);
        if downloaded > MAX_UPDATE_ARCHIVE_BYTES {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!(
                    "Release archive {archive_name} exceeded {} byte safety cap.",
                    MAX_UPDATE_ARCHIVE_BYTES
                ),
                "Refusing oversized release archive.",
            ));
        }
        hasher.update(&chunk);
        file.write_all(&chunk).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed writing archive bytes: {err}"),
                "Check disk space.",
            )
        })?;
    }
    file.flush().map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed flushing staged archive: {err}"),
            "Check disk space.",
        )
    })?;
    file.sync_all().map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed syncing staged archive: {err}"),
            "Check disk space.",
        )
    })?;
    drop(file);

    let actual_sha_bytes = hasher.finalize_bytes();
    if !constant_time_eq_bytes(&actual_sha_bytes, &expected_sha_bytes) {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!(
                "SHA-256 mismatch for {archive_name}: expected {expected_sha_hex}, got {}.",
                hex_encode_bytes(&actual_sha_bytes)
            ),
            "The downloaded archive did not match the signed SHA256SUMS digest. No binaries were modified.",
        ));
    }

    let unpack_dir = work_dir.path().join("unpack");
    let optional_desktop_bin = optional_desktop_binary_for_target(target_triple);
    let staged_bins = inspect_and_extract_archive(
        &archive_path,
        &unpack_dir,
        expected_bins,
        optional_desktop_bin,
    )?;
    let expected_bare = target_sv.bare_version();
    for staged in &staged_bins {
        if staged.verify_version_cli {
            verify_staged_binary_version(&staged.name, &staged.path, &expected_bare)?;
        }
    }

    atomic_swap_binaries(&staged_bins, &install_dir)?;

    let mut restarted = false;
    let mut daemon_version: Option<String> = None;
    let mut restart_note: Option<String> = None;

    let is_local_daemon = Url::parse(active_url)
        .ok()
        .and_then(|u| u.host_str().map(is_explicit_loopback_host))
        .unwrap_or(false);
    let is_running = is_local_daemon
        && probe_daemon_health(active_url, token.clone())
            .await
            .is_some();
    if is_running {
        if no_restart {
            restart_note = Some(
                "helmroomd still runs the old version. Restart it with: helmroom restart"
                    .to_string(),
            );
        } else {
            let api = ApiClient::new(active_url, token)?;
            match api
                .request_json::<(), RestartDaemonResponse>(Method::POST, "/v1/system/restart", None)
                .await
            {
                Ok(_) => {
                    let health = wait_for_daemon_healthy(&api, Some(&expected_bare)).await?;
                    restarted = true;
                    daemon_version = Some(format_version_tag(&health.version));
                }
                Err(err) => {
                    restart_note = Some(format!(
                        "helmroomd still runs the old version, because it could not be restarted: {} ({}) Restart it with: helmroom restart",
                        err.message, err.hint
                    ));
                }
            }
        }
    }

    if json_mode {
        crate::emit_json(&json!({
            "status": "updated",
            "previous_version": current_sv.canonical_tag(),
            "installed_version": target_tag,
            "updated": true,
            "restarted": restarted,
            "daemon_version": daemon_version,
            "restart_note": restart_note,
            "install_dir": install_dir.display().to_string(),
            "signed_by": UPDATE_SIGNER_IDENTITY,
            "release_notes_url": release_notes_url(&target_tag),
        }))?;
    } else {
        crate::print_out(&format!(
            "Updated Helmroom {} -> {} in {}",
            current_sv.canonical_tag(),
            target_tag,
            install_dir.display()
        ));
        crate::print_out(&whats_new(&target_tag));
        if restarted {
            crate::print_out(&format!(
                "Daemon restarted and healthy ({}).",
                daemon_version.as_deref().unwrap_or(&target_tag)
            ));
        } else if let Some(note) = restart_note {
            crate::print_out(&note);
        }
    }

    Ok(())
}

pub async fn handle_restart_cmd(api: &ApiClient, json_mode: bool) -> Result<(), CaptainError> {
    let resp: RestartDaemonResponse = api
        .request_json::<(), RestartDaemonResponse>(Method::POST, "/v1/system/restart", None)
        .await?;
    let health = wait_for_daemon_healthy(api, None).await?;
    let live_version = format_version_tag(&health.version);

    if json_mode {
        crate::emit_json(&json!({
            "ok": true,
            "restarted": true,
            "previous_version": resp.version,
            "version": live_version,
            "mode": health.mode,
        }))?;
    } else {
        crate::print_out(&format!(
            "Helmroom daemon restarted and healthy ({live_version}, mode={}).",
            health.mode
        ));
    }
    Ok(())
}

fn hex_encode_bytes(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(char::from(HEX[usize::from(b >> 4)]));
        out.push(char::from(HEX[usize::from(b & 0x0f)]));
    }
    out
}

#[cfg(test)]
mod tests {
    use std::fs;
    #[cfg(unix)]
    use std::path::Path;
    use std::process::{Command, Stdio};

    #[cfg(unix)]
    use super::package_manager;
    use super::{
        CaptainError, TempUpdateDir, UPDATE_SIGNER_IDENTITY, atomic_swap_binaries,
        inspect_and_extract_archive, optional_desktop_binary_for_target, pinned_allowed_signers,
        release_notes_url, remove_stale_old_binaries, tar_program, whats_new,
    };

    #[test]
    fn an_update_names_the_release_notes_of_its_version_on_a_line_of_its_own() {
        // why: `helmroom update --check` and `helmroom update` both print this line, and people and scripts look for it by its first words
        assert_eq!(
            whats_new("v1.4.0"),
            "What's new: https://github.com/AgentOSS-org/helmroom/releases/tag/v1.4.0"
        );
        assert_eq!(
            release_notes_url("v1.4.0"),
            "https://github.com/AgentOSS-org/helmroom/releases/tag/v1.4.0"
        );
    }

    #[test]
    fn optional_desktop_binary_name_matches_target_os() {
        assert_eq!(
            optional_desktop_binary_for_target("x86_64-unknown-linux-gnu"),
            "helmroom-desktop"
        );
        assert_eq!(
            optional_desktop_binary_for_target("aarch64-apple-darwin"),
            "helmroom-desktop"
        );
        assert_eq!(
            optional_desktop_binary_for_target("x86_64-pc-windows-msvc"),
            "helmroom-desktop.exe"
        );
    }

    #[test]
    fn cleanup_stale_windows_old_binaries_removes_desktop_old()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = TempUpdateDir::new("helmroom-cli-old-cleanup")?;
        for name in [
            "helmroom.exe.old",
            "helmroomd.exe.old",
            "helmroom-desktop.exe.old",
        ] {
            fs::write(dir.path().join(name), b"old")?;
        }
        remove_stale_old_binaries(dir.path());
        for name in [
            "helmroom.exe.old",
            "helmroomd.exe.old",
            "helmroom-desktop.exe.old",
        ] {
            assert!(!dir.path().join(name).exists());
        }
        Ok(())
    }

    #[test]
    fn cli_updater_swaps_optional_desktop_when_present_and_preserves_when_absent()
    -> Result<(), Box<dyn std::error::Error>> {
        let exe = std::env::consts::EXE_SUFFIX;
        let (cli, daemon, desktop) = (
            format!("helmroom{exe}"),
            format!("helmroomd{exe}"),
            format!("helmroom-desktop{exe}"),
        );
        let (cli, daemon, desktop) = (cli.as_str(), daemon.as_str(), desktop.as_str());
        let (create, ext) = if cfg!(windows) {
            ("-acf", "zip")
        } else {
            ("-czf", "tar.gz")
        };
        let work = TempUpdateDir::new("helmroom-cli-optional-desktop")?;
        let stage_with = work.path().join("stage-with");
        let stage_without = work.path().join("stage-without");
        let install_dir = work.path().join("install");
        fs::create_dir_all(&stage_with)?;
        fs::create_dir_all(&stage_without)?;
        fs::create_dir_all(&install_dir)?;

        fs::write(stage_with.join(cli), b"cli-1.1")?;
        fs::write(stage_with.join(daemon), b"daemon-1.1")?;
        fs::write(stage_with.join(desktop), b"desktop-1.1")?;
        let archive_with = work.path().join(format!("with.{ext}"));
        let st1 = Command::new(tar_program())
            .args([create])
            .arg(&archive_with)
            .arg("-C")
            .arg(&stage_with)
            .args([cli, daemon, desktop])
            .stdin(Stdio::null())
            .status()?;
        assert!(st1.success());

        let unpack_with = work.path().join("unpack-with");
        let staged_with =
            inspect_and_extract_archive(&archive_with, &unpack_with, &[cli, daemon], desktop)?;
        assert_eq!(staged_with.len(), 3);
        assert!(staged_with[0].verify_version_cli);
        assert!(staged_with[1].verify_version_cli);
        assert!(!staged_with[2].verify_version_cli);
        atomic_swap_binaries(&staged_with, &install_dir)?;
        assert_eq!(fs::read(install_dir.join(desktop))?, b"desktop-1.1");

        fs::write(stage_without.join(cli), b"cli-1.2")?;
        fs::write(stage_without.join(daemon), b"daemon-1.2")?;
        let archive_without = work.path().join(format!("without.{ext}"));
        let st2 = Command::new(tar_program())
            .args([create])
            .arg(&archive_without)
            .arg("-C")
            .arg(&stage_without)
            .args([cli, daemon])
            .stdin(Stdio::null())
            .status()?;
        assert!(st2.success());

        let unpack_without = work.path().join("unpack-without");
        let staged_without = inspect_and_extract_archive(
            &archive_without,
            &unpack_without,
            &[cli, daemon],
            desktop,
        )?;
        assert_eq!(staged_without.len(), 2);
        atomic_swap_binaries(&staged_without, &install_dir)?;
        assert_eq!(fs::read(install_dir.join(cli))?, b"cli-1.2");
        assert_eq!(fs::read(install_dir.join(daemon))?, b"daemon-1.2");
        assert_eq!(fs::read(install_dir.join(desktop))?, b"desktop-1.1");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_program_from_a_package_manager_is_left_to_it() -> Result<(), Box<dyn std::error::Error>> {
        let root = std::env::temp_dir().join(format!("helmroom-manager-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let manager = |path: &str| package_manager(Path::new(path));
        for (path, name, command) in [
            (
                "/opt/homebrew/Cellar/helmroom/1.4.0/bin/helmroom",
                "Homebrew",
                "brew upgrade helmroom",
            ),
            (
                "/usr/local/lib/node_modules/@agentoss/helmroom/bin/helmroom",
                "npm",
                "npm install -g @agentoss/helmroom@latest",
            ),
            (
                "/nix/store/abc-helmroom-1.4.0/bin/helmroom",
                "Nix",
                "nix profile upgrade helmroom",
            ),
        ] {
            assert_eq!(manager(path), Some((name, command.to_string())), "{path}");
        }
        for path in [
            "/usr/bin/helmroom",
            "/bin/helmroom",
            "/snap/helmroom/1/helmroom",
        ] {
            let found = manager(path).map(|(name, _)| name);
            assert_eq!(found, Some("your system's package manager"), "{path}");
        }
        for path in [
            "/usr/local/bin/helmroom",
            "/home/ada/.local/bin/helmroom",
            "/opt/helmroom",
        ] {
            assert_eq!(manager(path), None, "{path}");
        }

        // A link in PATH leads to the folder of the package manager.
        let cellar = root.join("Cellar/helmroom/1.4.0/bin");
        fs::create_dir_all(&cellar)?;
        fs::write(cellar.join("helmroom"), "")?;
        std::os::unix::fs::symlink(cellar.join("helmroom"), root.join("helmroom"))?;
        let linked = package_manager(&root.join("helmroom")).map(|(name, _)| name);
        assert_eq!(linked, Some("Homebrew"));

        // In the folder of Cargo, only what Cargo put there is its own.
        let cargo = root.join("cargo/bin");
        fs::create_dir_all(&cargo)?;
        fs::write(cargo.join("helmroom"), "")?;
        assert_eq!(package_manager(&cargo.join("helmroom")), None);
        fs::write(
            root.join("cargo/.crates.toml"),
            "[v1]\n\"helmroom 1.4.0 (git)\" = []\n",
        )?;
        let known = package_manager(&cargo.join("helmroom")).map(|(name, _)| name);
        assert_eq!(known, Some("Cargo"));
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn the_updater_trusts_exactly_the_keys_of_both_installers() -> Result<(), CaptainError> {
        let keys = |script: &str, begin: &str, end: &str| {
            let (_, rest) = script.split_once(begin)?;
            let (keys, _) = rest.split_once(end)?;
            Some(keys.replace("\r\n", "\n").trim().to_string())
        };
        let mine = pinned_allowed_signers()?.trim().to_string();
        assert!(
            mine.lines().count() > 0 && mine.contains(UPDATE_SIGNER_IDENTITY),
            "{mine}"
        );
        let shell = include_str!("../../../install/install.sh");
        let shell = keys(shell, "ALLOWED_SIGNERS_CONTENT='", "'");
        assert_eq!(shell.as_deref(), Some(mine.as_str()));
        let powershell = include_str!("../../../install/install.ps1");
        let powershell = keys(powershell, "$AllowedSigners = @'", "\n'@");
        assert_eq!(powershell.as_deref(), Some(mine.as_str()));
        Ok(())
    }
}
