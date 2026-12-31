#![forbid(unsafe_code)]
// why: the tests that need shell scripts are Unix-only, which leaves their helpers unused on Windows
#![cfg_attr(windows, allow(dead_code, unused_imports))]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use helmroom_core::auth::{ActorType, Principal, Scope};
use helmroom_core::contract::{
    ApplySystemUpdateResponse, RestartDaemonResponse, SystemUpdateCheckResponse,
};
use helmroom_core::security::sha256_hex;
use helmroom_core::types::{MissionId, WorkerId, WorkspaceId};
use helmroom_core::update::{
    UPDATE_SIGNER_IDENTITY, UPDATE_SIGNER_NAMESPACE, archive_name_for_target, current_target_triple,
};
use helmroom_server::{AppConfig, AppState, RuntimeMode, Supervisor, UpdaterConfig, build_router};
use helmroom_store::CaptainStore;
use parking_lot::RwLock;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::watch;

type TestErr = Box<dyn std::error::Error + Send + Sync>;
type MockFiles = Arc<RwLock<BTreeMap<String, Vec<u8>>>>;

#[derive(Clone)]
struct MockMirrorState {
    files: MockFiles,
    manifest_hits: Arc<AtomicUsize>,
}

struct EphemeralSigner {
    _dir: tempfile::TempDir,
    key_path: std::path::PathBuf,
    allowed_signers: String,
}

impl EphemeralSigner {
    fn generate() -> Result<Self, TestErr> {
        let dir = tempfile::tempdir()?;
        let key_path = dir.path().join("release_ed25519");
        let out = Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-f"])
            .arg(&key_path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()?;
        if !out.status.success() {
            return Err(format!(
                "ssh-keygen keygen failed: {}",
                String::from_utf8_lossy(&out.stderr)
            )
            .into());
        }
        let pub_raw = fs::read_to_string(dir.path().join("release_ed25519.pub"))?;
        let mut parts = pub_raw.split_whitespace();
        let key_type = parts.next().ok_or("missing key type in pubkey")?;
        let key_blob = parts.next().ok_or("missing key blob in pubkey")?;
        let allowed_signers = format!(
            "{UPDATE_SIGNER_IDENTITY} namespaces=\"{UPDATE_SIGNER_NAMESPACE}\" {key_type} {key_blob}\n"
        );
        Ok(Self {
            _dir: dir,
            key_path,
            allowed_signers,
        })
    }

    fn sign(&self, payload: &[u8]) -> Result<Vec<u8>, TestErr> {
        let dir = tempfile::tempdir()?;
        let file_path = dir.path().join("artifact");
        fs::write(&file_path, payload)?;
        let out = Command::new("ssh-keygen")
            .args([
                "-Y",
                "sign",
                "-f",
                &self.key_path.to_string_lossy(),
                "-n",
                UPDATE_SIGNER_NAMESPACE,
            ])
            .arg(&file_path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()?;
        if !out.status.success() {
            return Err(format!(
                "ssh-keygen sign failed: {}",
                String::from_utf8_lossy(&out.stderr)
            )
            .into());
        }
        let sig = fs::read(dir.path().join("artifact.sig"))?;
        Ok(sig)
    }
}

struct MockReleaseMirror {
    base_url: String,
    files: MockFiles,
    manifest_hits: Arc<AtomicUsize>,
    shutdown_tx: watch::Sender<bool>,
}

impl MockReleaseMirror {
    async fn start() -> Result<Self, TestErr> {
        let files: MockFiles = Arc::new(RwLock::new(BTreeMap::new()));
        let manifest_hits = Arc::new(AtomicUsize::new(0));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

        let state = MockMirrorState {
            files: Arc::clone(&files),
            manifest_hits: Arc::clone(&manifest_hits),
        };
        let router = Router::new()
            .route("/{*path}", get(serve_mock_file))
            .with_state(state);

        tokio::spawn(async move {
            let _ = axum::serve(listener, router)
                .with_graceful_shutdown(async move {
                    let _ = shutdown_rx.changed().await;
                })
                .await;
        });

        Ok(Self {
            base_url: format!("http://{addr}"),
            files,
            manifest_hits,
            shutdown_tx,
        })
    }

    fn manifest_hits(&self) -> usize {
        self.manifest_hits.load(Ordering::SeqCst)
    }

    fn set_file(&self, path: &str, bytes: Vec<u8>) {
        self.files
            .write()
            .insert(path.trim_start_matches('/').to_string(), bytes);
    }

    fn publish_signed_release(
        &self,
        signer: &EphemeralSigner,
        latest: &str,
        versions: &[(&str, &str, Vec<u8>)],
    ) -> Result<(), TestErr> {
        let mut releases_json_entries = Vec::new();
        for (ver, archive_name, archive_bytes) in versions {
            let digest = sha256_hex(archive_bytes);
            let sums = format!("{digest}  {archive_name}\n");
            let sums_sig = signer.sign(sums.as_bytes())?;
            self.set_file(&format!("{ver}/{archive_name}"), archive_bytes.clone());
            self.set_file(&format!("{ver}/SHA256SUMS"), sums.into_bytes());
            self.set_file(&format!("{ver}/SHA256SUMS.sig"), sums_sig);
            releases_json_entries.push(json!({
                "version": ver,
                "published_ts": 1_798_012_348i64,
                "checksums_path": format!("{ver}/SHA256SUMS"),
                "signature_path": format!("{ver}/SHA256SUMS.sig"),
                "artifacts": [
                    {
                        "name": archive_name,
                        "path": format!("{ver}/{archive_name}"),
                        "sha256": digest,
                        "bytes": archive_bytes.len()
                    }
                ]
            }));
        }
        let manifest = json!({
            "schema": 1,
            "slug": "helmroom",
            "domain": "helmroom.dev",
            "download_host": "get.helmroom.dev",
            "latest": latest,
            "published_ts": 1_798_012_348i64,
            "releases": releases_json_entries
        });
        let manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
        let manifest_sig = signer.sign(&manifest_bytes)?;
        self.set_file("releases.json", manifest_bytes);
        self.set_file("releases.json.sig", manifest_sig);
        Ok(())
    }
}

impl Drop for MockReleaseMirror {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
    }
}

async fn serve_mock_file(
    State(state): State<MockMirrorState>,
    AxumPath(path): AxumPath<String>,
) -> impl IntoResponse {
    let key = path.trim_start_matches('/').to_string();
    if key == "releases.json" {
        state.manifest_hits.fetch_add(1, Ordering::SeqCst);
    }
    match state.files.read().get(&key) {
        Some(bytes) => (StatusCode::OK, bytes.clone()).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

#[cfg(unix)]
fn write_executable_script(path: &Path, version_output: &str) -> Result<(), TestErr> {
    use std::os::unix::fs::PermissionsExt;
    let body = format!("#!/bin/sh\nprintf '%s\\n' '{version_output}'\n");
    fs::write(path, body)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

#[cfg(unix)]
fn build_tar_gz_with_scripts_and_optional_desktop(
    helmroom_ver_line: &str,
    helmroomd_ver_line: &str,
    desktop_bytes: Option<&[u8]>,
) -> Result<Vec<u8>, TestErr> {
    use std::os::unix::fs::PermissionsExt;

    let stage = tempfile::tempdir()?;
    write_executable_script(&stage.path().join("helmroom"), helmroom_ver_line)?;
    write_executable_script(&stage.path().join("helmroomd"), helmroomd_ver_line)?;
    let mut entries = vec!["helmroom", "helmroomd"];
    if let Some(payload) = desktop_bytes {
        let desktop_path = stage.path().join("helmroom-desktop");
        fs::write(&desktop_path, payload)?;
        fs::set_permissions(&desktop_path, fs::Permissions::from_mode(0o755))?;
        entries.push("helmroom-desktop");
    }

    let archive_path = stage.path().join("release.tar.gz");
    let out = Command::new("tar")
        .args(["-czf"])
        .arg(&archive_path)
        .arg("-C")
        .arg(stage.path())
        .args(&entries)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()?;
    if !out.status.success() {
        return Err(format!("tar build failed: {}", String::from_utf8_lossy(&out.stderr)).into());
    }
    Ok(fs::read(&archive_path)?)
}

#[cfg(unix)]
fn build_tar_gz_with_scripts(
    helmroom_ver_line: &str,
    helmroomd_ver_line: &str,
) -> Result<Vec<u8>, TestErr> {
    build_tar_gz_with_scripts_and_optional_desktop(helmroom_ver_line, helmroomd_ver_line, None)
}

#[cfg(unix)]
fn build_tar_gz_with_symlink() -> Result<Vec<u8>, TestErr> {
    use std::os::unix::fs::symlink;
    let stage = tempfile::tempdir()?;
    write_executable_script(&stage.path().join("helmroom"), "helmroom 1.1.0")?;
    write_executable_script(&stage.path().join("helmroomd"), "helmroomd 1.1.0")?;
    symlink("/etc/passwd", stage.path().join("evil-link"))?;

    let archive_path = stage.path().join("symlink.tar.gz");
    let out = Command::new("tar")
        .args(["-czf"])
        .arg(&archive_path)
        .arg("-C")
        .arg(stage.path())
        .args(["helmroom", "helmroomd", "evil-link"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()?;
    if !out.status.success() {
        return Err(format!(
            "tar symlink build failed: {}",
            String::from_utf8_lossy(&out.stderr)
        )
        .into());
    }
    Ok(fs::read(&archive_path)?)
}

#[cfg(unix)]
fn build_tar_gz_with_traversal() -> Result<Vec<u8>, TestErr> {
    let stage = tempfile::tempdir()?;
    let inner = stage.path().join("inner");
    fs::create_dir_all(&inner)?;
    write_executable_script(&inner.join("helmroom"), "helmroom 1.1.0")?;
    write_executable_script(&inner.join("helmroomd"), "helmroomd 1.1.0")?;
    fs::write(stage.path().join("escape.txt"), b"pwned")?;

    let archive_path = stage.path().join("traversal.tar.gz");
    // why: -P allows tar to record the literal ../escape.txt traversal path so the test proves pre-extraction rejection
    let out = Command::new("tar")
        .args(["-czPf"])
        .arg(&archive_path)
        .arg("-C")
        .arg(&inner)
        .args(["helmroom", "helmroomd", "../escape.txt"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()?;
    if !out.status.success() {
        return Err(format!(
            "tar traversal build failed: {}",
            String::from_utf8_lossy(&out.stderr)
        )
        .into());
    }
    Ok(fs::read(&archive_path)?)
}

struct TestDaemon {
    url: String,
    state: Arc<AppState>,
    shutdown_tx: watch::Sender<bool>,
    _data_dir: tempfile::TempDir,
    install_dir: tempfile::TempDir,
}

impl TestDaemon {
    async fn spawn(
        mirror_url: &str,
        allowed_signers: &str,
        current_version: &str,
    ) -> Result<Self, TestErr> {
        let data_dir = tempfile::tempdir()?;
        let install_dir = tempfile::tempdir()?;
        #[cfg(unix)]
        {
            write_executable_script(
                &install_dir.path().join("helmroom"),
                &format!("helmroom {current_version}"),
            )?;
            write_executable_script(
                &install_dir.path().join("helmroomd"),
                &format!("helmroomd {current_version}"),
            )?;
        }

        let store = Arc::new(CaptainStore::open(data_dir.path().join("helmroom.db"))?);
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let url = format!("http://{addr}");
        let supervisor = Arc::new(Supervisor::new(
            Arc::clone(&store),
            RuntimeMode::SimulatedDemo,
            url.clone(),
        ));
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let updater_cfg = UpdaterConfig {
            base_url: mirror_url.to_string(),
            allowed_signers_override: Some(allowed_signers.to_string()),
            current_version: current_version.to_string(),
            target_triple: Some(current_target_triple()?.to_string()),
            install_dir_override: Some(install_dir.path().to_path_buf()),
        };

        let state = Arc::new(
            AppState::new(
                store,
                supervisor,
                AppConfig {
                    listen: addr,
                    data_dir: data_dir.path().to_path_buf(),
                    assets_dir: None,
                    secure_cookies: false,
                    no_terminal: false,
                    allow_unbootstrapped_loopback: true,
                },
                shutdown_rx,
            )?
            .with_shutdown_tx(shutdown_tx.clone())
            .with_updater_config(updater_cfg),
        );

        let router =
            build_router(Arc::clone(&state)).into_make_service_with_connect_info::<SocketAddr>();
        let mut shut_rx = shutdown_tx.subscribe();
        tokio::spawn(async move {
            let _ = axum::serve(listener, router)
                .with_graceful_shutdown(async move {
                    while !*shut_rx.borrow() {
                        if shut_rx.changed().await.is_err() {
                            break;
                        }
                    }
                })
                .await;
        });

        Ok(Self {
            url,
            state,
            shutdown_tx,
            _data_dir: data_dir,
            install_dir,
        })
    }

    #[cfg(unix)]
    fn installed_binary_version(&self, bin: &str) -> Result<String, TestErr> {
        let out = Command::new(self.install_dir.path().join(bin))
            .arg("--version")
            .output()?;
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }
}

impl Drop for TestDaemon {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
    }
}

#[tokio::test]
async fn signed_upgrade_installs_real_binaries_on_every_platform() -> Result<(), TestErr> {
    let signer = EphemeralSigner::generate()?;
    let mirror = MockReleaseMirror::start().await?;
    let target = current_target_triple()?;
    let archive_name = archive_name_for_target(target)?;
    let version = env!("CARGO_PKG_VERSION");
    let tag = format!("v{version}");
    let exe = std::env::consts::EXE_SUFFIX;
    let names = [format!("helmroom{exe}"), format!("helmroomd{exe}")];

    let stage = tempfile::tempdir()?;
    let staged = stage.path().join(&names[1]);
    fs::copy(env!("CARGO_BIN_EXE_helmroomd"), &staged)?;
    // Linux debug builds carry enough DWARF for two copies to exceed the
    // updater's 128 MiB archive limit. Strip only the fixture, as releases do.
    #[cfg(target_os = "linux")]
    {
        match Command::new("strip")
            .arg("--strip-debug")
            .arg(&staged)
            .output()
        {
            Ok(out) => assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            ),
            // Small builds can still run this test on hosts without binutils.
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
    }
    fs::copy(&staged, stage.path().join(&names[0]))?;
    let archive_path = stage.path().join(&archive_name);
    let out = Command::new(helmroom_core::platform::tar_program())
        .arg(if cfg!(windows) { "-acf" } else { "-czf" })
        .arg(&archive_path)
        .arg("-C")
        .arg(stage.path())
        .args(&names)
        .output()?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    mirror.publish_signed_release(
        &signer,
        &tag,
        &[(&tag, &archive_name, fs::read(&archive_path)?)],
    )?;

    let daemon = TestDaemon::spawn(&mirror.base_url, &signer.allowed_signers, "0.0.1").await?;
    for name in &names {
        fs::write(daemon.install_dir.path().join(name), b"previous version")?;
    }
    let resp = reqwest::Client::builder()
        .no_proxy()
        .build()?
        .post(format!("{}/v1/system/update/apply", daemon.url))
        .json(&json!({ "restart": false }))
        .send()
        .await?;
    let status = resp.status();
    let body = resp.text().await?;
    assert!(status.is_success(), "{status}: {body}");
    for name in &names {
        let out = Command::new(daemon.install_dir.path().join(name))
            .arg("--version")
            .output()?;
        assert!(String::from_utf8_lossy(&out.stdout).contains(version));
    }
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn valid_signed_upgrade_verifies_and_atomically_swaps_both_binaries() -> Result<(), TestErr> {
    let signer = EphemeralSigner::generate()?;
    let mirror = MockReleaseMirror::start().await?;
    let target = current_target_triple()?;
    let archive_name = archive_name_for_target(target)?;
    let archive_bytes = build_tar_gz_with_scripts("helmroom 1.1.0", "helmroomd 1.1.0")?;
    mirror.publish_signed_release(
        &signer,
        "v1.1.0",
        &[("v1.1.0", &archive_name, archive_bytes)],
    )?;

    let daemon = TestDaemon::spawn(&mirror.base_url, &signer.allowed_signers, "1.0.0").await?;
    let client = reqwest::Client::builder().no_proxy().build()?;

    let check: SystemUpdateCheckResponse = client
        .get(format!("{}/v1/system/update", daemon.url))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(check.current_version, "v1.0.0");
    assert_eq!(check.latest_version, "v1.1.0");
    assert!(check.update_available);
    assert!(check.can_self_update);
    assert_eq!(check.signed_by, UPDATE_SIGNER_IDENTITY);
    assert_eq!(check.target_triple, target);

    let applied: ApplySystemUpdateResponse = client
        .post(format!("{}/v1/system/update/apply", daemon.url))
        .json(&json!({ "restart": false }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(applied.previous_version, "v1.0.0");
    assert_eq!(applied.installed_version, "v1.1.0");
    assert!(!applied.restarting);
    assert!(!daemon.state.restart_requested());

    assert_eq!(
        daemon.installed_binary_version("helmroom")?,
        "helmroom 1.1.0"
    );
    assert_eq!(
        daemon.installed_binary_version("helmroomd")?,
        "helmroomd 1.1.0"
    );

    let leftovers: Vec<String> = fs::read_dir(daemon.install_dir.path())?
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|name| name.contains(".update."))
        .collect();
    assert!(
        leftovers.is_empty(),
        "expected no leftover staged files, found {leftovers:?}"
    );

    let op = Principal::operator(WorkspaceId::default_workspace(), "local");
    let audit = daemon.state.store.list_audit(&op, 20)?;
    assert!(
        audit.iter().any(|e| e.action == "system.updated"),
        "expected system.updated audit entry"
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn validly_signed_downgrade_is_strictly_refused_with_zero_binary_changes()
-> Result<(), TestErr> {
    let signer = EphemeralSigner::generate()?;
    let mirror = MockReleaseMirror::start().await?;
    let target = current_target_triple()?;
    let archive_name = archive_name_for_target(target)?;
    let archive_bytes = build_tar_gz_with_scripts("helmroom 0.9.0", "helmroomd 0.9.0")?;
    mirror.publish_signed_release(
        &signer,
        "v0.9.0",
        &[("v0.9.0", &archive_name, archive_bytes)],
    )?;

    let daemon = TestDaemon::spawn(&mirror.base_url, &signer.allowed_signers, "1.0.0").await?;
    let client = reqwest::Client::builder().no_proxy().build()?;

    let check: SystemUpdateCheckResponse = client
        .get(format!("{}/v1/system/update", daemon.url))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert!(!check.update_available);

    let resp = client
        .post(format!("{}/v1/system/update/apply", daemon.url))
        .json(&json!({ "version": "v0.9.0", "restart": false }))
        .send()
        .await?;
    assert_eq!(resp.status(), StatusCode::CONFLICT);
    let err_json: Value = resp.json().await?;
    let msg = err_json["error"]["message"].as_str().unwrap_or("");
    assert!(
        msg.to_ascii_lowercase().contains("downgrade"),
        "expected downgrade refusal message, got: {msg}"
    );

    assert_eq!(
        daemon.installed_binary_version("helmroom")?,
        "helmroom 1.0.0"
    );
    assert_eq!(
        daemon.installed_binary_version("helmroomd")?,
        "helmroomd 1.0.0"
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn tampered_signatures_and_checksums_and_malicious_archives_are_rejected()
-> Result<(), TestErr> {
    let signer = EphemeralSigner::generate()?;
    let target = current_target_triple()?;
    let archive_name = archive_name_for_target(target)?;
    let client = reqwest::Client::builder().no_proxy().build()?;

    // why: test tampered releases.json.sig rejection
    {
        let mirror = MockReleaseMirror::start().await?;
        let good_archive = build_tar_gz_with_scripts("helmroom 1.1.0", "helmroomd 1.1.0")?;
        mirror.publish_signed_release(
            &signer,
            "v1.1.0",
            &[("v1.1.0", &archive_name, good_archive)],
        )?;
        mirror.set_file("releases.json.sig", b"corrupted-signature-bytes".to_vec());

        let daemon = TestDaemon::spawn(&mirror.base_url, &signer.allowed_signers, "1.0.0").await?;
        let resp = client
            .get(format!("{}/v1/system/update", daemon.url))
            .send()
            .await?;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        let apply = client
            .post(format!("{}/v1/system/update/apply", daemon.url))
            .json(&json!({ "restart": false }))
            .send()
            .await?;
        assert_eq!(apply.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            daemon.installed_binary_version("helmroom")?,
            "helmroom 1.0.0"
        );
    }

    // why: test tampered SHA256SUMS.sig rejection
    {
        let mirror = MockReleaseMirror::start().await?;
        let good_archive = build_tar_gz_with_scripts("helmroom 1.1.0", "helmroomd 1.1.0")?;
        mirror.publish_signed_release(
            &signer,
            "v1.1.0",
            &[("v1.1.0", &archive_name, good_archive)],
        )?;
        mirror.set_file(
            "v1.1.0/SHA256SUMS.sig",
            b"corrupted-sha256sums-signature".to_vec(),
        );

        let daemon = TestDaemon::spawn(&mirror.base_url, &signer.allowed_signers, "1.0.0").await?;
        let apply = client
            .post(format!("{}/v1/system/update/apply", daemon.url))
            .json(&json!({ "restart": false }))
            .send()
            .await?;
        assert_eq!(apply.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            daemon.installed_binary_version("helmroom")?,
            "helmroom 1.0.0"
        );
        assert_eq!(
            daemon.installed_binary_version("helmroomd")?,
            "helmroomd 1.0.0"
        );
    }

    // why: test tampered archive bytes (SHA-256 mismatch) rejection
    {
        let mirror = MockReleaseMirror::start().await?;
        let good_archive = build_tar_gz_with_scripts("helmroom 1.1.0", "helmroomd 1.1.0")?;
        mirror.publish_signed_release(
            &signer,
            "v1.1.0",
            &[("v1.1.0", &archive_name, good_archive.clone())],
        )?;
        let mut tampered = good_archive;
        tampered.extend_from_slice(b"tampered-tail");
        mirror.set_file(&format!("v1.1.0/{archive_name}"), tampered);

        let daemon = TestDaemon::spawn(&mirror.base_url, &signer.allowed_signers, "1.0.0").await?;
        let apply = client
            .post(format!("{}/v1/system/update/apply", daemon.url))
            .json(&json!({ "restart": false }))
            .send()
            .await?;
        assert_eq!(apply.status(), StatusCode::BAD_REQUEST);
        let err_json: Value = apply.json().await?;
        assert!(
            err_json["error"]["message"]
                .as_str()
                .unwrap_or("")
                .contains("SHA-256 mismatch")
        );
        assert_eq!(
            daemon.installed_binary_version("helmroom")?,
            "helmroom 1.0.0"
        );
    }

    // why: test path traversal archive (../escape.txt) rejection before extraction
    {
        let mirror = MockReleaseMirror::start().await?;
        let traversal_archive = build_tar_gz_with_traversal()?;
        mirror.publish_signed_release(
            &signer,
            "v1.1.0",
            &[("v1.1.0", &archive_name, traversal_archive)],
        )?;

        let daemon = TestDaemon::spawn(&mirror.base_url, &signer.allowed_signers, "1.0.0").await?;
        let apply = client
            .post(format!("{}/v1/system/update/apply", daemon.url))
            .json(&json!({ "restart": false }))
            .send()
            .await?;
        assert_eq!(apply.status(), StatusCode::BAD_REQUEST);
        let err_json: Value = apply.json().await?;
        assert_eq!(err_json["error"]["code"], "E_WORKTREE_ESCAPE");
        assert_eq!(
            daemon.installed_binary_version("helmroom")?,
            "helmroom 1.0.0"
        );
    }

    // why: test symlink archive rejection before extraction
    {
        let mirror = MockReleaseMirror::start().await?;
        let symlink_archive = build_tar_gz_with_symlink()?;
        mirror.publish_signed_release(
            &signer,
            "v1.1.0",
            &[("v1.1.0", &archive_name, symlink_archive)],
        )?;

        let daemon = TestDaemon::spawn(&mirror.base_url, &signer.allowed_signers, "1.0.0").await?;
        let apply = client
            .post(format!("{}/v1/system/update/apply", daemon.url))
            .json(&json!({ "restart": false }))
            .send()
            .await?;
        assert_eq!(apply.status(), StatusCode::BAD_REQUEST);
        let err_json: Value = apply.json().await?;
        assert_eq!(err_json["error"]["code"], "E_WORKTREE_ESCAPE");
        assert_eq!(
            daemon.installed_binary_version("helmroom")?,
            "helmroom 1.0.0"
        );
    }

    // why: test staged binary --version mismatch rejection before swapping
    {
        let mirror = MockReleaseMirror::start().await?;
        let wrong_ver_archive = build_tar_gz_with_scripts("helmroom 1.0.99", "helmroomd 1.0.99")?;
        mirror.publish_signed_release(
            &signer,
            "v1.1.0",
            &[("v1.1.0", &archive_name, wrong_ver_archive)],
        )?;

        let daemon = TestDaemon::spawn(&mirror.base_url, &signer.allowed_signers, "1.0.0").await?;
        let apply = client
            .post(format!("{}/v1/system/update/apply", daemon.url))
            .json(&json!({ "restart": false }))
            .send()
            .await?;
        assert_eq!(apply.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            daemon.installed_binary_version("helmroom")?,
            "helmroom 1.0.0"
        );
        assert_eq!(
            daemon.installed_binary_version("helmroomd")?,
            "helmroomd 1.0.0"
        );
    }

    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn system_update_and_restart_enforce_strict_human_admin_rbac() -> Result<(), TestErr> {
    let signer = EphemeralSigner::generate()?;
    let mirror = MockReleaseMirror::start().await?;
    let target = current_target_triple()?;
    let archive_name = archive_name_for_target(target)?;
    let archive_bytes = build_tar_gz_with_scripts("helmroom 1.1.0", "helmroomd 1.1.0")?;
    mirror.publish_signed_release(
        &signer,
        "v1.1.0",
        &[("v1.1.0", &archive_name, archive_bytes)],
    )?;

    let daemon = TestDaemon::spawn(&mirror.base_url, &signer.allowed_signers, "1.0.0").await?;
    let client = reqwest::Client::builder().no_proxy().build()?;
    let ws = WorkspaceId::default_workspace();

    let boot = client
        .post(format!("{}/v1/auth/bootstrap", daemon.url))
        .json(&json!({ "handle": "admin", "password": "correct-horse-battery-staple" }))
        .send()
        .await?;
    assert_eq!(boot.status(), StatusCode::OK);

    let (op_id, _) = daemon
        .state
        .store
        .lookup_operator_hash(&ws, "admin")?
        .ok_or("operator missing")?;
    let op_cookie = daemon.state.store.complete_operator_login(
        &ws,
        "127.0.0.1",
        "admin",
        Some(&op_id),
        true,
    )?;
    let cookie_hdr = format!("helmroom_session={op_cookie}");

    let op_principal = Principal::operator(ws.clone(), "admin");
    let mid = MissionId::parse("m-11111111")?;
    let wid = WorkerId::parse("w-22222222")?;
    let (_, worker_tok) = daemon.state.store.mint_token(
        &op_principal,
        "crewmate",
        ActorType::Worker,
        "worker:w-22222222",
        Some(&mid),
        Some(&wid),
        Scope::worker_scopes(),
        None,
    )?;
    let (_, captain_tok) = daemon.state.store.mint_token(
        &op_principal,
        "captain",
        ActorType::Captain,
        "captain:m-11111111",
        Some(&mid),
        None,
        Scope::captain_scopes(),
        None,
    )?;
    let mut agent_scopes = BTreeSet::from([Scope::AdminTokens, Scope::MissionRead]);
    agent_scopes.extend(Scope::external_agent_scopes());
    let (_, agent_tok) = daemon.state.store.mint_token(
        &op_principal,
        "external-agent",
        ActorType::ExternalAgent,
        "agent:bot",
        None,
        None,
        agent_scopes,
        None,
    )?;

    for (method, path) in [
        ("GET", "/v1/system/update"),
        ("POST", "/v1/system/update/apply"),
        ("POST", "/v1/system/restart"),
    ] {
        let req_builder = |tok: Option<&str>| {
            let url = format!("{}{path}", daemon.url);
            let mut rb = match method {
                "GET" => client.get(url),
                _ => client.post(url).json(&json!({ "restart": false })),
            };
            if let Some(t) = tok {
                rb = rb.bearer_auth(t);
            }
            rb
        };

        assert_eq!(
            req_builder(None).send().await?.status(),
            StatusCode::UNAUTHORIZED,
            "unauthenticated caller must get 401 on {method} {path}"
        );
        for (role_label, tok) in [
            ("worker", &worker_tok),
            ("captain", &captain_tok),
            ("external_agent", &agent_tok),
        ] {
            let status = req_builder(Some(tok)).send().await?.status();
            assert_eq!(
                status,
                StatusCode::FORBIDDEN,
                "{role_label} token must receive 403 Forbidden on {method} {path}"
            );
        }
    }

    let check_resp: SystemUpdateCheckResponse = client
        .get(format!("{}/v1/system/update", daemon.url))
        .header("Cookie", &cookie_hdr)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert!(check_resp.update_available);

    let mut shut_watch = daemon.shutdown_tx.subscribe();
    let restart_resp: RestartDaemonResponse = client
        .post(format!("{}/v1/system/restart", daemon.url))
        .header("Cookie", &cookie_hdr)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert!(restart_resp.restarting);
    assert_eq!(restart_resp.version, "v1.0.0");
    assert!(daemon.state.restart_requested());

    tokio::time::timeout(Duration::from_secs(2), async {
        while !*shut_watch.borrow() {
            let _ = shut_watch.changed().await;
        }
    })
    .await?;

    let audit = daemon.state.store.list_audit(&op_principal, 20)?;
    assert!(
        audit.iter().any(|e| e.action == "system.restarted"),
        "expected system.restarted audit entry"
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn apply_update_with_restart_triggers_shutdown_and_rejects_up_to_date() -> Result<(), TestErr>
{
    let signer = EphemeralSigner::generate()?;
    let target = current_target_triple()?;
    let archive_name = archive_name_for_target(target)?;
    let client = reqwest::Client::builder().no_proxy().build()?;

    // why: verify up-to-date apply rejects cleanly without touching binaries
    {
        let mirror = MockReleaseMirror::start().await?;
        let same_archive = build_tar_gz_with_scripts("helmroom 1.0.0", "helmroomd 1.0.0")?;
        mirror.publish_signed_release(
            &signer,
            "v1.0.0",
            &[("v1.0.0", &archive_name, same_archive)],
        )?;
        let daemon = TestDaemon::spawn(&mirror.base_url, &signer.allowed_signers, "1.0.0").await?;
        let resp = client
            .post(format!("{}/v1/system/update/apply", daemon.url))
            .send()
            .await?;
        assert_eq!(resp.status(), StatusCode::CONFLICT);
        assert!(!daemon.state.restart_requested());
    }

    // why: verify default empty-body apply swaps binaries and triggers graceful restart signal
    {
        let mirror = MockReleaseMirror::start().await?;
        let newer_archive = build_tar_gz_with_scripts("helmroom 1.2.0", "helmroomd 1.2.0")?;
        mirror.publish_signed_release(
            &signer,
            "v1.2.0",
            &[("v1.2.0", &archive_name, newer_archive)],
        )?;
        let daemon = TestDaemon::spawn(&mirror.base_url, &signer.allowed_signers, "1.0.0").await?;
        let mut shut_watch = daemon.shutdown_tx.subscribe();

        let applied: ApplySystemUpdateResponse = client
            .post(format!("{}/v1/system/update/apply", daemon.url))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        assert_eq!(applied.previous_version, "v1.0.0");
        assert_eq!(applied.installed_version, "v1.2.0");
        assert!(applied.restarting);
        assert!(daemon.state.restart_requested());
        assert_eq!(
            daemon.installed_binary_version("helmroom")?,
            "helmroom 1.2.0"
        );
        assert_eq!(
            daemon.installed_binary_version("helmroomd")?,
            "helmroomd 1.2.0"
        );

        tokio::time::timeout(Duration::from_secs(2), async {
            while !*shut_watch.borrow() {
                let _ = shut_watch.changed().await;
            }
        })
        .await?;
    }

    assert_eq!(
        helmroom_server::updater::clean_current_exe_path(Path::new(
            "/home/user/.local/bin/helmroomd (deleted)"
        )),
        Path::new("/home/user/.local/bin/helmroomd")
    );
    assert_eq!(
        helmroom_server::updater::clean_current_exe_path(Path::new(
            "/home/user/.local/bin/helmroomd"
        )),
        Path::new("/home/user/.local/bin/helmroomd")
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn system_update_check_caches_for_ttl_and_bypasses_on_refresh_query() -> Result<(), TestErr> {
    let signer = EphemeralSigner::generate()?;
    let mirror = MockReleaseMirror::start().await?;
    let target = current_target_triple()?;
    let archive_name = archive_name_for_target(target)?;
    let archive_bytes = build_tar_gz_with_scripts("helmroom 1.0.0", "helmroomd 1.0.0")?;
    mirror.publish_signed_release(
        &signer,
        "v1.0.0",
        &[("v1.0.0", &archive_name, archive_bytes)],
    )?;

    let daemon = TestDaemon::spawn(&mirror.base_url, &signer.allowed_signers, "1.0.0").await?;
    let client = reqwest::Client::builder().no_proxy().build()?;

    let first: SystemUpdateCheckResponse = client
        .get(format!("{}/v1/system/update", daemon.url))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert!(!first.update_available);
    assert_eq!(mirror.manifest_hits(), 1);

    let second: SystemUpdateCheckResponse = client
        .get(format!("{}/v1/system/update", daemon.url))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(second, first);
    assert_eq!(
        mirror.manifest_hits(),
        1,
        "second check within 60s TTL must be served from cache"
    );

    let refreshed_one: SystemUpdateCheckResponse = client
        .get(format!("{}/v1/system/update?refresh=1", daemon.url))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(refreshed_one.latest_version, "v1.0.0");
    assert_eq!(
        mirror.manifest_hits(),
        2,
        "?refresh=1 must bypass daemon cache"
    );

    let refreshed_true: SystemUpdateCheckResponse = client
        .get(format!("{}/v1/system/update?refresh=true", daemon.url))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(refreshed_true.latest_version, "v1.0.0");
    assert_eq!(
        mirror.manifest_hits(),
        3,
        "?refresh=true must bypass daemon cache"
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn optional_helmroom_desktop_binary_swaps_when_present_and_skips_when_absent()
-> Result<(), TestErr> {
    use std::os::unix::fs::PermissionsExt;

    let signer = EphemeralSigner::generate()?;
    let target = current_target_triple()?;
    let archive_name = archive_name_for_target(target)?;
    let client = reqwest::Client::builder().no_proxy().build()?;

    // why: verify optional helmroom-desktop in archive is atomically swapped without invoking --version on the GUI binary
    {
        let mirror = MockReleaseMirror::start().await?;
        let new_desktop_payload = b"#!/bin/sh\nexit 99\n# helmroom-desktop v1.1.0\n";
        let archive_bytes = build_tar_gz_with_scripts_and_optional_desktop(
            "helmroom 1.1.0",
            "helmroomd 1.1.0",
            Some(new_desktop_payload),
        )?;
        mirror.publish_signed_release(
            &signer,
            "v1.1.0",
            &[("v1.1.0", &archive_name, archive_bytes)],
        )?;

        let daemon = TestDaemon::spawn(&mirror.base_url, &signer.allowed_signers, "1.0.0").await?;
        let desktop_dest = daemon.install_dir.path().join("helmroom-desktop");
        fs::write(&desktop_dest, b"old-desktop-v1.0.0")?;

        let applied: ApplySystemUpdateResponse = client
            .post(format!("{}/v1/system/update/apply", daemon.url))
            .json(&json!({ "restart": false }))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        assert_eq!(applied.installed_version, "v1.1.0");
        assert_eq!(
            daemon.installed_binary_version("helmroom")?,
            "helmroom 1.1.0"
        );
        assert_eq!(
            daemon.installed_binary_version("helmroomd")?,
            "helmroomd 1.1.0"
        );
        assert_eq!(fs::read(&desktop_dest)?, new_desktop_payload);
        let mode = fs::metadata(&desktop_dest)?.permissions().mode() & 0o777;
        assert_eq!(mode, 0o755);
    }

    // why: verify archives without helmroom-desktop leave an existing helmroom-desktop untouched
    {
        let mirror = MockReleaseMirror::start().await?;
        let archive_bytes = build_tar_gz_with_scripts("helmroom 1.2.0", "helmroomd 1.2.0")?;
        mirror.publish_signed_release(
            &signer,
            "v1.2.0",
            &[("v1.2.0", &archive_name, archive_bytes)],
        )?;

        let daemon = TestDaemon::spawn(&mirror.base_url, &signer.allowed_signers, "1.0.0").await?;
        let desktop_dest = daemon.install_dir.path().join("helmroom-desktop");
        fs::write(&desktop_dest, b"existing-desktop-untouched")?;

        let applied: ApplySystemUpdateResponse = client
            .post(format!("{}/v1/system/update/apply", daemon.url))
            .json(&json!({ "restart": false }))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        assert_eq!(applied.installed_version, "v1.2.0");
        assert_eq!(
            daemon.installed_binary_version("helmroom")?,
            "helmroom 1.2.0"
        );
        assert_eq!(
            daemon.installed_binary_version("helmroomd")?,
            "helmroomd 1.2.0"
        );
        assert_eq!(fs::read(&desktop_dest)?, b"existing-desktop-untouched");
    }

    // why: verify stale Windows .old binary cleanup includes helmroom-desktop.exe.old
    {
        let dir = tempfile::tempdir()?;
        for stale in [
            "helmroom.exe.old",
            "helmroomd.exe.old",
            "helmroom-desktop.exe.old",
        ] {
            fs::write(dir.path().join(stale), b"stale")?;
        }
        helmroom_core::platform::remove_stale_old_binaries(dir.path());
        for stale in [
            "helmroom.exe.old",
            "helmroomd.exe.old",
            "helmroom-desktop.exe.old",
        ] {
            assert!(
                !dir.path().join(stale).exists(),
                "expected {stale} to be cleaned up"
            );
        }
    }

    Ok(())
}
