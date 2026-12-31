use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use helmroom_core::error::{CaptainError, ErrorCode};
use helmroom_core::platform::tar_program;
use helmroom_core::security::is_explicit_loopback_host;
use helmroom_core::update::{
    DEFAULT_UPDATE_BASE_URL, MAX_UPDATE_ARCHIVE_BYTES, MAX_UPDATE_METADATA_BYTES, ReleasesManifest,
    StreamingSha256, SystemUpdateCheckResponse, UPDATE_SIGNER_IDENTITY, UPDATE_SIGNER_NAMESPACE,
    UpgradeDecision, archive_name_for_target, check_upgrade_policy, current_target_triple,
    decode_sha256_hex, expected_binaries_for_target, format_version_tag, parse_semver,
    parse_sha256sums, pinned_allowed_signers, validate_allowed_signers,
    validate_archive_entry_path, validate_update_base_url,
};
use reqwest::Client;
use reqwest::redirect::Policy;
use subtle::ConstantTimeEq;
use tokio::io::AsyncWriteExt;
use url::Url;

const MAX_ARCHIVE_ENTRIES: usize = 512;
const METADATA_TIMEOUT_SECS: u64 = 30;
const DOWNLOAD_TIMEOUT_SECS: u64 = 300;
const VERSION_PROBE_TIMEOUT_SECS: u64 = 10;

static WRITE_PROBE_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone)]
pub struct UpdaterConfig {
    pub base_url: String,
    pub allowed_signers_override: Option<String>,
    pub current_version: String,
    pub target_triple: Option<String>,
    pub install_dir_override: Option<PathBuf>,
}

impl Default for UpdaterConfig {
    fn default() -> Self {
        Self::production()
    }
}

impl UpdaterConfig {
    #[must_use]
    pub fn production() -> Self {
        let base_url = std::env::var("HELMROOM_UPDATE_BASE_URL")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| DEFAULT_UPDATE_BASE_URL.to_string());
        Self {
            base_url,
            allowed_signers_override: None,
            current_version: env!("CARGO_PKG_VERSION").to_string(),
            target_triple: None,
            install_dir_override: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyUpdateResult {
    pub previous_version: String,
    pub installed_version: String,
    pub install_dir: String,
}

#[must_use]
pub fn clean_current_exe_path(exe: &Path) -> PathBuf {
    // why: on Linux, renaming over a running executable causes /proc/self/exe to report a trailing " (deleted)" suffix
    let raw = exe.to_string_lossy();
    if let Some(stripped) = raw.strip_suffix(" (deleted)") {
        return PathBuf::from(stripped);
    }
    exe.to_path_buf()
}

pub fn resolve_install_dir(cfg: &UpdaterConfig) -> Result<PathBuf, CaptainError> {
    if let Some(dir) = &cfg.install_dir_override {
        return Ok(dir.clone());
    }
    let exe = std::env::current_exe().map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed locating current executable path: {err}"),
            "Check binary permissions or run `helmroom update` directly.",
        )
    })?;
    let cleaned = clean_current_exe_path(&exe);
    cleaned.parent().map(Path::to_path_buf).ok_or_else(|| {
        CaptainError::new(
            ErrorCode::Internal,
            format!(
                "Could not determine parent install directory for '{}'.",
                cleaned.display()
            ),
            "Install helmroom and helmroomd into a standard user bin directory.",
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

/// Why the program in `install_dir` cannot update itself there.
fn self_update_problem(install_dir: &Path) -> Option<String> {
    let name = if cfg!(windows) {
        "helmroomd.exe"
    } else {
        "helmroomd"
    };
    match package_manager(&install_dir.join(name)) {
        Some((name, command)) => Some(format!("Installed with {name}. To update it: {command}")),
        None => check_dir_writable(install_dir).err(),
    }
}

pub fn check_dir_writable(dir: &Path) -> Result<(), String> {
    if !dir.is_dir() {
        return Err(format!(
            "Install directory '{}' does not exist.",
            dir.display()
        ));
    }
    let seq = WRITE_PROBE_SEQ.fetch_add(1, Ordering::Relaxed);
    let probe = dir.join(format!(
        ".helmroom-write-probe.{}.{seq}",
        std::process::id()
    ));
    let created = OpenOptions::new().write(true).create_new(true).open(&probe);
    match created {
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

fn resolve_allowed_signers(cfg: &UpdaterConfig) -> Result<String, CaptainError> {
    match &cfg.allowed_signers_override {
        Some(raw) => validate_allowed_signers(raw),
        None => pinned_allowed_signers(),
    }
}

fn resolve_target_triple(cfg: &UpdaterConfig) -> Result<String, CaptainError> {
    match &cfg.target_triple {
        Some(t) => {
            let _ = archive_name_for_target(t)?;
            Ok(t.clone())
        }
        None => Ok(current_target_triple()?.to_string()),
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
            format!("Failed building updater HTTP client: {err}"),
            "Verify system TLS certificates and network configuration.",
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
            "Verify internet connectivity and DNS resolution for the release mirror.",
        )
    })?;
    let status = resp.status();
    if status == reqwest::StatusCode::NOT_FOUND {
        return Err(CaptainError::new(
            ErrorCode::NotFound,
            format!("Release resource {label} not found at {url} (HTTP 404)."),
            "Verify the requested release version exists for this platform.",
        ));
    }
    if !status.is_success() {
        return Err(CaptainError::new(
            ErrorCode::ProviderUnavailable,
            format!("Fetching {label} failed with HTTP {}.", status.as_u16()),
            "Retry shortly or verify the release mirror status.",
        ));
    }
    if let Some(cl) = resp.content_length()
        && cl > max_bytes
    {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("{label} exceeded maximum allowed size of {max_bytes} bytes."),
            "Refusing oversized release metadata response.",
        ));
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|err| {
        CaptainError::new(
            ErrorCode::ProviderUnavailable,
            format!("Error reading {label} response stream: {err}"),
            "Retry the update check.",
        )
    })? {
        let next_len = u64::try_from(buf.len().saturating_add(chunk.len())).unwrap_or(u64::MAX);
        if next_len > max_bytes {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("{label} exceeded maximum allowed size of {max_bytes} bytes."),
                "Refusing oversized release metadata response.",
            ));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

async fn verify_openssh_signature(
    payload: Vec<u8>,
    signature: Vec<u8>,
    allowed_signers: String,
    label: String,
) -> Result<(), CaptainError> {
    tokio::task::spawn_blocking(move || {
        verify_openssh_signature_sync(&payload, &signature, &allowed_signers, &label)
    })
    .await
    .map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Signature verification worker failed: {err}"),
            "Retry the update command.",
        )
    })?
}

fn verify_openssh_signature_sync(
    payload: &[u8],
    signature: &[u8],
    allowed_signers: &str,
    label: &str,
) -> Result<(), CaptainError> {
    let dir = tempfile::tempdir().map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed creating verification temp directory: {err}"),
            "Check temporary directory permissions and free space.",
        )
    })?;
    let signers_path = dir.path().join("allowed_signers");
    let payload_path = dir.path().join("payload");
    let sig_path = dir.path().join("payload.sig");

    fs::write(&signers_path, allowed_signers).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed staging allowed_signers: {err}"),
            "Check temporary directory permissions.",
        )
    })?;
    fs::write(&payload_path, payload).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed staging {label} for signature check: {err}"),
            "Check temporary directory permissions.",
        )
    })?;
    fs::write(&sig_path, signature).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed staging {label}.sig for signature check: {err}"),
            "Check temporary directory permissions.",
        )
    })?;

    let payload_file = File::open(&payload_path).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed opening staged {label}: {err}"),
            "Check temporary directory permissions.",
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
                    "Install OpenSSH (`ssh-keygen`) so release signatures can be verified before updating.",
                )
            } else {
                CaptainError::new(
                    ErrorCode::Internal,
                    format!("Failed executing ssh-keygen to verify {label}: {err}"),
                    "Ensure OpenSSH `ssh-keygen` is executable.",
                )
            }
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.trim();
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("OpenSSH signature verification failed for {label}: {detail}"),
            "The release artifact failed cryptographic verification against pinned YubiKey signers. No binaries were modified.",
        ));
    }
    Ok(())
}

async fn fetch_verified_manifest(
    client: &Client,
    base_str: &str,
    allowed_signers: &str,
) -> Result<ReleasesManifest, CaptainError> {
    let manifest_url = format!("{base_str}/releases.json");
    let sig_url = format!("{base_str}/releases.json.sig");

    let manifest_bytes = fetch_bounded_bytes(
        client,
        &manifest_url,
        MAX_UPDATE_METADATA_BYTES,
        "releases.json",
    )
    .await?;
    let sig_bytes = fetch_bounded_bytes(
        client,
        &sig_url,
        MAX_UPDATE_METADATA_BYTES,
        "releases.json.sig",
    )
    .await?;

    verify_openssh_signature(
        manifest_bytes.clone(),
        sig_bytes,
        allowed_signers.to_string(),
        "releases.json".to_string(),
    )
    .await?;

    serde_json::from_slice::<ReleasesManifest>(&manifest_bytes).map_err(|err| {
        CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Verified releases.json could not be parsed: {err}"),
            "The release manifest schema is malformed.",
        )
    })
}

pub async fn check_for_update(
    cfg: &UpdaterConfig,
) -> Result<SystemUpdateCheckResponse, CaptainError> {
    let base_url = validate_update_base_url(&cfg.base_url)?;
    let base_str = base_url.as_str().trim_end_matches('/').to_string();
    let allowed_signers = resolve_allowed_signers(cfg)?;
    let target_triple = resolve_target_triple(cfg)?;
    let install_dir = resolve_install_dir(cfg)?;
    let cannot_self_update_reason = self_update_problem(&install_dir);
    let can_self_update = cannot_self_update_reason.is_none();

    let client = build_http_client(&base_url, Duration::from_secs(METADATA_TIMEOUT_SECS))?;
    let manifest = fetch_verified_manifest(&client, &base_str, &allowed_signers).await?;

    let current_sv = parse_semver(&cfg.current_version)?;
    let latest_sv = parse_semver(&manifest.latest)?;
    let update_available = latest_sv > current_sv;
    let published_ts = manifest
        .releases
        .iter()
        .find(|r| parse_semver(&r.version).is_ok_and(|sv| sv == latest_sv))
        .and_then(|r| r.published_ts)
        .or(manifest.published_ts);

    Ok(SystemUpdateCheckResponse {
        current_version: current_sv.canonical_tag(),
        latest_version: latest_sv.canonical_tag(),
        update_available,
        target_triple,
        install_dir: install_dir.display().to_string(),
        can_self_update,
        cannot_self_update_reason,
        base_url: base_str,
        signed_by: UPDATE_SIGNER_IDENTITY.to_string(),
        published_ts,
    })
}

pub async fn apply_update(
    cfg: &UpdaterConfig,
    requested_version: Option<&str>,
) -> Result<ApplyUpdateResult, CaptainError> {
    let base_url = validate_update_base_url(&cfg.base_url)?;
    let base_str = base_url.as_str().trim_end_matches('/').to_string();
    let allowed_signers = resolve_allowed_signers(cfg)?;
    let target_triple = resolve_target_triple(cfg)?;
    let archive_name = archive_name_for_target(&target_triple)?;
    let expected_bins = expected_binaries_for_target(&target_triple)?;
    let install_dir = resolve_install_dir(cfg)?;

    let meta_client = build_http_client(&base_url, Duration::from_secs(METADATA_TIMEOUT_SECS))?;
    let manifest = fetch_verified_manifest(&meta_client, &base_str, &allowed_signers).await?;

    let selected_raw = match requested_version.map(str::trim).filter(|s| !s.is_empty()) {
        Some(v) => v.to_string(),
        None => manifest.latest.clone(),
    };
    let current_sv = parse_semver(&cfg.current_version)?;
    let target_sv = parse_semver(&selected_raw)?;

    match check_upgrade_policy(&cfg.current_version, &target_sv.canonical_tag())? {
        UpgradeDecision::UpToDate => {
            return Err(CaptainError::new(
                ErrorCode::Conflict,
                format!(
                    "Helmroom is already running {} (up to date).",
                    current_sv.canonical_tag()
                ),
                "No update is required.",
            ));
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

    if let Some(reason) = self_update_problem(&install_dir) {
        return Err(CaptainError::new(
            ErrorCode::Forbidden,
            reason,
            "Ensure the user running helmroomd owns the install directory, or reinstall into ~/.local/bin.",
        ));
    }

    let target_tag = target_sv.canonical_tag();
    let sums_url = format!("{base_str}/{target_tag}/SHA256SUMS");
    let sums_sig_url = format!("{base_str}/{target_tag}/SHA256SUMS.sig");
    let sums_bytes = fetch_bounded_bytes(
        &meta_client,
        &sums_url,
        MAX_UPDATE_METADATA_BYTES,
        "SHA256SUMS",
    )
    .await?;
    let sums_sig_bytes = fetch_bounded_bytes(
        &meta_client,
        &sums_sig_url,
        MAX_UPDATE_METADATA_BYTES,
        "SHA256SUMS.sig",
    )
    .await?;

    verify_openssh_signature(
        sums_bytes.clone(),
        sums_sig_bytes,
        allowed_signers,
        format!("{target_tag}/SHA256SUMS"),
    )
    .await?;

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
        if !bool::from(manifest_sha_bytes.ct_eq(&expected_sha_bytes)) {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!(
                    "Checksum mismatch between releases.json and SHA256SUMS for {archive_name}."
                ),
                "Refusing inconsistent release metadata.",
            ));
        }
    }

    let work_dir = tempfile::tempdir().map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed creating temporary staging directory: {err}"),
            "Check disk space and temporary directory permissions.",
        )
    })?;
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

    let mut file = tokio::fs::File::create(&archive_path)
        .await
        .map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed creating temp archive file: {err}"),
                "Check temporary directory permissions and free space.",
            )
        })?;
    let mut hasher = StreamingSha256::new();
    let mut downloaded: u64 = 0;
    while let Some(chunk) = resp.chunk().await.map_err(|err| {
        CaptainError::new(
            ErrorCode::ProviderUnavailable,
            format!("Download stream interrupted for {archive_name}: {err}"),
            "Retry the update.",
        )
    })? {
        let chunk_len = u64::try_from(chunk.len()).unwrap_or(u64::MAX);
        downloaded = downloaded.saturating_add(chunk_len);
        if downloaded > MAX_UPDATE_ARCHIVE_BYTES {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!(
                    "Release archive {archive_name} exceeded {} byte safety cap during streaming.",
                    MAX_UPDATE_ARCHIVE_BYTES
                ),
                "Refusing oversized release archive.",
            ));
        }
        hasher.update(&chunk);
        file.write_all(&chunk).await.map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed writing archive bytes to staging file: {err}"),
                "Check free disk space.",
            )
        })?;
    }
    file.flush().await.map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed flushing staged archive: {err}"),
            "Check free disk space.",
        )
    })?;
    file.sync_all().await.map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed syncing staged archive: {err}"),
            "Check free disk space.",
        )
    })?;
    drop(file);

    let actual_sha_bytes = hasher.finalize_bytes();
    if !bool::from(actual_sha_bytes.ct_eq(&expected_sha_bytes)) {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!(
                "SHA-256 mismatch for {archive_name}: expected {expected_sha_hex}, got {}.",
                hex::encode(actual_sha_bytes)
            ),
            "The downloaded archive did not match the signed SHA256SUMS digest. No binaries were modified.",
        ));
    }

    let unpack_dir = work_dir.path().join("unpack");
    let archive_path_clone = archive_path.clone();
    let unpack_dir_clone = unpack_dir.clone();
    let optional_desktop_bin = optional_desktop_binary_for_target(&target_triple);
    let staged_bins = tokio::task::spawn_blocking(move || {
        inspect_and_extract_archive(
            &archive_path_clone,
            &unpack_dir_clone,
            expected_bins,
            optional_desktop_bin,
        )
    })
    .await
    .map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Archive extraction worker failed: {err}"),
            "Retry the update.",
        )
    })??;

    let expected_bare_version = target_sv.bare_version();
    for staged in &staged_bins {
        if staged.verify_version_cli {
            verify_staged_binary_version(&staged.name, &staged.path, &expected_bare_version)
                .await?;
        }
    }

    let install_dir_clone = install_dir.clone();
    tokio::task::spawn_blocking(move || atomic_swap_binaries(&staged_bins, &install_dir_clone))
        .await
        .map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Binary swap worker failed: {err}"),
                "Check permissions in the Helmroom install directory.",
            )
        })??;

    Ok(ApplyUpdateResult {
        previous_version: format_version_tag(&cfg.current_version),
        installed_version: target_tag,
        install_dir: install_dir.display().to_string(),
    })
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
                "Check temporary directory permissions.",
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
                    "Ensure `tar` is installed and available on PATH.",
                )
            })?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Failed extracting release archive: {}", stderr.trim()),
                "The archive could not be extracted cleanly. No binaries were modified.",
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
                    format!("Failed setting executable permissions on staged '{bin}': {err}"),
                    "Check temporary directory mount flags.",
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
                    "Refusing release archive containing symlinks.",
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
                                    "Failed setting executable permissions on staged '{optional_desktop_bin}': {err}"
                                ),
                                "Check temporary directory mount flags.",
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
                format!("Failed running `tar -tvzf` to inspect archive: {err}"),
                "Ensure `tar` is available on PATH.",
            )
        })?;
    if !verbose.status.success() {
        let stderr = String::from_utf8_lossy(&verbose.stderr);
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Archive inspection (`tar -tvzf`) failed: {}", stderr.trim()),
            "Refusing corrupt or malformed release archive.",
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
                    "Archive contains disallowed non-regular entry type '{}': {line}",
                    char::from(first)
                ),
                "Symlinks, hardlinks, devices, and special files are strictly refused in release archives.",
            ));
        }
        if line.contains(" -> ") || line.contains(" link to ") {
            return Err(CaptainError::new(
                ErrorCode::WorktreeEscape,
                format!("Archive contains disallowed link entry: {line}"),
                "Symlinks and hardlinks are strictly refused in release archives.",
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
                format!("Failed running `tar -tzf` to validate paths: {err}"),
                "Ensure `tar` is available on PATH.",
            )
        })?;
    if !names.status.success() {
        let stderr = String::from_utf8_lossy(&names.stderr);
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!(
                "Archive path listing (`tar -tzf`) failed: {}",
                stderr.trim()
            ),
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
                format!("Failed running `tar -tf` to inspect zip archive: {err}"),
                "Ensure Windows bsdtar (`tar.exe`) is available.",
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
            format!("Zip archive paths contained non-UTF-8 bytes: {err}"),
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
                format!("Failed extracting zip archive with `tar -xf`: {err}"),
                "Ensure Windows bsdtar (`tar.exe`) is available.",
            )
        })?;
    if !extract_out.status.success() {
        let stderr = String::from_utf8_lossy(&extract_out.stderr);
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Zip archive extraction failed: {}", stderr.trim()),
            "Refusing malformed release archive.",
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
            "Check temporary directory permissions.",
        )
    })? {
        let entry = entry_res.map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed reading extracted archive entry: {err}"),
                "Check temporary directory permissions.",
            )
        })?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed statting extracted path: {err}"),
                "Check temporary directory permissions.",
            )
        })?;
        if meta.file_type().is_symlink() {
            return Err(CaptainError::new(
                ErrorCode::WorktreeEscape,
                format!(
                    "Extracted archive contained unexpected symlink '{}'.",
                    path.display()
                ),
                "Refusing release archive containing symlinks.",
            ));
        }
        if meta.file_type().is_dir() {
            assert_no_symlinks_recursive(&path)?;
        }
    }
    Ok(())
}

async fn verify_staged_binary_version(
    bin_name: &str,
    staged_path: &Path,
    expected_bare_version: &str,
) -> Result<(), CaptainError> {
    let mut cmd = tokio::process::Command::new(staged_path);
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let output = tokio::time::timeout(
        Duration::from_secs(VERSION_PROBE_TIMEOUT_SECS),
        cmd.output(),
    )
    .await
    .map_err(|_| {
        CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Staged binary '{bin_name} --version' timed out after {VERSION_PROBE_TIMEOUT_SECS}s."),
            "Refusing unresponsive binary. No installed binaries were modified.",
        )
    })?
    .map_err(|err| {
        CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Failed executing staged binary '{bin_name} --version': {err}"),
            "The downloaded binary may be for an incompatible architecture or OS. No binaries were modified.",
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
            "Refusing broken release binary. No binaries were modified.",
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
                "Staged binary '{bin_name} --version' reported '{}', expected version '{expected_bare_version}'.",
                combined.trim()
            ),
            "Refusing version-mismatched release binary. No binaries were modified.",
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
            "Verify write permissions on the Helmroom install directory.",
        ));
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let pid = std::process::id();
        let mut prepared: Vec<(PathBuf, PathBuf)> = Vec::with_capacity(staged_bins.len());

        // why: stage and fsync all target binaries into install_dir before issuing any rename so a disk-full failure never leaves helmroom and helmroomd out of sync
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
                            format!(
                                "Failed creating temporary file '{}': {err}",
                                tmp_dest.display()
                            ),
                            "Check permissions and disk space in the install directory.",
                        )
                    })?;
                std::io::copy(&mut src, &mut dst).map_err(|err| {
                    CaptainError::new(
                        ErrorCode::Internal,
                        format!("Failed copying '{bin_name}' into install dir: {err}"),
                        "Check free disk space in the install directory.",
                    )
                })?;
                dst.sync_all().map_err(|err| {
                    CaptainError::new(
                        ErrorCode::Internal,
                        format!("Failed syncing '{bin_name}' to disk: {err}"),
                        "Check disk health and free space.",
                    )
                })?;
                fs::set_permissions(&tmp_dest, fs::Permissions::from_mode(0o755)).map_err(
                    |err| {
                        CaptainError::new(
                            ErrorCode::Internal,
                            format!(
                                "Failed setting 0755 permissions on '{}': {err}",
                                tmp_dest.display()
                            ),
                            "Check filesystem permissions.",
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
                    format!(
                        "Failed atomically replacing '{}': {err}",
                        final_dest.display()
                    ),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_daemon_from_a_package_manager_does_not_replace_itself() {
        let problem = |dir: &str| self_update_problem(Path::new(dir)).unwrap_or_default();
        assert_eq!(
            problem("/opt/homebrew/Cellar/helmroom/1.4.0/bin"),
            "Installed with Homebrew. To update it: brew upgrade helmroom"
        );
        let writable = std::env::temp_dir();
        assert_eq!(self_update_problem(&writable), None);
    }
}
