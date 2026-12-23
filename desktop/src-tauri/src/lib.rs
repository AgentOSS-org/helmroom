#![forbid(unsafe_code)]

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use tauri::Manager;

const DEFAULT_LOCAL_ADDR: &str = "127.0.0.1:7710";
const DEFAULT_LOCAL_URL: &str = "http://127.0.0.1:7710/";
const DAEMON_START_TIMEOUT_SECS: u64 = 12;
const HEALTHZ_READ_LIMIT: u64 = 8192;

fn local_daemon_url() -> &'static str {
    DEFAULT_LOCAL_URL
}

fn local_daemon_addr() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], 7710))
}

fn helmroomd_bin_name() -> &'static str {
    if cfg!(windows) {
        "helmroomd.exe"
    } else {
        "helmroomd"
    }
}

fn clean_current_exe_path(exe: &Path) -> PathBuf {
    // why: on Linux, replacing an active binary causes /proc/self/exe to report a trailing " (deleted)" suffix
    let raw = exe.to_string_lossy();
    if let Some(stripped) = raw.strip_suffix(" (deleted)") {
        return PathBuf::from(stripped);
    }
    exe.to_path_buf()
}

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

fn cleanup_stale_windows_old_desktop_binary() {
    if let Ok(exe) = std::env::current_exe() {
        let cleaned = clean_current_exe_path(&exe);
        if let Some(dir) = cleaned.parent() {
            let old = dir.join("helmroom-desktop.exe.old");
            if old.exists() {
                let _ = std::fs::remove_file(old);
            }
        }
    }
}

fn decode_chunked_body(raw: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut rest = raw;
    loop {
        let crlf = rest.windows(2).position(|w| w == b"\r\n")?;
        let size_line = std::str::from_utf8(&rest[..crlf]).ok()?;
        let size_hex = size_line.split(';').next()?.trim();
        let chunk_len = usize::from_str_radix(size_hex, 16).ok()?;
        rest = rest.get(crlf + 2..)?;
        if chunk_len == 0 {
            return Some(out);
        }
        let chunk = rest.get(..chunk_len)?;
        out.extend_from_slice(chunk);
        rest = rest.get(chunk_len..)?;
        if !rest.starts_with(b"\r\n") {
            return None;
        }
        rest = rest.get(2..)?;
    }
}

fn parse_healthz_http_response(raw: &[u8]) -> bool {
    let (header_bytes, body_bytes) =
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            (&raw[..pos], &raw[pos + 4..])
        } else if let Some(pos) = raw.windows(2).position(|w| w == b"\n\n") {
            (&raw[..pos], &raw[pos + 2..])
        } else {
            return false;
        };

    let Ok(header_text) = std::str::from_utf8(header_bytes) else {
        return false;
    };
    let Some(status_line) = header_text.lines().next() else {
        return false;
    };
    let mut status_parts = status_line.split_whitespace();
    let Some(proto) = status_parts.next() else {
        return false;
    };
    let Some(code) = status_parts.next() else {
        return false;
    };
    if !proto.starts_with("HTTP/1.") || code != "200" {
        return false;
    }

    let is_chunked = header_text.lines().skip(1).any(|line| {
        if let Some((name, value)) = line.split_once(':') {
            name.trim().eq_ignore_ascii_case("transfer-encoding")
                && value.to_ascii_lowercase().contains("chunked")
        } else {
            false
        }
    });

    let decoded;
    let payload = if is_chunked {
        let Some(bytes) = decode_chunked_body(body_bytes) else {
            return false;
        };
        decoded = bytes;
        decoded.as_slice()
    } else {
        body_bytes
    };

    serde_json::from_slice::<serde_json::Value>(payload)
        .ok()
        .and_then(|v| v.get("ok").and_then(serde_json::Value::as_bool))
        == Some(true)
}

fn daemon_healthz_ok_at(addr: SocketAddr) -> bool {
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(400)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));

    let request = format!(
        "GET /healthz HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nAccept: application/json\r\n\r\n"
    );
    if stream.write_all(request.as_bytes()).is_err() {
        return false;
    }
    let mut buf = Vec::new();
    let mut limited = stream.take(HEALTHZ_READ_LIMIT);
    if limited.read_to_end(&mut buf).is_err() {
        return false;
    }
    parse_healthz_http_response(&buf)
}

fn local_daemon_healthz_ok() -> bool {
    daemon_healthz_ok_at(local_daemon_addr())
}

fn default_data_dir(app: &tauri::AppHandle) -> PathBuf {
    if let Some(override_dir) = std::env::var_os("HELMROOM_DATA_DIR")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("CAPTAIN_DATA_DIR").filter(|v| !v.is_empty()))
    {
        return PathBuf::from(override_dir);
    }
    app.path()
        .app_data_dir()
        .unwrap_or_else(|_| PathBuf::from("./helmroom-data"))
}

fn resolve_helmroomd_binary_from(
    env_helmroomd: Option<&str>,
    env_captaind: Option<&str>,
    current_exe: Option<&Path>,
    home_dir: Option<&Path>,
) -> PathBuf {
    for raw in [env_helmroomd, env_captaind].into_iter().flatten() {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let candidate = PathBuf::from(trimmed);
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    let bin_name = helmroomd_bin_name();
    let cleaned_exe = current_exe.map(clean_current_exe_path);
    if let Some(exe) = cleaned_exe.as_deref()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(bin_name);
        if sibling.is_file() {
            return sibling;
        }
    }
    if let Some(home) = home_dir {
        let local_bin = home.join(".local").join("bin").join(bin_name);
        if local_bin.is_file() {
            return local_bin;
        }
    }
    if let Some(exe) = cleaned_exe.as_deref() {
        let mut ancestor = exe.parent();
        for _ in 0..6 {
            let Some(dir) = ancestor else {
                break;
            };
            for rel in [
                format!("target/release/{bin_name}"),
                format!("target/debug/{bin_name}"),
            ] {
                let candidate = dir.join(rel);
                if candidate.is_file() {
                    return candidate;
                }
            }
            ancestor = dir.parent();
        }
    }
    PathBuf::from(bin_name)
}

fn resolve_helmroomd_binary() -> PathBuf {
    let env_helmroomd = std::env::var("HELMROOMD_BIN").ok();
    let env_captaind = std::env::var("CAPTAIND_BIN").ok();
    let current_exe = std::env::current_exe().ok();
    let home_dir = user_home_dir();
    resolve_helmroomd_binary_from(
        env_helmroomd.as_deref(),
        env_captaind.as_deref(),
        current_exe.as_deref(),
        home_dir.as_deref(),
    )
}

fn spawn_detached_daemon(data_dir: &Path) -> std::io::Result<()> {
    let daemon_bin = resolve_helmroomd_binary();
    let mut cmd = Command::new(&daemon_bin);
    cmd.args([
        "serve",
        "--listen",
        DEFAULT_LOCAL_ADDR,
        "--data-dir",
        &data_dir.to_string_lossy(),
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::null());
    if let Ok(log_file) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(data_dir.join("helmroomd.log"))
    {
        cmd.stderr(Stdio::from(log_file));
    } else {
        cmd.stderr(Stdio::null());
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // why: run helmroomd in its own process group with no stdio pipes so closing or killing helmroom-desktop never stops active agents
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS);
    }
    let mut child = cmd.spawn()?;
    // why: reap an immediately exiting duplicate helmroomd so no defunct zombie lingers while keeping a running daemon detached in its own process group
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[tauri::command]
fn daemon_health_probe() -> bool {
    local_daemon_healthz_ok()
}

fn validate_external_url(url: &str) -> Result<&str, String> {
    let trimmed = url.trim();
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://"))
        || trimmed.chars().any(char::is_control)
    {
        return Err("Only http:// and https:// URLs may be opened externally.".to_string());
    }
    Ok(trimmed)
}

#[tauri::command]
fn open_external_url(url: String) -> Result<(), String> {
    let trimmed = validate_external_url(&url)?;

    #[cfg(target_os = "linux")]
    {
        let opened = Command::new("xdg-open")
            .arg(trimmed)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .or_else(|_| {
                Command::new("gio")
                    .args(["open", trimmed])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
            });
        opened
            .map(|_| ())
            .map_err(|e| format!("Failed opening URL: {e}"))
    }

    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(trimmed)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Failed opening URL: {e}"))
    }

    #[cfg(target_os = "windows")]
    {
        Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", trimmed])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Failed opening URL: {e}"))
    }
}

pub fn run() {
    cleanup_stale_windows_old_desktop_binary();

    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_notification::init())
        .invoke_handler(tauri::generate_handler![
            daemon_health_probe,
            open_external_url
        ])
        .setup(|app| {
            let mut healthy = local_daemon_healthz_ok();
            if !healthy {
                let data_dir = default_data_dir(app.handle());
                let _ = std::fs::create_dir_all(&data_dir);
                if spawn_detached_daemon(&data_dir).is_ok() {
                    // why: wait up to 12s for WAL recovery and HTTP /healthz readiness under heavy host load
                    let deadline = Instant::now() + Duration::from_secs(DAEMON_START_TIMEOUT_SECS);
                    while Instant::now() < deadline {
                        if local_daemon_healthz_ok() {
                            healthy = true;
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(75));
                    }
                }
            }
            if healthy
                && let Some(window) = app.get_webview_window("main")
                && let Ok(url) = tauri::Url::parse(local_daemon_url())
            {
                // why: serve the live UI from local helmroomd so one-click Update & Restart reloads directly into the new console without reinstalling helmroom-desktop
                let _ = window.navigate(url);
            }
            Ok(())
        });

    if let Err(err) = builder.run(tauri::generate_context!()) {
        eprintln!("helmroom-desktop exited with error: {err}");
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::{
        daemon_healthz_ok_at, helmroomd_bin_name, local_daemon_url, parse_healthz_http_response,
        resolve_helmroomd_binary_from, validate_external_url,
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
    fn local_daemon_url_points_to_loopback_root() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(local_daemon_url(), "http://127.0.0.1:7710/");
        let parsed = tauri::Url::parse(local_daemon_url())?;
        assert_eq!(parsed.scheme(), "http");
        assert_eq!(parsed.host_str(), Some("127.0.0.1"));
        assert_eq!(parsed.port(), Some(7710));
        assert_eq!(parsed.path(), "/");
        Ok(())
    }

    #[test]
    fn healthz_parser_validates_status_and_ok_payload() {
        let ok_plain = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"ok\":true,\"version\":\"1.0.1\"}";
        assert!(parse_healthz_http_response(ok_plain));

        let ok_chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n1d\r\n{\"ok\":true,\"version\":\"1.0.1\"}\r\n0\r\n\r\n";
        assert!(parse_healthz_http_response(ok_chunked));

        let not_ok = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"ok\":false}";
        assert!(!parse_healthz_http_response(not_ok));

        let err_status = b"HTTP/1.1 503 Service Unavailable\r\n\r\n{\"ok\":true}";
        assert!(!parse_healthz_http_response(err_status));

        let bad_body = b"HTTP/1.1 200 OK\r\n\r\nnot-json";
        assert!(!parse_healthz_http_response(bad_body));

        assert!(!parse_healthz_http_response(b"HTTP/1.1 200 OK"));
    }

    #[test]
    fn daemon_healthz_probe_succeeds_against_loopback_server()
    -> Result<(), Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let handle = std::thread::spawn(move || {
            if let Ok((mut conn, _)) = listener.accept() {
                let mut req_buf = [0u8; 512];
                let _ = conn.read(&mut req_buf);
                let body = r#"{"ok":true,"version":"1.0.1"}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = conn.write_all(resp.as_bytes());
            }
        });

        assert!(daemon_healthz_ok_at(addr));
        let _ = handle.join();
        Ok(())
    }

    #[test]
    fn resolve_helmroomd_binary_checks_all_tiers_and_path_fallback()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = TempTestDir::new("desktop-resolve-helmroomd")?;
        let env_dir = root.path().join("env");
        let sib_dir = root.path().join("sib");
        let home_dir = root.path().join("home");
        let local_bin_dir = home_dir.join(".local").join("bin");
        let ws_root = root.path().join("repo");
        let ws_release = ws_root.join("target").join("release");
        let ws_exe_dir = ws_root.join("desktop").join("src-tauri").join("bin");

        for dir in [&env_dir, &sib_dir, &local_bin_dir, &ws_release, &ws_exe_dir] {
            fs::create_dir_all(dir)?;
        }

        let bin = helmroomd_bin_name();
        let env_bin = env_dir.join(bin);
        let sib_bin = sib_dir.join(bin);
        let home_bin = local_bin_dir.join(bin);
        let ws_bin = ws_release.join(bin);
        for f in [&env_bin, &sib_bin, &home_bin, &ws_bin] {
            fs::write(f, b"stub")?;
        }

        let sib_exe = sib_dir.join("helmroom-desktop (deleted)");
        let ws_exe = ws_exe_dir.join("helmroom-desktop");

        assert_eq!(
            resolve_helmroomd_binary_from(
                Some(&env_bin.to_string_lossy()),
                None,
                Some(&sib_exe),
                Some(&home_dir),
            ),
            env_bin
        );
        assert_eq!(
            resolve_helmroomd_binary_from(None, None, Some(&sib_exe), Some(&home_dir)),
            sib_bin
        );
        assert_eq!(
            resolve_helmroomd_binary_from(None, None, Some(&ws_exe), Some(&home_dir)),
            home_bin
        );
        assert_eq!(
            resolve_helmroomd_binary_from(None, None, Some(&ws_exe), None),
            ws_bin
        );
        assert_eq!(
            resolve_helmroomd_binary_from(None, None, None, None),
            PathBuf::from(bin)
        );
        Ok(())
    }

    #[test]
    fn production_tauri_conf_omits_dev_url_and_uses_frontend_dist()
    -> Result<(), Box<dyn std::error::Error>> {
        let prod: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json"))?;
        assert!(
            prod["build"].get("devUrl").is_none(),
            "production tauri.conf.json must not set build.devUrl"
        );
        assert_eq!(prod["build"]["frontendDist"], "../../web/dist");

        let dev: serde_json::Value = serde_json::from_str(include_str!("../tauri.dev.conf.json"))?;
        assert_eq!(dev["build"]["devUrl"], "http://127.0.0.1:5173");
        Ok(())
    }

    #[test]
    fn external_url_validator_allows_http_and_https_only() -> Result<(), Box<dyn std::error::Error>>
    {
        assert_eq!(
            validate_external_url(" https://opencode.ai/console ")?,
            "https://opencode.ai/console"
        );
        assert_eq!(
            validate_external_url("http://127.0.0.1:7710/")?,
            "http://127.0.0.1:7710/"
        );
        assert!(validate_external_url("").is_err());
        assert!(validate_external_url("javascript:alert(1)").is_err());
        assert!(validate_external_url("file:///etc/passwd").is_err());
        assert!(validate_external_url("https://opencode.ai/console\n--bad").is_err());
        Ok(())
    }
}
