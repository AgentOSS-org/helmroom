#![forbid(unsafe_code)]

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;

type TestErr = Box<dyn std::error::Error + Send + Sync>;

static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempTestDir {
    path: PathBuf,
}

impl TempTestDir {
    fn new(prefix: &str) -> Result<Self, TestErr> {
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

struct MockHealthzServer {
    addr: std::net::SocketAddr,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl MockHealthzServer {
    fn start(version: &str) -> Result<Self, TestErr> {
        Self::on(TcpListener::bind("127.0.0.1:0")?, version)
    }

    fn on(listener: TcpListener, version: &str) -> Result<Self, TestErr> {
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let body = format!(r#"{{"ok":true,"version":"{version}"}}"#);

        let handle = std::thread::spawn(move || {
            while !stop_flag.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        // why: on Windows an accepted socket inherits the listener's non-blocking mode,
                        // and closing it before reading request headers can RST the client probe.
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                        let mut request = Vec::new();
                        let mut buf = [0u8; 1024];
                        while !request.windows(4).any(|end| end == b"\r\n\r\n") {
                            match stream.read(&mut buf) {
                                Ok(count) if count > 0 => {
                                    request.extend_from_slice(&buf[..count]);
                                    if request.len() >= 16 * 1024 {
                                        break;
                                    }
                                }
                                _ => break,
                            }
                        }
                        let response = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(response.as_bytes());
                        let _ = stream.flush();
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(15));
                    }
                    Err(_) => break,
                }
            }
        });

        Ok(Self {
            addr,
            stop,
            handle: Some(handle),
        })
    }
}

impl Drop for MockHealthzServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(unix)]
struct PidFileGuard {
    pid_path: PathBuf,
}

#[cfg(unix)]
impl Drop for PidFileGuard {
    fn drop(&mut self) {
        if let Ok(raw) = fs::read_to_string(&self.pid_path) {
            let pid = raw.trim();
            if !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()) {
                let _ = Command::new("kill")
                    .args(["-TERM", pid])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
    }
}

fn cli_command(home_dir: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_helmroom"));
    cmd.env("HOME", home_dir)
        .env("XDG_CONFIG_HOME", home_dir.join("cfg"))
        .env_remove("HELMROOM_URL")
        .env_remove("CAPTAIN_URL")
        .env_remove("HELMROOMD_BIN")
        .env_remove("CAPTAIND_BIN")
        .stdin(Stdio::null());
    cmd
}

#[test]
fn open_no_browser_json_uses_running_loopback_healthz() -> Result<(), TestErr> {
    let home = TempTestDir::new("helmroom-open-running")?;
    let server = MockHealthzServer::start("1.0.99")?;
    let listen_arg = server.addr.to_string();
    let expected_url = format!("http://{listen_arg}");

    let out = cli_command(home.path())
        .args(["open", "--no-browser", "--json", "--listen", &listen_arg])
        .output()?;
    assert!(
        out.status.success(),
        "helmroom open failed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let parsed: Value = serde_json::from_slice(&out.stdout)?;
    assert_eq!(parsed["url"], expected_url);
    assert_eq!(parsed["version"], "1.0.99");
    assert_eq!(parsed["started_daemon"], false);
    assert_eq!(parsed["launched"], "none");

    let human = cli_command(home.path())
        .args(["up", "--no-browser", "--listen", &listen_arg])
        .output()?;
    assert!(
        human.status.success(),
        "helmroom up failed: stderr={}",
        String::from_utf8_lossy(&human.stderr)
    );
    let stdout = String::from_utf8_lossy(&human.stdout);
    assert!(
        stdout.contains(&format!("Helmroom v1.0.99 is running at {expected_url}")),
        "unexpected stdout: {stdout}"
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn open_no_browser_json_auto_starts_mock_helmroomd_on_ephemeral_port() -> Result<(), TestErr> {
    use std::os::unix::fs::PermissionsExt;

    let root = TempTestDir::new("helmroom-open-autostart")?;
    let data_dir = root.path().join("daemon-data");
    let pid_file = data_dir.join("mock-daemon.pid");
    let _pid_guard = PidFileGuard { pid_path: pid_file };

    let reserve = TcpListener::bind("127.0.0.1:0")?;
    let addr = reserve.local_addr()?;
    drop(reserve);

    let mock_daemon = root.path().join("mock-helmroomd");
    let script = r#"#!/bin/sh
set -eu
LISTEN=""
DATA_DIR=""
shift || true
while [ "$#" -gt 0 ]; do
  case "$1" in
    --listen) LISTEN="$2"; shift 2 ;;
    --data-dir) DATA_DIR="$2"; shift 2 ;;
    *) shift ;;
  esac
done
mkdir -p "$DATA_DIR"
printf '%s\n' "$$" > "$DATA_DIR/mock-daemon.pid"
printf 'mock-helmroomd starting on %s\n' "$LISTEN" >&2
exec python3 - "$LISTEN" <<'PY'
import http.server, json, socketserver, sys, threading

host, port_s = sys.argv[1].rsplit(":", 1)
port = int(port_s)

class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/healthz":
            body = json.dumps({"ok": True, "version": "1.2.3"}).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        else:
            self.send_response(404)
            self.end_headers()
    def log_message(self, format, *args):
        pass

class ReusableTCPServer(socketserver.TCPServer):
    allow_reuse_address = True

with ReusableTCPServer((host, port), Handler) as httpd:
    timer = threading.Timer(15.0, httpd.shutdown)
    timer.daemon = True
    timer.start()
    httpd.serve_forever()
PY
"#;
    fs::write(&mock_daemon, script)?;
    fs::set_permissions(&mock_daemon, fs::Permissions::from_mode(0o755))?;

    let listen_arg = addr.to_string();
    let expected_url = format!("http://{listen_arg}");

    let out = cli_command(root.path())
        .env("HELMROOMD_BIN", &mock_daemon)
        .args([
            "open",
            "--no-browser",
            "--json",
            "--listen",
            &listen_arg,
            "--data-dir",
        ])
        .arg(&data_dir)
        .output()?;

    assert!(
        out.status.success(),
        "helmroom open auto-start failed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let parsed: Value = serde_json::from_slice(&out.stdout)?;
    assert_eq!(parsed["url"], expected_url);
    assert_eq!(parsed["version"], "1.2.3");
    assert_eq!(parsed["started_daemon"], true);
    assert_eq!(parsed["launched"], "none");

    let log_text = fs::read_to_string(data_dir.join("helmroomd.log"))?;
    assert!(
        log_text.contains(&format!("mock-helmroomd starting on {listen_arg}")),
        "expected stderr redirected to helmroomd.log, got: {log_text}"
    );
    Ok(())
}

/// A home folder with the desktop app and a browser, which only write down that they were started.
#[cfg(unix)]
struct Screen {
    home: TempTestDir,
}

#[cfg(unix)]
impl Screen {
    fn new() -> Result<Self, TestErr> {
        use std::os::unix::fs::PermissionsExt;

        let home = TempTestDir::new("helmroom-open-screen")?;
        let bin = home.path().join(".local").join("bin");
        fs::create_dir_all(&bin)?;
        // why: Linux opens a browser with `xdg-open`, and macOS with `open`
        for name in ["helmroom-desktop", "xdg-open", "open"] {
            let (file, note) = (bin.join(name), home.path().join(name));
            let script = format!(
                "#!/bin/sh\nprintf 'opened %s' \"$*\" > '{}'\n",
                note.display()
            );
            fs::write(&file, script)?;
            fs::set_permissions(&file, fs::Permissions::from_mode(0o755))?;
        }
        Ok(Self { home })
    }

    fn helmroom(&self) -> Command {
        let bin = self.home.path().join(".local").join("bin");
        let mut cmd = cli_command(self.home.path());
        cmd.env("DISPLAY", ":99")
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()));
        cmd
    }

    /// What `name` was started with, once it was.
    fn started(&self, name: &str) -> Option<String> {
        for _ in 0..80 {
            if let Ok(text) = fs::read_to_string(self.home.path().join(name))
                && !text.is_empty()
            {
                return Some(text);
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        None
    }
}

#[cfg(unix)]
#[test]
fn open_shows_the_app_at_the_usual_address_and_a_browser_when_asked() -> Result<(), TestErr> {
    // why: the app only opens the usual address, so this test needs it, and leaves it alone while a Helmroom that is in use has it
    let Ok(listener) = TcpListener::bind("127.0.0.1:7710") else {
        return Ok(());
    };
    let screen = Screen::new()?;
    let _server = MockHealthzServer::on(listener, "1.0.5")?;
    let launched = |args: &[&str]| -> Result<Value, TestErr> {
        let out = screen.helmroom().args(args).output()?;
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let parsed: Value = serde_json::from_slice(&out.stdout)?;
        assert_eq!(parsed["url"], "http://127.0.0.1:7710");
        assert_eq!(parsed["version"], "1.0.5");
        assert_eq!(parsed["started_daemon"], false);
        Ok(parsed["launched"].clone())
    };
    assert_eq!(launched(&["open", "--json"])?, "desktop");
    assert!(screen.started("helmroom-desktop").is_some());
    assert_eq!(launched(&["open", "--json", "--browser"])?, "browser");

    // why: what somebody chose in the setup counts from then on
    let config = screen.home.path().join("cfg").join("helmroom");
    fs::create_dir_all(&config)?;
    let saved = "url = \"http://127.0.0.1:7710\"\nopen_with = \"terminal\"\n";
    fs::write(config.join("config.toml"), saved)?;
    assert_eq!(launched(&["open", "--json"])?, "none");
    Ok(())
}

#[cfg(unix)]
#[test]
fn open_shows_any_other_address_in_the_browser_and_skips_it_when_headless() -> Result<(), TestErr> {
    let screen = Screen::new()?;
    let server = MockHealthzServer::start("1.0.5")?;
    let listen_arg = server.addr.to_string();
    let expected_url = format!("http://{listen_arg}");

    let out = screen
        .helmroom()
        .args(["open", "--json", "--listen", &listen_arg])
        .output()?;
    assert!(
        out.status.success(),
        "helmroom open failed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let parsed: Value = serde_json::from_slice(&out.stdout)?;
    assert_eq!(parsed["url"], expected_url);
    assert_eq!(parsed["launched"], "browser");
    let browser = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let with = screen.started(browser).unwrap_or_default();
    assert!(with.contains(&expected_url), "the browser got `{with}`");
    assert!(
        !screen.home.path().join("helmroom-desktop").exists(),
        "the app has the usual address built in, so it would show another Helmroom"
    );

    let running_line = format!("Helmroom v1.0.5 is running at {expected_url}");
    let quiet = screen
        .helmroom()
        .args(["open", "--no-browser", "--listen", &listen_arg])
        .output()?;
    let quiet_out = String::from_utf8_lossy(&quiet.stdout);
    assert!(
        quiet.status.success() && quiet_out.contains(&running_line),
        "unexpected --no-browser stdout: {quiet_out}"
    );

    // Only Linux detects a missing display; macOS always opens the browser.
    #[cfg(target_os = "linux")]
    {
        let headless = screen
            .helmroom()
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .args(["open", "--browser", "--listen", &listen_arg])
            .output()?;
        assert!(
            headless.status.success(),
            "headless open --browser must print friendly message without failing: stderr={}",
            String::from_utf8_lossy(&headless.stderr)
        );
        let headless_out = String::from_utf8_lossy(&headless.stdout);
        assert!(
            headless_out.contains(&running_line),
            "unexpected headless stdout: {headless_out}"
        );
    }
    Ok(())
}

#[test]
fn open_fails_closed_on_insecure_off_loopback_url() -> Result<(), TestErr> {
    let home = TempTestDir::new("helmroom-open-insecure")?;
    let out = cli_command(home.path())
        .args([
            "--url",
            "http://remote.example:7710",
            "open",
            "--no-browser",
            "--json",
        ])
        .output()?;
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("E_TRANSPORT_INSECURE"),
        "expected E_TRANSPORT_INSECURE, got: {stderr}"
    );
    Ok(())
}
