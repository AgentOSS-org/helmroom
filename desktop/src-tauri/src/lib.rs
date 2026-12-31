#![forbid(unsafe_code)]

#[cfg(any(target_os = "linux", test))]
mod compositor;

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::{BufWriter, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use tauri::Manager;
use tauri::webview::{DownloadEvent, WebviewWindowBuilder};

const DEFAULT_LOCAL_ADDR: &str = "127.0.0.1:7710";
const DEFAULT_LOCAL_URL: &str = "http://127.0.0.1:7710/";
const DAEMON_START_TIMEOUT_SECS: u64 = 12;
const DAEMON_BG_HANDOFF_TIMEOUT_SECS: u64 = 120;
const HEALTHZ_CONNECT_TIMEOUT_MS: u64 = 500;
const HEALTHZ_IO_TIMEOUT_MS: u64 = 2_000;
const HEALTHZ_READ_LIMIT: u64 = 8192;
// why: streaming downloads have no total file size limit; this bounds only a single IPC chunk
const MAX_DOWNLOAD_CHUNK_BYTES: usize = 8 * 1024 * 1024;
const MAX_CONCURRENT_DOWNLOADS: usize = 16;
const MAX_LEGACY_SINGLE_SHOT_DOWNLOAD_BYTES: usize = 256 * 1024 * 1024;
const DOWNLOAD_WRITER_BUF_BYTES: usize = 256 * 1024;
// why: Linux and macOS limit a name to 255 bytes, which must also fit the " (n)" suffix for duplicates
const MAX_DOWNLOAD_NAME_BYTES: usize = 180;
const MAX_CLIPBOARD_IMAGE_BYTES: usize = 25 * 1024 * 1024;
#[cfg(target_os = "linux")]
const MAX_CLIPBOARD_LISTING_BYTES: usize = 64 * 1024;
// why: osascript and PowerShell can take seconds to start the first time
const CLIPBOARD_CHILD_TIMEOUT: Duration =
    Duration::from_secs(if cfg!(target_os = "linux") { 2 } else { 10 });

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

fn is_windows_old_desktop_backup_name(name: &str) -> bool {
    name == "helmroom-desktop.exe.old"
        || (name.starts_with("helmroom-desktop.exe.") && name.ends_with(".old"))
}

fn clean_current_exe_path(exe: &Path) -> PathBuf {
    // why: on Linux, replacing an active binary causes /proc/self/exe to report a trailing " (deleted)" suffix
    let raw = exe.to_string_lossy();
    if let Some(stripped) = raw.strip_suffix(" (deleted)") {
        return PathBuf::from(stripped);
    }
    exe.to_path_buf()
}

fn resolve_relaunch_desktop_binary_from(exe: &Path) -> PathBuf {
    let cleaned = clean_current_exe_path(exe);
    if let Some(name) = cleaned.file_name().and_then(|n| n.to_str())
        && is_windows_old_desktop_backup_name(name)
        && let Some(parent) = cleaned.parent()
    {
        // why: Windows updates rename the running desktop binary to helmroom-desktop.exe(.n).old and place the new executable at helmroom-desktop.exe
        return parent.join("helmroom-desktop.exe");
    }
    cleaned
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BinaryFingerprint {
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    len: u64,
    mtime_nanos: Option<u128>,
}

fn capture_binary_fingerprint(path: &Path) -> Option<BinaryFingerprint> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let mtime_nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(BinaryFingerprint {
            dev: meta.dev(),
            ino: meta.ino(),
            len: meta.len(),
            mtime_nanos,
        })
    }
    #[cfg(not(unix))]
    {
        Some(BinaryFingerprint {
            len: meta.len(),
            mtime_nanos,
        })
    }
}

struct DesktopBinaryIdentity {
    relaunch_exe: PathBuf,
    initial_fingerprint: Option<BinaryFingerprint>,
}

impl DesktopBinaryIdentity {
    fn from_exe(exe: PathBuf) -> Self {
        let relaunch_exe = resolve_relaunch_desktop_binary_from(&exe);
        let initial_fingerprint = capture_binary_fingerprint(&relaunch_exe);
        Self {
            relaunch_exe,
            initial_fingerprint,
        }
    }

    fn capture_current() -> Self {
        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("helmroom-desktop"));
        Self::from_exe(exe)
    }

    fn detect_replaced_with(&self, current_exe: Option<&Path>) -> bool {
        if let Some(cur) = current_exe {
            let raw = cur.to_string_lossy();
            if raw.ends_with(" (deleted)") {
                return true;
            }
            if let Some(name) = cur.file_name().and_then(|n| n.to_str())
                && is_windows_old_desktop_backup_name(name)
            {
                return true;
            }
        }
        if let Some(initial) = self.initial_fingerprint.as_ref()
            && let Some(current) = capture_binary_fingerprint(&self.relaunch_exe)
        {
            return current != *initial;
        }
        false
    }
}

#[derive(Debug, serde::Serialize)]
struct DesktopShellInfo {
    version: String,
    binary_replaced: bool,
    exe_path: String,
}

#[tauri::command]
fn desktop_shell_info(identity: tauri::State<'_, DesktopBinaryIdentity>) -> DesktopShellInfo {
    let current_exe = std::env::current_exe().ok();
    let relaunch_exe = current_exe
        .as_deref()
        .map(resolve_relaunch_desktop_binary_from)
        .unwrap_or_else(|| identity.relaunch_exe.clone());
    let binary_replaced = identity.detect_replaced_with(current_exe.as_deref());
    DesktopShellInfo {
        version: env!("CARGO_PKG_VERSION").to_string(),
        binary_replaced,
        exe_path: relaunch_exe.to_string_lossy().to_string(),
    }
}

fn child_command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let command = Command::new(program);
    #[cfg(target_os = "linux")]
    let command = compositor::scrub_child(command);
    command
}

fn spawn_detached_desktop_app(target_exe: &Path) -> Result<(), String> {
    if !target_exe.is_file() {
        return Err(format!(
            "Updated desktop executable not found at '{}'.",
            target_exe.display()
        ));
    }
    // A desktop restart should retain the user's own WebKit environment.
    let mut cmd = Command::new(target_exe);
    #[cfg(target_os = "linux")]
    if std::env::var_os(compositor::LAUNCHED).is_some() {
        cmd = compositor::scrub_child(cmd);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // why: place the relaunched GUI process in its own process group so exiting this older process never signals it
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }
    let child = cmd
        .spawn()
        .map_err(|err| format!("Failed launching updated helmroom-desktop: {err}"))?;
    // why: detach ownership cleanly; this process is about to exit right after returning Ok(())
    drop(child);
    Ok(())
}

#[tauri::command]
async fn relaunch_desktop_app(
    app: tauri::AppHandle,
    identity: tauri::State<'_, DesktopBinaryIdentity>,
) -> Result<(), String> {
    let target_exe = std::env::current_exe()
        .ok()
        .map(|p| resolve_relaunch_desktop_binary_from(&p))
        .unwrap_or_else(|| identity.relaunch_exe.clone());
    tauri::async_runtime::spawn_blocking(move || spawn_detached_desktop_app(&target_exe))
        .await
        .map_err(|err| format!("Failed spawning desktop relaunch task: {err}"))??;

    // why: return Ok(()) to the webview first so IPC resolves cleanly before exiting the superseded desktop process
    let exit_app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(120));
        exit_app.exit(0);
    });
    Ok(())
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
        let Some(entries) = cleaned.parent().and_then(|dir| std::fs::read_dir(dir).ok()) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if is_windows_old_desktop_backup_name(&name) {
                let _ = std::fs::remove_file(entry.path());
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
    let Ok(mut stream) =
        TcpStream::connect_timeout(&addr, Duration::from_millis(HEALTHZ_CONNECT_TIMEOUT_MS))
    else {
        return false;
    };
    // why: allow 2s read/write so a busy host or WAL checkpoint does not misclassify a live daemon as offline
    let _ = stream.set_read_timeout(Some(Duration::from_millis(HEALTHZ_IO_TIMEOUT_MS)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(HEALTHZ_IO_TIMEOUT_MS)));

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

fn is_embedded_tauri_url(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    lower.starts_with("tauri://")
        || lower.starts_with("http://tauri.localhost")
        || lower.starts_with("https://tauri.localhost")
}

fn local_daemon_healthz_ok() -> bool {
    daemon_healthz_ok_at(local_daemon_addr())
}

fn data_dir_override() -> Option<PathBuf> {
    std::env::var_os("HELMROOM_DATA_DIR")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("CAPTAIN_DATA_DIR").filter(|v| !v.is_empty()))
        .map(PathBuf::from)
}

fn default_data_dir(app: &tauri::AppHandle) -> PathBuf {
    data_dir_override().unwrap_or_else(|| {
        app.path()
            .app_data_dir()
            .unwrap_or_else(|_| PathBuf::from("./helmroom-data"))
    })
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
    let mut cmd = child_command(&daemon_bin);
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
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        // why: DETACHED_PROCESS leaves the daemon with no console, so Windows opens a visible one for every CLI it starts
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }
    // why: reap an immediately exiting duplicate helmroomd so no defunct zombie lingers while keeping a running daemon detached in its own process group
    reap_in_background(cmd.spawn()?);
    Ok(())
}

#[tauri::command]
async fn daemon_health_probe() -> bool {
    tauri::async_runtime::spawn_blocking(local_daemon_healthz_ok)
        .await
        .unwrap_or(false)
}

fn validate_external_url(url: &str) -> Result<String, String> {
    let trimmed = url.trim();
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://"))
        || trimmed.chars().any(char::is_control)
    {
        return Err("Only http:// and https:// URLs may be opened externally.".to_string());
    }
    // why: parsing percent-encodes spaces and quotes, which would otherwise change how Windows splits the command line
    tauri::Url::parse(trimmed)
        .map(String::from)
        .map_err(|err| format!("Invalid URL: {err}"))
}

fn resolve_downloads_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    if let Ok(dir) = app.path().download_dir() {
        return Ok(dir);
    }
    if let Some(xdg) = std::env::var_os("XDG_DOWNLOAD_DIR").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(xdg));
    }
    if let Some(home) = user_home_dir() {
        return Ok(home.join("Downloads"));
    }
    Err("Could not determine the Downloads directory on this system.".to_string())
}

fn sanitize_download_filename(raw: &str) -> Result<String, String> {
    if raw.contains('\0') {
        return Err("Filename contains a NUL byte.".to_string());
    }
    let trimmed_input = raw.trim();
    if trimmed_input.contains('/') || trimmed_input.contains('\\') || trimmed_input == ".." {
        return Err("Filename must not contain path separators or traversal segments.".to_string());
    }
    if trimmed_input.contains("..") && trimmed_input.split('.').all(str::is_empty) {
        return Err("Filename must not be a dot traversal segment.".to_string());
    }
    if trimmed_input.len() >= 2
        && trimmed_input.as_bytes()[0].is_ascii_alphabetic()
        && trimmed_input.as_bytes()[1] == b':'
    {
        return Err("Filename must not include a drive prefix.".to_string());
    }

    let mut cleaned = String::with_capacity(trimmed_input.len());
    for ch in trimmed_input.chars() {
        if ch.is_control() {
            continue;
        }
        if matches!(ch, '<' | '>' | ':' | '"' | '|' | '?' | '*') {
            cleaned.push('_');
            continue;
        }
        cleaned.push(ch);
    }
    let cleaned = cleaned.trim().trim_end_matches('.');
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        return Ok("download".to_string());
    }

    // why: Windows treats these names as devices, with or without an extension
    let base = cleaned.split('.').next().unwrap_or("").trim_end();
    let is_device = ["CON", "PRN", "AUX", "NUL"]
        .iter()
        .any(|name| base.eq_ignore_ascii_case(name))
        || (base.len() == 4
            && base.is_char_boundary(3)
            && (base[..3].eq_ignore_ascii_case("COM") || base[..3].eq_ignore_ascii_case("LPT"))
            && base.ends_with(|c: char| matches!(c, '1'..='9')));
    let prefixed;
    let cleaned = if is_device {
        prefixed = format!("_{cleaned}");
        prefixed.as_str()
    } else {
        cleaned
    };

    if cleaned.len() <= MAX_DOWNLOAD_NAME_BYTES {
        return Ok(cleaned.to_string());
    }
    let ext = match cleaned.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() && ext.chars().count() <= 16 => {
            &cleaned[stem.len()..]
        }
        _ => "",
    };
    let stem = &cleaned[..cleaned.len() - ext.len()];
    let stem = truncate_to_bytes(stem, MAX_DOWNLOAD_NAME_BYTES - ext.len());
    Ok(format!("{stem}{ext}"))
}

fn truncate_to_bytes(text: &str, max_bytes: usize) -> &str {
    let mut end = max_bytes.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn split_stem_and_ext(filename: &str) -> (&str, &str) {
    if let Some(dot_idx) = filename.rfind('.')
        && dot_idx > 0
        && dot_idx + 1 < filename.len()
    {
        (&filename[..dot_idx], &filename[dot_idx..])
    } else {
        (filename, "")
    }
}

fn unique_download_path(dir: &Path, filename: &str) -> PathBuf {
    let direct = dir.join(filename);
    if !direct.exists() {
        return direct;
    }
    let (stem, ext) = split_stem_and_ext(filename);
    for n in 1..=10_000u32 {
        let candidate = dir.join(format!("{stem} ({n}){ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    dir.join(format!("{stem} ({stamp}){ext}"))
}

fn decode_base64_value(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn decode_base64(input: &str, max_decoded_bytes: usize) -> Result<Vec<u8>, String> {
    let mut filtered: Vec<u8> = Vec::with_capacity(input.len());
    for b in input.bytes() {
        if !b.is_ascii_whitespace() {
            filtered.push(b);
        }
    }
    if filtered.is_empty() {
        return Ok(Vec::new());
    }
    if !filtered.len().is_multiple_of(4) {
        return Err("Invalid base64 payload length.".to_string());
    }
    let padding = if filtered.ends_with(b"==") {
        2
    } else if filtered.ends_with(b"=") {
        1
    } else {
        0
    };
    let expected_len = (filtered.len() / 4)
        .checked_mul(3)
        .and_then(|n| n.checked_sub(padding))
        .ok_or_else(|| "Base64 payload size overflow.".to_string())?;
    if expected_len > max_decoded_bytes {
        return Err(format!(
            "Download chunk exceeds maximum allowed size of {} MiB.",
            max_decoded_bytes / (1024 * 1024)
        ));
    }

    let mut out = Vec::with_capacity(expected_len);
    let total_chunks = filtered.len() / 4;
    for (idx, chunk) in filtered.as_chunks::<4>().0.iter().enumerate() {
        let is_last = idx + 1 == total_chunks;
        let v0 =
            decode_base64_value(chunk[0]).ok_or_else(|| "Invalid base64 character.".to_string())?;
        let v1 =
            decode_base64_value(chunk[1]).ok_or_else(|| "Invalid base64 character.".to_string())?;

        if chunk[2] == b'=' {
            if !is_last || chunk[3] != b'=' {
                return Err("Invalid base64 padding.".to_string());
            }
            out.push((v0 << 2) | (v1 >> 4));
            continue;
        }
        let v2 =
            decode_base64_value(chunk[2]).ok_or_else(|| "Invalid base64 character.".to_string())?;
        if chunk[3] == b'=' {
            if !is_last {
                return Err("Invalid base64 padding.".to_string());
            }
            out.push((v0 << 2) | (v1 >> 4));
            out.push((v1 << 4) | (v2 >> 2));
            continue;
        }
        let v3 =
            decode_base64_value(chunk[3]).ok_or_else(|| "Invalid base64 character.".to_string())?;
        out.push((v0 << 2) | (v1 >> 4));
        out.push((v1 << 4) | (v2 >> 2));
        out.push((v2 << 6) | v3);
    }
    Ok(out)
}

fn save_bytes_to_dir(dir: &Path, filename: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let clean_name = sanitize_download_filename(filename)?;
    std::fs::create_dir_all(dir)
        .map_err(|err| format!("Failed creating Downloads directory: {err}"))?;
    for _ in 0..32 {
        let target = unique_download_path(dir, &clean_name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
        {
            Ok(mut file) => {
                file.write_all(bytes)
                    .map_err(|err| format!("Failed writing downloaded file: {err}"))?;
                file.flush()
                    .map_err(|err| format!("Failed flushing downloaded file: {err}"))?;
                return Ok(target);
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(format!("Failed creating downloaded file: {err}")),
        }
    }
    Err("Failed allocating a unique filename in Downloads.".to_string())
}

struct ActiveDownload {
    downloads_dir: PathBuf,
    clean_name: String,
    part_path: PathBuf,
    writer: Option<BufWriter<std::fs::File>>,
    bytes_written: u64,
    committed: bool,
}

impl Drop for ActiveDownload {
    fn drop(&mut self) {
        // why: close the handle before unlinking so Windows lets us remove the temp .part file
        let _ = self.writer.take();
        if !self.committed {
            let _ = std::fs::remove_file(&self.part_path);
        }
    }
}

struct DownloadSessions {
    next_id: AtomicU64,
    active: Mutex<HashMap<String, ActiveDownload>>,
}

impl DownloadSessions {
    fn new() -> Self {
        Self {
            next_id: AtomicU64::new(1),
            active: Mutex::new(HashMap::new()),
        }
    }

    fn begin(&self, downloads_dir: &Path, filename: &str) -> Result<String, String> {
        let clean_name = sanitize_download_filename(filename)?;
        std::fs::create_dir_all(downloads_dir)
            .map_err(|err| format!("Failed creating Downloads directory: {err}"))?;
        let mut guard = self
            .active
            .lock()
            .map_err(|_| "Download state lock poisoned.".to_string())?;
        if guard.len() >= MAX_CONCURRENT_DOWNLOADS {
            return Err("Too many concurrent downloads in progress.".to_string());
        }
        for _ in 0..32 {
            let seq = self.next_id.fetch_add(1, Ordering::Relaxed);
            let download_id = format!("dl-{}-{seq}", std::process::id());
            let part_path = downloads_dir.join(format!(".helmroom-{download_id}.part"));
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&part_path)
            {
                Ok(file) => {
                    guard.insert(
                        download_id.clone(),
                        ActiveDownload {
                            downloads_dir: downloads_dir.to_path_buf(),
                            clean_name,
                            part_path,
                            writer: Some(BufWriter::with_capacity(DOWNLOAD_WRITER_BUF_BYTES, file)),
                            bytes_written: 0,
                            committed: false,
                        },
                    );
                    return Ok(download_id);
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(format!("Failed creating temporary download file: {err}")),
            }
        }
        Err("Failed allocating a temporary download file in Downloads.".to_string())
    }

    fn append(&self, download_id: &str, bytes: &[u8]) -> Result<u64, String> {
        let mut guard = self
            .active
            .lock()
            .map_err(|_| "Download state lock poisoned.".to_string())?;
        let write_result = {
            let session = guard
                .get_mut(download_id)
                .ok_or_else(|| "Download session not found or already closed.".to_string())?;
            let writer = session
                .writer
                .as_mut()
                .ok_or_else(|| "Download writer is already closed.".to_string())?;
            match writer.write_all(bytes) {
                Ok(()) => {
                    session.bytes_written =
                        session.bytes_written.saturating_add(bytes.len() as u64);
                    Ok(session.bytes_written)
                }
                Err(err) => Err(format!("Failed writing downloaded file: {err}")),
            }
        };
        if write_result.is_err() {
            // why: dropping the removed session closes the handle and removes the partial file
            guard.remove(download_id);
        }
        write_result
    }

    fn finish(&self, download_id: &str) -> Result<PathBuf, String> {
        let mut session = {
            let mut guard = self
                .active
                .lock()
                .map_err(|_| "Download state lock poisoned.".to_string())?;
            guard
                .remove(download_id)
                .ok_or_else(|| "Download session not found or already closed.".to_string())?
        };
        if let Some(mut writer) = session.writer.take() {
            writer
                .flush()
                .map_err(|err| format!("Failed flushing downloaded file: {err}"))?;
            // explicit drop before moving so Windows does not reject renaming/linking an open handle
            drop(writer);
        }
        for _ in 0..32 {
            let target = unique_download_path(&session.downloads_dir, &session.clean_name);
            match std::fs::hard_link(&session.part_path, &target) {
                Ok(()) => {
                    session.committed = true;
                    let _ = std::fs::remove_file(&session.part_path);
                    return Ok(target);
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(_) => {
                    // why: filesystems such as FAT32/exFAT disallow hard links; fall back to rename
                    if target.exists() {
                        continue;
                    }
                    match std::fs::rename(&session.part_path, &target) {
                        Ok(()) => {
                            session.committed = true;
                            return Ok(target);
                        }
                        Err(rename_err) => {
                            return Err(format!("Failed finalizing downloaded file: {rename_err}"));
                        }
                    }
                }
            }
        }
        Err("Failed allocating a unique filename in Downloads.".to_string())
    }

    fn abort(&self, download_id: &str) {
        if let Ok(mut guard) = self.active.lock() {
            guard.remove(download_id);
        }
    }
}

#[tauri::command]
async fn begin_download_to_downloads(
    app: tauri::AppHandle,
    sessions: tauri::State<'_, Arc<DownloadSessions>>,
    filename: String,
) -> Result<String, String> {
    let downloads_dir = resolve_downloads_dir(&app)?;
    let sessions = Arc::clone(&*sessions);
    tauri::async_runtime::spawn_blocking(move || sessions.begin(&downloads_dir, &filename))
        .await
        .map_err(|err| format!("Failed starting download: {err}"))?
}

#[tauri::command]
async fn append_download_chunk(
    sessions: tauri::State<'_, Arc<DownloadSessions>>,
    download_id: String,
    bytes_base64: String,
) -> Result<u64, String> {
    let sessions = Arc::clone(&*sessions);
    tauri::async_runtime::spawn_blocking(move || {
        let bytes = decode_base64(&bytes_base64, MAX_DOWNLOAD_CHUNK_BYTES)?;
        sessions.append(&download_id, &bytes)
    })
    .await
    .map_err(|err| format!("Failed writing download chunk: {err}"))?
}

#[tauri::command]
async fn finish_download_to_downloads(
    sessions: tauri::State<'_, Arc<DownloadSessions>>,
    download_id: String,
) -> Result<String, String> {
    let sessions = Arc::clone(&*sessions);
    tauri::async_runtime::spawn_blocking(move || {
        let saved_path = sessions.finish(&download_id)?;
        Ok(saved_path.to_string_lossy().to_string())
    })
    .await
    .map_err(|err| format!("Failed finishing download: {err}"))?
}

#[tauri::command]
async fn abort_download_to_downloads(
    sessions: tauri::State<'_, Arc<DownloadSessions>>,
    download_id: String,
) -> Result<(), String> {
    let sessions = Arc::clone(&*sessions);
    tauri::async_runtime::spawn_blocking(move || {
        sessions.abort(&download_id);
    })
    .await
    .map_err(|err| format!("Failed aborting download: {err}"))
}

#[tauri::command]
async fn save_download_to_downloads(
    app: tauri::AppHandle,
    filename: String,
    bytes_base64: String,
) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let clean_name = sanitize_download_filename(&filename)?;
        let bytes = decode_base64(&bytes_base64, MAX_LEGACY_SINGLE_SHOT_DOWNLOAD_BYTES)?;
        let downloads_dir = resolve_downloads_dir(&app)?;
        let saved_path = save_bytes_to_dir(&downloads_dir, &clean_name, &bytes)?;
        Ok(saved_path.to_string_lossy().to_string())
    })
    .await
    .map_err(|err| format!("Failed saving download: {err}"))?
}

fn reap_in_background(mut child: Child) {
    // why: an exited opener stays a zombie process until its parent waits for it
    std::thread::spawn(move || {
        let _ = child.wait();
    });
}

#[tauri::command]
async fn open_external_url(url: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || open_external_url_blocking(&url))
        .await
        .map_err(|err| format!("Failed spawning URL opener: {err}"))?
}

fn open_external_url_blocking(url: &str) -> Result<(), String> {
    let validated = validate_external_url(url)?;
    let trimmed = validated.as_str();

    #[cfg(target_os = "linux")]
    {
        let opened = child_command("xdg-open")
            .arg(trimmed)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .or_else(|_| {
                child_command("gio")
                    .args(["open", trimmed])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
            });
        opened
            .map(reap_in_background)
            .map_err(|e| format!("Failed opening URL: {e}"))
    }

    #[cfg(target_os = "macos")]
    {
        child_command("open")
            .arg(trimmed)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(reap_in_background)
            .map_err(|e| format!("Failed opening URL: {e}"))
    }

    #[cfg(target_os = "windows")]
    {
        child_command("rundll32")
            .args(["url.dll,FileProtocolHandler", trimmed])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(reap_in_background)
            .map_err(|e| format!("Failed opening URL: {e}"))
    }
}

#[derive(Debug, serde::Serialize)]
struct ClipboardImagePayload {
    mime_type: String,
    base64: String,
}

fn encode_base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0];
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        let sextets = [
            b0 >> 2,
            ((b0 & 0x03) << 4) | (b1 >> 4),
            ((b1 & 0x0f) << 2) | (b2 >> 6),
            b2 & 0x3f,
        ];
        for (idx, sextet) in sextets.iter().enumerate() {
            if idx <= chunk.len() {
                out.push(char::from(ALPHABET[usize::from(*sextet)]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn capture_child_stdout(
    mut cmd: Command,
    max_bytes: usize,
    timeout: Duration,
) -> Result<Option<Vec<u8>>, String> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let Ok(mut child) = cmd.spawn() else {
        return Ok(None);
    };
    let deadline = Instant::now() + timeout;
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Ok(None);
    };
    let (tx, rx) = mpsc::channel();
    // why: drain stdout off-thread so a large image cannot fill the pipe and stall the child past the deadline
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let read = stdout.take(max_bytes as u64 + 1).read_to_end(&mut buf);
        let _ = tx.send(read.ok().map(|_| buf));
    });
    let output = rx.recv_timeout(timeout).ok().flatten();
    if output.as_ref().is_some_and(|buf| buf.len() > max_bytes) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!(
            "Clipboard image exceeds maximum allowed size of {} MiB.",
            max_bytes / (1024 * 1024)
        ));
    }
    let succeeded = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
        }
    };
    Ok(output.filter(|buf| succeeded && !buf.is_empty()))
}

#[cfg(any(target_os = "linux", test))]
fn preferred_clipboard_image_mime(listing: &str) -> Option<&'static str> {
    ["image/png", "image/jpeg", "image/webp"]
        .into_iter()
        .find(|mime| listing.lines().any(|line| line.trim() == *mime))
}

#[cfg(target_os = "linux")]
fn read_clipboard_image_via(
    program: &str,
    list_args: &[&str],
    read_args: &[&str],
) -> Result<Option<(&'static str, Vec<u8>)>, String> {
    let mut list = child_command(program);
    list.args(list_args);
    let Some(listing) =
        capture_child_stdout(list, MAX_CLIPBOARD_LISTING_BYTES, CLIPBOARD_CHILD_TIMEOUT)?
    else {
        return Ok(None);
    };
    let Some(mime) = preferred_clipboard_image_mime(&String::from_utf8_lossy(&listing)) else {
        return Ok(None);
    };
    let mut read = child_command(program);
    read.args(read_args.iter().map(|arg| arg.replace("{mime}", mime)));
    let bytes = capture_child_stdout(read, MAX_CLIPBOARD_IMAGE_BYTES, CLIPBOARD_CHILD_TIMEOUT)?;
    Ok(bytes.map(|data| (mime, data)))
}

#[cfg(target_os = "linux")]
fn read_platform_clipboard_image() -> Result<Option<(&'static str, Vec<u8>)>, String> {
    let has_env = |name: &str| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    if has_env("WAYLAND_DISPLAY")
        && let Some(image) = read_clipboard_image_via(
            "wl-paste",
            &["--list-types"],
            &["--no-newline", "--type", "{mime}"],
        )?
    {
        return Ok(Some(image));
    }
    if has_env("DISPLAY") {
        // why: ask for TARGETS first because requesting an image from a text-only X11 clipboard can block
        return read_clipboard_image_via(
            "xclip",
            &["-selection", "clipboard", "-t", "TARGETS", "-o"],
            &["-selection", "clipboard", "-t", "{mime}", "-o"],
        );
    }
    Ok(None)
}

#[cfg(target_os = "macos")]
fn read_platform_clipboard_image() -> Result<Option<(&'static str, Vec<u8>)>, String> {
    // why: apps launched from Finder get a minimal PATH that omits the Homebrew prefixes
    for program in [
        "pngpaste",
        "/opt/homebrew/bin/pngpaste",
        "/usr/local/bin/pngpaste",
    ] {
        let mut cmd = child_command(program);
        cmd.arg("-");
        if let Some(bytes) =
            capture_child_stdout(cmd, MAX_CLIPBOARD_IMAGE_BYTES, CLIPBOARD_CHILD_TIMEOUT)?
        {
            return Ok(png_prefix(&bytes).map(|png| ("image/png", png.to_vec())));
        }
    }
    // why: pngpaste is a Homebrew extra, while osascript ships with macOS and converts copied TIFF images itself
    const SCRIPT: &str = "ObjC.import('AppKit'); \
        const pb = $.NSPasteboard.generalPasteboard; \
        let data = pb.dataForType('public.png'); \
        if (data.isNil()) { \
        const tiff = pb.dataForType('public.tiff'); \
        if (!tiff.isNil()) { \
        data = $.NSBitmapImageRep.imageRepWithData(tiff).representationUsingTypeProperties(4, $()); } } \
        if (!data.isNil()) { $.NSFileHandle.fileHandleWithStandardOutput.writeData(data); } \
        ''";
    let mut cmd = child_command("/usr/bin/osascript");
    cmd.args(["-l", "JavaScript", "-e", SCRIPT]);
    let bytes = capture_child_stdout(cmd, MAX_CLIPBOARD_IMAGE_BYTES, CLIPBOARD_CHILD_TIMEOUT)?;
    Ok(bytes.and_then(|data| png_prefix(&data).map(|png| ("image/png", png.to_vec()))))
}

/// The PNG at the start of `data`, without the newline osascript prints after it.
#[cfg(any(target_os = "macos", test))]
fn png_prefix(data: &[u8]) -> Option<&[u8]> {
    const TRAILER: &[u8] = b"IEND\xaeB`\x82";
    if !data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return None;
    }
    let end = data.windows(TRAILER.len()).rposition(|w| w == TRAILER)?;
    data.get(..end + TRAILER.len())
}

#[cfg(target_os = "windows")]
fn read_platform_clipboard_image() -> Result<Option<(&'static str, Vec<u8>)>, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const SCRIPT: &str = "Add-Type -AssemblyName System.Windows.Forms,System.Drawing; \
        $img = [System.Windows.Forms.Clipboard]::GetImage(); \
        if ($null -ne $img) { \
        $ms = New-Object System.IO.MemoryStream; \
        $img.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png); \
        $bytes = $ms.ToArray(); \
        $out = [Console]::OpenStandardOutput(); \
        $out.Write($bytes, 0, $bytes.Length); \
        $out.Flush() }";
    let mut cmd = child_command("powershell.exe");
    cmd.args(["-NoProfile", "-NonInteractive", "-STA", "-Command", SCRIPT])
        .creation_flags(CREATE_NO_WINDOW);
    let bytes = capture_child_stdout(cmd, MAX_CLIPBOARD_IMAGE_BYTES, CLIPBOARD_CHILD_TIMEOUT)?;
    Ok(bytes.map(|data| ("image/png", data)))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn read_platform_clipboard_image() -> Result<Option<(&'static str, Vec<u8>)>, String> {
    Ok(None)
}

#[tauri::command]
async fn read_clipboard_image() -> Result<Option<ClipboardImagePayload>, String> {
    // why: clipboard helpers can be served by this very webview, so waiting on the main thread would deadlock them
    tauri::async_runtime::spawn_blocking(|| {
        let image = read_platform_clipboard_image()?;
        Ok(image.map(|(mime, bytes)| ClipboardImagePayload {
            mime_type: mime.to_string(),
            base64: encode_base64(&bytes),
        }))
    })
    .await
    .map_err(|err| format!("Failed reading the clipboard: {err}"))?
}

pub fn run() {
    #[cfg(target_os = "linux")]
    let monitor = match compositor::launch() {
        Ok(monitor) => monitor,
        Err(err) => {
            eprintln!("Cannot start helmroom-desktop with the selected renderer: {err}");
            return;
        }
    };
    cleanup_stale_windows_old_desktop_binary();

    let builder = tauri::Builder::default()
        .manage(DesktopBinaryIdentity::capture_current())
        .manage(Arc::new(DownloadSessions::new()))
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_notification::init())
        .invoke_handler(tauri::generate_handler![
            daemon_health_probe,
            desktop_shell_info,
            relaunch_desktop_app,
            open_external_url,
            save_download_to_downloads,
            begin_download_to_downloads,
            append_download_chunk,
            finish_download_to_downloads,
            abort_download_to_downloads,
            read_clipboard_image
        ])
        .setup(move |app| {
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
            let main_window = if let Some(existing) = app.get_webview_window("main") {
                Some(existing)
            } else if let Some(win_cfg) = app.config().app.windows.first() {
                let dl_app = app.handle().clone();
                // why: build the main window programmatically so on_download routes every native webview download safely into the user's Downloads folder without clobbering existing files
                WebviewWindowBuilder::from_config(app.handle(), win_cfg)
                    .ok()
                    .and_then(|builder| {
                        builder
                            .on_download(move |_webview, event| {
                                if let DownloadEvent::Requested { url, destination } = event {
                                    let suggested = destination
                                        .file_name()
                                        .and_then(|s| s.to_str())
                                        .filter(|s| !s.trim().is_empty())
                                        .or_else(|| {
                                            url.path_segments()
                                                .and_then(Iterator::last)
                                                .filter(|s| !s.trim().is_empty())
                                        })
                                        .unwrap_or("download");
                                    let clean_name = sanitize_download_filename(suggested)
                                        .unwrap_or_else(|_| "download".to_string());
                                    if let Ok(downloads_dir) = resolve_downloads_dir(&dl_app) {
                                        let _ = std::fs::create_dir_all(&downloads_dir);
                                        *destination =
                                            unique_download_path(&downloads_dir, &clean_name);
                                    }
                                }
                                true
                            })
                            .build()
                            .ok()
                    })
            } else {
                None
            };
            if let Some(window) = main_window
                && let Ok(url) = tauri::Url::parse(local_daemon_url())
            {
                #[cfg(target_os = "linux")]
                if let Some(monitor) = monitor {
                    monitor.attach(&window)?;
                }
                if healthy {
                    // why: serve the live UI from local helmroomd so one-click Update & Restart reloads directly into the new console without reinstalling helmroom-desktop
                    let _ = window.navigate(url);
                } else {
                    // why: if startup migrations or WAL recovery take longer than 12s, keep watching in the background and hand off to live helmroomd the instant it becomes healthy
                    std::thread::spawn(move || {
                        let deadline =
                            Instant::now() + Duration::from_secs(DAEMON_BG_HANDOFF_TIMEOUT_SECS);
                        while Instant::now() < deadline {
                            std::thread::sleep(Duration::from_millis(400));
                            if local_daemon_healthz_ok() {
                                let still_embedded = window
                                    .url()
                                    .ok()
                                    .is_some_and(|u| is_embedded_tauri_url(u.as_str()));
                                if still_embedded {
                                    let _ = window.navigate(url);
                                }
                                break;
                            }
                        }
                    });
                }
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

    #[cfg(unix)]
    use super::capture_child_stdout;
    use super::{
        DesktopBinaryIdentity, DownloadSessions, daemon_healthz_ok_at, decode_base64,
        encode_base64, helmroomd_bin_name, is_embedded_tauri_url, local_daemon_url,
        parse_healthz_http_response, png_prefix, preferred_clipboard_image_mime,
        resolve_helmroomd_binary_from, resolve_relaunch_desktop_binary_from,
        sanitize_download_filename, save_bytes_to_dir, unique_download_path, validate_external_url,
    };

    static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    pub(super) struct TempTestDir {
        path: PathBuf,
    }

    impl TempTestDir {
        pub(super) fn new(prefix: &str) -> Result<Self, Box<dyn std::error::Error>> {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("{prefix}-{}-{nanos}-{seq}", std::process::id()));
            fs::create_dir_all(&path)?;
            Ok(Self { path })
        }

        pub(super) fn path(&self) -> &Path {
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
        assert_eq!(
            prod["app"]["windows"][0]["dragDropEnabled"], false,
            "the native drag handler blocks sidebar reordering and file drops in the web console"
        );

        let dev: serde_json::Value = serde_json::from_str(include_str!("../tauri.dev.conf.json"))?;
        assert_eq!(dev["build"]["devUrl"], "http://127.0.0.1:5173");
        Ok(())
    }

    #[test]
    fn long_multibyte_download_names_fit_filesystem_limit() -> Result<(), Box<dyn std::error::Error>>
    {
        let dir = TempTestDir::new("helmroom-long-names")?;
        let name = format!("{}.txt", "資".repeat(120));
        let clean = sanitize_download_filename(&name)?;
        assert!(clean.len() <= 180);
        assert!(clean.ends_with("資.txt"));
        let first = save_bytes_to_dir(dir.path(), &name, b"one")?;
        let second = save_bytes_to_dir(dir.path(), &name, b"two")?;
        assert_ne!(first, second);
        assert_eq!(fs::read(second)?, b"two");
        Ok(())
    }

    #[test]
    fn async_opener_preserves_scheme_rejection() {
        let result = tauri::async_runtime::block_on(super::open_external_url("file:///tmp".into()));
        assert_eq!(
            result,
            Err("Only http:// and https:// URLs may be opened externally.".into())
        );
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
        assert_eq!(
            validate_external_url("https://example.com/a b?x=1&y=\"2\"")?,
            "https://example.com/a%20b?x=1&y=%222%22"
        );
        assert!(validate_external_url("").is_err());
        assert!(validate_external_url("javascript:alert(1)").is_err());
        assert!(validate_external_url("file:///etc/passwd").is_err());
        assert!(validate_external_url("https://opencode.ai/console\n--bad").is_err());
        Ok(())
    }

    #[test]
    fn download_filename_sanitization_and_traversal_rejection()
    -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(sanitize_download_filename("report.pdf")?, "report.pdf");
        assert_eq!(
            sanitize_download_filename("  Q4 Budget (Final).xlsx  ")?,
            "Q4 Budget (Final).xlsx"
        );
        assert_eq!(
            sanitize_download_filename("bad:name*with?chars.txt")?,
            "bad_name_with_chars.txt"
        );
        assert_eq!(
            sanitize_download_filename("line\r\nbreak\tfile.csv")?,
            "linebreakfile.csv"
        );
        assert_eq!(sanitize_download_filename("   ")?, "download");
        assert_eq!(sanitize_download_filename(".")?, "download");
        assert_eq!(sanitize_download_filename("nul.txt")?, "_nul.txt");
        assert_eq!(sanitize_download_filename("COM1")?, "_COM1");
        assert_eq!(sanitize_download_filename("console.log")?, "console.log");

        assert!(sanitize_download_filename("../secret.txt").is_err());
        assert!(sanitize_download_filename("..").is_err());
        assert!(sanitize_download_filename("dir/report.pdf").is_err());
        assert!(sanitize_download_filename(r"dir\report.pdf").is_err());
        assert!(sanitize_download_filename("/etc/passwd").is_err());
        assert!(sanitize_download_filename("C:evil.exe").is_err());
        assert!(sanitize_download_filename("nul\0byte.bin").is_err());
        Ok(())
    }

    #[test]
    fn unique_download_path_deduplicates_without_clobbering()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = TempTestDir::new("desktop-unique-dl")?;
        let first = save_bytes_to_dir(dir.path(), "report.pdf", b"v1")?;
        assert_eq!(first, dir.path().join("report.pdf"));

        let second = save_bytes_to_dir(dir.path(), "report.pdf", b"v2")?;
        assert_eq!(second, dir.path().join("report (1).pdf"));

        let third = save_bytes_to_dir(dir.path(), "report.pdf", b"v3")?;
        assert_eq!(third, dir.path().join("report (2).pdf"));

        assert_eq!(fs::read(&first)?, b"v1");
        assert_eq!(fs::read(&second)?, b"v2");
        assert_eq!(fs::read(&third)?, b"v3");

        let no_ext_first = save_bytes_to_dir(dir.path(), "README", b"a")?;
        let no_ext_second = save_bytes_to_dir(dir.path(), "README", b"b")?;
        assert_eq!(no_ext_first, dir.path().join("README"));
        assert_eq!(no_ext_second, dir.path().join("README (1)"));
        assert_eq!(
            unique_download_path(dir.path(), "README"),
            dir.path().join("README (2)")
        );
        Ok(())
    }

    #[test]
    fn base64_decoder_handles_padding_whitespace_errors_and_limits()
    -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(decode_base64("", 1024)?, b"");
        assert_eq!(decode_base64("SGVsbG8=", 1024)?, b"Hello");
        assert_eq!(
            decode_base64("SGVsbG8sIHdvcmxkIQ==", 1024)?,
            b"Hello, world!"
        );
        assert_eq!(decode_base64("SGVs\r\nbG8=", 1024)?, b"Hello");
        assert_eq!(decode_base64("YWJj", 1024)?, b"abc");

        assert!(decode_base64("SGVsb", 1024).is_err());
        assert!(decode_base64("SGVs=G8=", 1024).is_err());
        assert!(decode_base64("SGV$bG8=", 1024).is_err());
        assert!(decode_base64("SGVsbG8sIHdvcmxkIQ==", 5).is_err());
        Ok(())
    }

    #[test]
    fn base64_encoder_matches_vectors_and_round_trips() -> Result<(), Box<dyn std::error::Error>> {
        for (raw, encoded) in [
            (&b""[..], ""),
            (b"f", "Zg=="),
            (b"fo", "Zm8="),
            (b"foo", "Zm9v"),
            (b"foob", "Zm9vYg=="),
            (b"fooba", "Zm9vYmE="),
            (b"foobar", "Zm9vYmFy"),
            (&[0xfb, 0xff, 0xfe], "+//+"),
        ] {
            assert_eq!(encode_base64(raw), encoded);
        }
        let every_byte: Vec<u8> = (0..=u8::MAX).collect();
        for len in [254, 255, 256] {
            let slice = &every_byte[..len];
            assert_eq!(decode_base64(&encode_base64(slice), 1024)?, slice);
        }
        Ok(())
    }

    #[test]
    fn png_prefix_drops_trailing_output_and_rejects_other_data() {
        let png = b"\x89PNG\r\n\x1a\n....IEND\xaeB`\x82";
        let mut printed = png.to_vec();
        printed.push(b'\n');
        assert_eq!(png_prefix(&printed), Some(&png[..]));
        assert_eq!(png_prefix(b"\n"), None);
        assert_eq!(png_prefix(&png[..12]), None);
    }

    /// Replaces the clipboard, so it runs only in CI.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    #[test]
    fn copied_image_is_read_back_as_png() -> Result<(), Box<dyn std::error::Error>> {
        if std::env::var_os("CI").is_none() {
            return Ok(());
        }
        let icon = concat!(env!("CARGO_MANIFEST_DIR"), "/icons/32x32.png");
        #[cfg(target_os = "macos")]
        let status = std::process::Command::new("osascript")
            .arg("-e")
            .arg(format!(
                "set the clipboard to (read (POSIX file \"{icon}\") as «class PNGf»)"
            ))
            .status()?;
        #[cfg(target_os = "windows")]
        let status = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-STA", "-Command"])
            .arg(format!(
                "Add-Type -AssemblyName System.Windows.Forms,System.Drawing; \
                [System.Windows.Forms.Clipboard]::SetImage([System.Drawing.Image]::FromFile('{icon}'))"
            ))
            .status()?;
        assert!(status.success());
        let (mime, bytes) =
            super::read_platform_clipboard_image()?.ok_or("no image on the clipboard")?;
        assert_eq!(mime, "image/png");
        assert!(bytes.starts_with(b"\x89PNG"));
        Ok(())
    }

    #[test]
    fn clipboard_mime_picker_prefers_png_and_ignores_text_targets() {
        assert_eq!(
            preferred_clipboard_image_mime("TARGETS\nimage/webp\nimage/png\n"),
            Some("image/png")
        );
        assert_eq!(
            preferred_clipboard_image_mime("image/webp\r\nimage/jpeg\r\n"),
            Some("image/jpeg")
        );
        assert_eq!(
            preferred_clipboard_image_mime("UTF8_STRING\ntext/plain\nimage/svg+xml\n"),
            None
        );
    }

    #[cfg(unix)]
    #[test]
    fn clipboard_child_capture_enforces_timeout_size_and_exit_status()
    -> Result<(), Box<dyn std::error::Error>> {
        let sh = |script: &str| {
            let mut cmd = std::process::Command::new("sh");
            cmd.args(["-c", script]);
            cmd
        };
        let limit = std::time::Duration::from_secs(2);

        assert_eq!(
            capture_child_stdout(sh("printf image"), 16, limit)?,
            Some(b"image".to_vec())
        );
        assert_eq!(
            capture_child_stdout(sh("printf x; exit 1"), 16, limit)?,
            None
        );
        assert_eq!(capture_child_stdout(sh("true"), 16, limit)?, None);
        assert!(capture_child_stdout(sh("head -c 4096 /dev/zero"), 1024, limit).is_err());
        let missing = std::process::Command::new("helmroom-no-such-clipboard-tool");
        assert_eq!(capture_child_stdout(missing, 16, limit)?, None);

        for hang in ["exec sleep 30", "exec >&-; exec sleep 30"] {
            let started = std::time::Instant::now();
            let short = std::time::Duration::from_millis(300);
            assert_eq!(capture_child_stdout(sh(hang), 16, short)?, None);
            assert!(started.elapsed() < std::time::Duration::from_secs(5));
        }
        Ok(())
    }

    #[test]
    fn embedded_tauri_url_detection_matches_only_bundled_shell_origins() {
        assert!(is_embedded_tauri_url("tauri://localhost/"));
        assert!(is_embedded_tauri_url("TAURI://localhost/index.html"));
        assert!(is_embedded_tauri_url("http://tauri.localhost/"));
        assert!(is_embedded_tauri_url("https://tauri.localhost/settings"));
        assert!(!is_embedded_tauri_url("http://127.0.0.1:7710/"));
        assert!(!is_embedded_tauri_url("http://localhost:7710/"));
        assert!(!is_embedded_tauri_url("https://helmroom.example.com/"));
    }

    #[test]
    fn streaming_download_sessions_write_multiple_chunks_deduplicate_and_clean_up_aborts()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = TempTestDir::new("desktop-stream-dl")?;
        let sessions = DownloadSessions::new();

        let id1 = sessions.begin(dir.path(), "archive.tar.gz")?;
        assert_eq!(sessions.append(&id1, b"first-")?, 6);
        assert_eq!(sessions.append(&id1, b"second-")?, 13);
        assert_eq!(sessions.append(&id1, b"third")?, 18);
        let saved1 = sessions.finish(&id1)?;
        assert_eq!(saved1, dir.path().join("archive.tar.gz"));
        assert_eq!(fs::read(&saved1)?, b"first-second-third");

        // Second download of the same name deduplicates cleanly and leaves no .part files.
        let id2 = sessions.begin(dir.path(), "archive.tar.gz")?;
        sessions.append(&id2, b"second-copy")?;
        let saved2 = sessions.finish(&id2)?;
        assert_eq!(saved2, dir.path().join("archive.tar (1).gz"));
        assert_eq!(fs::read(&saved2)?, b"second-copy");

        // Aborted session removes its temporary .part file.
        let id3 = sessions.begin(dir.path(), "canceled.bin")?;
        sessions.append(&id3, b"partial-data")?;
        sessions.abort(&id3);
        assert!(sessions.append(&id3, b"more").is_err());
        assert!(sessions.finish(&id3).is_err());

        // Empty 0-byte streaming download also succeeds cleanly.
        let id4 = sessions.begin(dir.path(), "empty.bin")?;
        let saved4 = sessions.finish(&id4)?;
        assert_eq!(fs::read(&saved4)?, b"");

        let leftovers: Vec<_> = fs::read_dir(dir.path())?
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".part"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "expected zero leftover .part files, found: {leftovers:?}"
        );
        Ok(())
    }

    #[test]
    fn relaunch_binary_path_strips_linux_deleted_and_windows_old_suffixes() {
        assert_eq!(
            resolve_relaunch_desktop_binary_from(Path::new(
                "/home/user/.local/bin/helmroom-desktop (deleted)"
            )),
            PathBuf::from("/home/user/.local/bin/helmroom-desktop")
        );
        assert_eq!(
            resolve_relaunch_desktop_binary_from(Path::new("/bin/helmroom-desktop.exe.old")),
            PathBuf::from("/bin/helmroom-desktop.exe")
        );
        assert_eq!(
            resolve_relaunch_desktop_binary_from(Path::new("/bin/helmroom-desktop.exe.3.old")),
            PathBuf::from("/bin/helmroom-desktop.exe")
        );
        assert_eq!(
            resolve_relaunch_desktop_binary_from(Path::new("/usr/local/bin/helmroom-desktop")),
            PathBuf::from("/usr/local/bin/helmroom-desktop")
        );
    }

    #[test]
    fn binary_identity_detects_in_place_replacement_on_disk()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = TempTestDir::new("desktop-bin-identity")?;
        let bin = dir.path().join("helmroom-desktop");
        fs::write(&bin, b"old-binary-v1")?;

        let identity = DesktopBinaryIdentity::from_exe(bin.clone());
        assert!(!identity.detect_replaced_with(Some(&bin)));
        assert!(identity.detect_replaced_with(Some(Path::new(
            "/home/user/.local/bin/helmroom-desktop (deleted)"
        ))));
        assert!(identity.detect_replaced_with(Some(Path::new("/bin/helmroom-desktop.exe.old"))));

        // Atomically replace the file on disk (new inode + new length) just like updater.rs does.
        let staged = dir.path().join("helmroom-desktop.new");
        fs::write(&staged, b"new-binary-v2-longer")?;
        fs::rename(&staged, &bin)?;
        assert!(identity.detect_replaced_with(Some(&bin)));
        Ok(())
    }
}
