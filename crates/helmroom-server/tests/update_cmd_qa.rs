//! `helmroomd update` and `helmroomd --help`, run as the real program.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

type TestResult = Result<(), Box<dyn std::error::Error>>;

static NEXT_FOLDER: AtomicU64 = AtomicU64::new(1);
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// Lets one test of this file run at a time.
// why: a test here writes a program and runs it at once. If another thread starts a process in between, that process holds the new file open for a moment, and running it fails with "text file busy"
fn my_turn() -> MutexGuard<'static, ()> {
    ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A folder that holds `helmroomd` the way an installation does, and is removed with the test.
struct Installation {
    folder: PathBuf,
}

impl Installation {
    fn new(name: &str) -> std::io::Result<Self> {
        // why: this folder is on the disk of the built program, so a hard link takes the place of copying a large debug binary
        let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "helmroomd-update-{name}-{}-{}",
            std::process::id(),
            NEXT_FOLDER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder)?;
        let here = Self { folder };
        let built = Path::new(env!("CARGO_BIN_EXE_helmroomd"));
        if fs::hard_link(built, here.daemon()).is_err() {
            fs::copy(built, here.daemon())?;
        }
        Ok(here)
    }

    fn daemon(&self) -> PathBuf {
        self.folder
            .join(format!("helmroomd{}", std::env::consts::EXE_SUFFIX))
    }

    fn files(&self) -> std::io::Result<Vec<String>> {
        let mut names = Vec::new();
        for entry in fs::read_dir(&self.folder)? {
            names.push(entry?.file_name().to_string_lossy().into_owned());
        }
        names.sort();
        Ok(names)
    }

    fn update(&self, args: &[&str]) -> std::io::Result<Output> {
        Command::new(self.daemon())
            .arg("update")
            .args(args)
            .env_remove("HELMROOM_UPDATE_BASE_URL")
            .stdin(Stdio::null())
            .output()
    }
}

impl Drop for Installation {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

/// A release mirror on loopback that answers every request with a manifest nobody signed, and remembers what was asked.
struct Mirror {
    base_url: String,
    asked: Arc<Mutex<Vec<String>>>,
    is_done: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Mirror {
    fn start() -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let base_url = format!("http://{}", listener.local_addr()?);
        let asked = Arc::new(Mutex::new(Vec::new()));
        let is_done = Arc::new(AtomicBool::new(false));
        let (seen, stop) = (Arc::clone(&asked), Arc::clone(&is_done));
        let worker = std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut request = Vec::new();
                let mut chunk = [0_u8; 1024];
                while !request.windows(4).any(|end| end == b"\r\n\r\n") {
                    match stream.read(&mut chunk) {
                        Ok(count) if count > 0 => request.extend(&chunk[..count]),
                        _ => break,
                    }
                }
                let text = String::from_utf8_lossy(&request);
                let path = text.split_whitespace().nth(1).unwrap_or_default();
                if let Ok(mut seen) = seen.lock() {
                    seen.push(path.to_string());
                }
                let body = r#"{"latest":"v99.0.0","releases":[]}"#;
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        Ok(Self {
            base_url,
            asked,
            is_done,
            worker: Some(worker),
        })
    }

    fn asked(&self) -> Vec<String> {
        self.asked
            .lock()
            .map(|seen| seen.clone())
            .unwrap_or_default()
    }
}

impl Drop for Mirror {
    fn drop(&mut self) {
        self.is_done.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The usage line of a help page, up to and including `rest`.
// why: clap names the program by the file that was started, and on Windows that is `helmroomd.exe`
fn usage(rest: &str) -> String {
    format!("Usage: helmroomd{} {rest}", std::env::consts::EXE_SUFFIX)
}

#[test]
fn help_groups_the_commands_and_update_lists_the_flags_of_the_cli() -> TestResult {
    let _turn = my_turn();
    let here = Installation::new("help")?;
    let top = Command::new(here.daemon()).arg("--help").output()?;
    assert!(top.status.success(), "{}", text(&top.stderr));
    let page = text(&top.stdout);
    let first_line = usage("<COMMAND>\n");
    let mut from = 0;
    for heading in [
        first_line.as_str(),
        "Run:",
        "  serve ",
        "  demo ",
        "Maintenance:",
        "  update ",
        "  doctor ",
        "  backup ",
        "  restore ",
        "Auth & VPC:",
        "  init ",
        "  reset-password ",
        "Options:",
        "Run 'helmroomd <cmd> --help' for details.",
    ] {
        let at = page[from..].find(heading);
        assert!(
            at.is_some(),
            "`{heading}` is missing or out of order:\n{page}"
        );
        from += at.unwrap_or(0) + heading.len();
    }
    assert!(
        !page.contains('\x1b'),
        "piped help has no control codes: {page:?}"
    );
    // why: the page is one screen: fewer rows than a window of 24, and no line that a window of 80 columns breaks in two
    assert!(page.lines().count() < 24, "{page}");
    for line in page.lines() {
        assert!(line.chars().count() <= 80, "wider than 80: `{line}`");
    }
    // why: somebody who learned `helmroom help --all` types it here too, and this page already lists every command
    for words in [&["help", "--all"][..], &["--help", "--all"]] {
        let all = Command::new(here.daemon()).args(words).output()?;
        assert!(all.status.success(), "{}", text(&all.stderr));
        assert_eq!(text(&all.stdout), page, "{words:?}");
    }
    // why: the page names the program by the file that was started, `helmroomd.exe` on Windows. A Unix program can be started under any name, so here both ways to ask are seen to give that name on every computer that runs the tests
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;

        let started_as_other = |words: &[&str]| {
            Command::new(here.daemon())
                .arg0("bin/hd.exe")
                .args(words)
                .output()
        };
        let named = text(&started_as_other(&["--help"])?.stdout);
        assert!(named.contains("Usage: hd.exe <COMMAND>\n"), "{named}");
        assert_eq!(text(&started_as_other(&["help", "--all"])?.stdout), named);
    }

    let update = here.update(&["--help"])?;
    assert!(update.status.success(), "{}", text(&update.stderr));
    let page = text(&update.stdout);
    let first_line = usage("update [OPTIONS]\n");
    for flag in [
        first_line.as_str(),
        "--check",
        "--version <VERSION>",
        "--no-restart",
        "--base-url <BASE_URL>",
        "--json",
    ] {
        assert!(page.contains(flag), "`{flag}` in:\n{page}");
    }
    Ok(())
}

#[test]
fn without_the_cli_beside_it_the_daemon_checks_the_mirror_itself_and_trusts_only_signed_releases()
-> TestResult {
    let _turn = my_turn();
    let here = Installation::new("alone")?;
    let mirror = Mirror::start()?;

    let checked = here.update(&["--check", "--base-url", &mirror.base_url])?;
    let said = text(&checked.stderr);
    assert!(
        !checked.status.success(),
        "an unsigned manifest must be refused"
    );
    assert!(checked.stdout.is_empty(), "{}", text(&checked.stdout));
    assert!(said.starts_with("error: "), "{said}");
    assert!(said.contains("(hint: "), "{said}");
    assert!(
        mirror.asked().iter().any(|path| path == "/releases.json"),
        "--base-url decides where the manifest comes from: {:?}",
        mirror.asked()
    );

    let as_json = here.update(&["--check", "--json", "--base-url", &mirror.base_url])?;
    assert!(!as_json.status.success());
    let envelope: serde_json::Value = serde_json::from_slice(&as_json.stderr)?;
    assert!(envelope["error"]["code"].is_string(), "{envelope}");
    assert!(envelope["error"]["hint"].is_string(), "{envelope}");

    let installed = here.update(&["--base-url", &mirror.base_url])?;
    assert!(
        !installed.status.success(),
        "nothing unsigned is ever installed"
    );
    assert_eq!(
        here.files()?,
        [format!("helmroomd{}", std::env::consts::EXE_SUFFIX)],
        "a refused update leaves the installation as it was"
    );
    Ok(())
}

#[test]
fn a_mirror_off_loopback_must_use_https() -> TestResult {
    let _turn = my_turn();
    let here = Installation::new("plain-http")?;
    let refused = here.update(&["--check", "--base-url", "http://updates.example.com"])?;
    assert_eq!(refused.status.code(), Some(2), "{}", text(&refused.stderr));
    assert!(text(&refused.stderr).starts_with("error: "));
    Ok(())
}

/// With `helmroom` in the same folder, `helmroomd update` is `helmroom update`: same flags, same output, same exit code.
#[cfg(unix)]
#[test]
fn with_the_cli_beside_it_the_daemon_hands_the_update_to_the_cli() -> TestResult {
    use std::os::unix::fs::PermissionsExt;

    let _turn = my_turn();
    let here = Installation::new("beside")?;
    let seen = here.folder.join("seen-args");
    let cli = here.folder.join("helmroom");
    fs::write(
        &cli,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\necho 'from the cli'\necho 'cli error' >&2\nexit 7\n",
            seen.display()
        ),
    )?;
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o755))?;

    let handed = here.update(&[
        "--check",
        "--version",
        "v9.9.9",
        "--no-restart",
        "--base-url",
        "http://127.0.0.1:9",
        "--json",
    ])?;
    assert_eq!(
        fs::read_to_string(&seen)?,
        "update\n--check\n--version\nv9.9.9\n--no-restart\n--base-url\nhttp://127.0.0.1:9\n--json\n"
    );
    assert_eq!(handed.status.code(), Some(7));
    assert_eq!(text(&handed.stdout), "from the cli\n");
    assert_eq!(
        text(&handed.stderr),
        "cli error\n",
        "the CLI has the only word on what went wrong"
    );

    fs::write(&cli, "#!/bin/sh\necho updated\n")?;
    let plain = here.update(&[])?;
    assert!(plain.status.success(), "{}", text(&plain.stderr));
    assert_eq!(text(&plain.stdout), "updated\n");
    Ok(())
}
