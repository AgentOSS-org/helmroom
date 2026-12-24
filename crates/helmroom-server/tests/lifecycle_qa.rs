#![forbid(unsafe_code)]

mod common;

use std::fs;
use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Daemon {
    child: Child,
    url: String,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn serve_command(home: &Path, data_dir: &Path, listen: &str) -> Command {
    let mut cmd = common::cli_command(env!("CARGO_BIN_EXE_helmroomd"));
    cmd.args(["serve", "--listen", listen, "--data-dir"])
        .arg(data_dir)
        .env("HOME", home)
        .env("CAPTAIN_OFFLINE", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    cmd
}

/// Starts a daemon on a free port and reads its address from the startup line.
fn start_daemon(home: &Path, data_dir: &Path) -> Result<Daemon, Box<dyn std::error::Error>> {
    let mut child = serve_command(home, data_dir, "127.0.0.1:0").spawn()?;
    let mut lines = BufReader::new(child.stderr.take().ok_or("stderr")?).lines();
    let mut seen = Vec::new();
    while let Some(line) = lines.next().transpose()? {
        if let Some((_, rest)) = line.split_once("listening on ") {
            let url = rest.split(' ').next().unwrap_or_default().to_string();
            std::thread::spawn(move || lines.for_each(drop));
            return Ok(Daemon { child, url });
        }
        seen.push(line);
    }
    let _ = child.wait();
    Err(format!("daemon did not start: {seen:?}").into())
}

/// The CLI next to `helmroomd`. Only a workspace build puts it there.
fn cli_bin() -> Option<PathBuf> {
    let name = if cfg!(windows) {
        "helmroom.exe"
    } else {
        "helmroom"
    };
    let bin = Path::new(env!("CARGO_BIN_EXE_helmroomd")).with_file_name(name);
    bin.is_file().then_some(bin)
}

fn run_cli(bin: &Path, home: &Path, args: &[&str]) -> std::io::Result<Output> {
    common::cli_command(bin)
        .args(args)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("HELMROOM_DATA_DIR", home.join("data"))
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("HELMROOMD_BIN", env!("CARGO_BIN_EXE_helmroomd"))
        .env("TMPDIR", home.join("tmp"))
        .env("TMP", home.join("tmp"))
        .env("TEMP", home.join("tmp"))
        .stdin(Stdio::null())
        .output()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn purge_stops_the_running_daemon_and_deletes_its_data() -> TestResult {
    let Some(cli) = cli_bin() else {
        return Ok(());
    };
    let home = tempfile::tempdir()?;
    let data = home.path().join("data");
    let mut daemon = start_daemon(home.path(), &data)?;
    assert!(data.join("helmroom.db").is_file());

    let out = run_cli(&cli, home.path(), &["uninstall", "--purge-data", "--json"])?;
    assert!(out.status.success(), "{}", text(&out.stderr));
    let report: Value = serde_json::from_slice(&out.stdout)?;
    assert_eq!(report["daemon_stopped"], true, "{report}");
    assert_eq!(report["kept"], serde_json::json!([]), "{report}");

    let deadline = Instant::now() + Duration::from_secs(5);
    while daemon.child.try_wait()?.is_none() {
        assert!(Instant::now() < deadline, "daemon must exit");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        !data.exists(),
        "data must stay deleted after the daemon exits"
    );
    Ok(())
}

#[test]
fn one_data_directory_accepts_one_daemon_and_no_live_restore() -> TestResult {
    let home = tempfile::tempdir()?;
    let data = home.path().join("data");
    let daemon = start_daemon(home.path(), &data)?;
    assert!(!daemon.url.ends_with(":0"), "{}", daemon.url);

    let second = serve_command(home.path(), &data, "127.0.0.1:0").output()?;
    assert_eq!(second.status.code(), Some(5), "{}", text(&second.stderr));
    assert!(text(&second.stderr).contains("another helmroomd is using"));

    let maintenance = |verb: &str, file: &Path| {
        common::cli_command(env!("CARGO_BIN_EXE_helmroomd"))
            .args([verb, "--data-dir"])
            .arg(&data)
            .arg(file)
            .env("HOME", home.path())
            .output()
    };
    let backup = home.path().join("backup.db");
    let saved = maintenance("backup", &backup)?;
    assert!(saved.status.success(), "{}", text(&saved.stderr));
    let refused = maintenance("restore", &backup)?;
    assert_eq!(refused.status.code(), Some(5), "{}", text(&refused.stderr));

    // why: a killed daemon leaves its lock and PID files behind, which must not block the next start
    drop(daemon);
    let restored = maintenance("restore", &backup)?;
    assert!(restored.status.success(), "{}", text(&restored.stderr));
    start_daemon(home.path(), &data)?;
    Ok(())
}

#[test]
fn demo_never_shows_another_daemon_and_leaves_no_files() -> TestResult {
    let Some(cli) = cli_bin() else {
        return Ok(());
    };
    let home = tempfile::tempdir()?;
    let tmp = home.path().join("tmp");
    fs::create_dir_all(&tmp)?;
    let live = start_daemon(home.path(), &home.path().join("data"))?;
    let port = live.url.rsplit(':').next().ok_or("port")?;

    let busy = run_cli(&cli, home.path(), &["demo", "--once", "--port", port])?;
    assert_eq!(busy.status.code(), Some(5), "{}", text(&busy.stdout));

    let free = TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
    let args = ["demo", "--once", "--json", "--port", &free.to_string()];
    let out = run_cli(&cli, home.path(), &args)?;
    assert!(out.status.success(), "{}", text(&out.stderr));
    let shown: Value = serde_json::from_slice(&out.stdout)?;
    assert!(shown["workers"].as_array().is_some_and(|w| w.len() >= 3));
    assert_eq!(fs::read_dir(&tmp)?.count(), 0, "demo must clean up");
    Ok(())
}
