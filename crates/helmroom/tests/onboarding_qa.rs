#![forbid(unsafe_code)]
//! The first minute with Helmroom, run as the real program without a terminal: the help on one screen and the page of every command, the setup with its answers given as options, what `status` and `doctor` say before and after it, and the crew card as text and as a picture. `tests/install-tui.py` runs the setup in a terminal.
//!
//! Every test gets a home folder of its own and names the daemon to look at, so none of them reads this computer's tools or asks a Helmroom that is running on it.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use serde_json::Value;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// An address where nobody answers, and where `helmroomd` cannot be started either.
const NOBODY: &str = "https://127.0.0.1:1";

/// One answer for every question that the setup asks a Helmroom without Captains.
const HEALTHY: &str =
    r#"{"ok":true,"version":"1.0.99","missions":[],"result":{"tools":[{"name":"mission_list"}]}}"#;

static NEXT_HOME: AtomicU64 = AtomicU64::new(1);

/// A home folder with a folder of programs in it, removed with the test.
struct Home {
    path: PathBuf,
}

impl Home {
    fn new(name: &str) -> std::io::Result<Self> {
        let path = std::env::temp_dir().join(format!(
            "helmroom-onboarding-{name}-{}-{}",
            std::process::id(),
            NEXT_HOME.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(path.join("bin"))?;
        // why: a file that stands for helmroomd makes the daemon read as installed, whatever was built next to the CLI
        fs::write(path.join("helmroomd-stand-in"), "")?;
        Ok(Self { path })
    }

    /// Puts a program of this name where the search for AI coding tools finds it.
    fn install(&self, name: &str) -> std::io::Result<PathBuf> {
        let path = self.path.join("bin").join(if cfg!(windows) {
            format!("{name}.cmd")
        } else {
            name.to_string()
        });
        fs::write(&path, "")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
        }
        Ok(path)
    }

    fn write(&self, file: &str, text: &str) -> std::io::Result<()> {
        let path = self.path.join(file);
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)?;
        }
        fs::write(path, text)
    }

    /// `helmroom`, seeing only this home and its programs.
    fn helmroom(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_helmroom"));
        cmd.env("HOME", &self.path)
            .env("USERPROFILE", &self.path)
            .env("XDG_CONFIG_HOME", self.path.join("cfg"))
            .env("XDG_DATA_HOME", self.path.join("data"))
            .env("APPDATA", self.path.join("data"))
            .env("LOCALAPPDATA", self.path.join("data"))
            .env("PATH", self.path.join("bin"))
            .env("HELMROOMD_BIN", self.path.join("helmroomd-stand-in"))
            .stdin(Stdio::null());
        for name in [
            // why: without a screen to open a window on, and with no browser among its programs, `helmroom open` shows nothing on the computer that runs the tests
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "HELMROOM_URL",
            "CAPTAIN_URL",
            "CAPTAIND_BIN",
            "HELMROOM_TOKEN",
            "CAPTAIN_TOKEN",
            "NO_COLOR",
            "CI",
            "CLAUDE_CONFIG_DIR",
            "CODEX_HOME",
            "PI_CODING_AGENT_DIR",
            "ANTHROPIC_API_KEY",
            "CLAUDE_CODE_OAUTH_TOKEN",
            "OPENAI_API_KEY",
            "OPENROUTER_API_KEY",
        ] {
            cmd.env_remove(name);
        }
        cmd
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// A daemon on loopback that answers every request with `body` and remembers what was asked.
struct Daemon {
    url: String,
    asked: Arc<Mutex<Vec<String>>>,
    is_done: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

/// Whether a request is there with all of its body.
fn is_whole(request: &[u8]) -> bool {
    let text = String::from_utf8_lossy(request).to_ascii_lowercase();
    let Some((head, body)) = text.split_once("\r\n\r\n") else {
        return false;
    };
    let wanted = head
        .split_once("content-length: ")
        .and_then(|(_, rest)| rest.lines().next()?.trim().parse::<usize>().ok());
    body.len() >= wanted.unwrap_or(0)
}

impl Daemon {
    fn start(body: &'static str) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let url = format!("http://{}", listener.local_addr()?);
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
                // why: closing a connection with bytes left to read cuts it off, and then the answer can be lost
                while !is_whole(&request) {
                    match stream.read(&mut chunk) {
                        Ok(count) if count > 0 => request.extend(&chunk[..count]),
                        _ => break,
                    }
                }
                let text = String::from_utf8_lossy(&request);
                let mut words = text.split_whitespace();
                let line = format!(
                    "{} {}",
                    words.next().unwrap_or_default(),
                    words.next().unwrap_or_default()
                );
                if let Ok(mut seen) = seen.lock() {
                    seen.push(line);
                }
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        Ok(Self {
            url,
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

impl Drop for Daemon {
    fn drop(&mut self) {
        self.is_done.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn out(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn err(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// Checks that `parts` stand in `page` in this order.
fn in_order(page: &str, parts: &[&str]) {
    let mut from = 0;
    for part in parts {
        let at = page[from..].find(part);
        assert!(at.is_some(), "`{part}` is missing or out of order:\n{page}");
        from += at.unwrap_or(0) + part.len();
    }
}

/// The usage line of a help page, up to and including `rest`.
// why: clap names the program by the file that was started, and on Windows that is `helmroom.exe`
fn usage(rest: &str) -> String {
    format!("Usage: helmroom{} {rest}", std::env::consts::EXE_SUFFIX)
}

#[test]
fn help_fits_on_one_screen_and_help_all_lists_every_command() -> TestResult {
    let home = Home::new("help")?;
    let page_of = |args: &[&str]| home.helmroom().args(args).output();
    let help = page_of(&["--help"])?;
    assert!(help.status.success(), "{}", err(&help));
    let page = out(&help);
    let first_line = usage("[OPTIONS] [COMMAND]\n");
    in_order(
        &page,
        &[
            first_line.as_str(),
            "Get Started:\n",
            "  setup ",
            "  open ",
            "  status ",
            "  doctor ",
            "  update ",
            "Manage:\n",
            "  captain ",
            "  crewmate ",
            "  chat ",
            "  workspace ",
            "More: demo, project, ",
            "Run 'helmroom <cmd> --help' for details, 'helmroom help --all' for everything.\n",
        ],
    );
    // why: a terminal pane of 19 rows shows all of it and the next prompt
    assert!(page.lines().count() <= 18, "{page}");
    for line in page.lines() {
        assert!(line.chars().count() <= 80, "wider than 80: `{line}`");
    }
    assert!(
        !page.contains('\x1b'),
        "piped help has no control codes: {page:?}"
    );
    for left_out in ["Commands:", "System:", "Options:", "Examples:", "hello"] {
        assert!(!page.contains(left_out), "`{left_out}` in:\n{page}");
    }
    for same in [&["-h"][..], &["help"]] {
        assert_eq!(out(&page_of(same)?), page, "{same:?}");
    }

    let all = page_of(&["help", "--all"])?;
    assert!(all.status.success(), "{}", err(&all));
    let every = out(&all);
    in_order(
        &every,
        &[
            // why: this page is printed before clap reads the arguments, and it names the program as the first page does
            first_line.as_str(),
            "Get Started:",
            "  setup ",
            "  open (up) ",
            "  status ",
            "  doctor ",
            "  update ",
            "  demo ",
            "Command Room:",
            "  captain (mission) ",
            "  crewmate (crew) ",
            "  chat ",
            "  workspace ",
            "  project (projects) ",
            "  progress ",
            "  card (cards) ",
            "Knowledge, Timers & Sandboxes:",
            "  pin (pins) ",
            "  skill (skills) ",
            "  schedule (schedules) ",
            "  sandbox (sandboxes) ",
            "Plans & Models:",
            "  usage ",
            "  providers ",
            "  models ",
            "System:",
            "  restart ",
            "  config ",
            "  mcp ",
            "  uninstall ",
            "Rarely Needed:",
            "  hello ",
            "  inbox ",
            "  feedback ",
            "  completions ",
            "  help ",
            "Options:",
            "--json",
            "Run 'helmroom <cmd> --help' for details.",
            "Examples:",
        ],
    );
    assert!(
        !every.contains('\x1b'),
        "piped help has no control codes: {every:?}"
    );
    for same in [&["--help", "--all"][..], &["-h", "--all"], &["--all", "-h"]] {
        assert_eq!(out(&page_of(same)?), every, "{same:?}");
    }

    // why: a command that the first page only names, or leaves to `help --all`, is still a command. Scripts and agents call it by its name, and by every other name it ever had
    for name in [
        "hello",
        "demo",
        "project",
        "projects",
        "progress",
        "card",
        "cards",
        "restart",
        "config",
        "mcp",
        "uninstall",
        "inbox",
        "feedback",
        "completions",
        "up",
        "mission",
        "crew",
        "worker",
        "pins",
        "skills",
        "schedules",
        "timer",
        "timers",
        "sandboxes",
    ] {
        let ran = page_of(&[name, "--help"])?;
        assert!(ran.status.success(), "{name}: {}", err(&ran));
        assert!(out(&ran).contains(&usage("")), "{name}: {}", out(&ran));
    }
    // why: completions are for the commands people type, and a hidden one that showed up there would not be hidden
    let completions = out(&page_of(&["completions", "bash"])?);
    for name in ["setup", "status", "captain", "mission", "crewmate"] {
        assert!(completions.contains(name), "bash completes `{name}`");
    }

    // why: `help` before a command, after it, and `--help` are three ways people ask for the same page
    let of_captain = out(&page_of(&["captain", "--help"])?);
    assert!(of_captain.contains(&usage("captain ")), "{of_captain}");
    assert_eq!(out(&page_of(&["help", "captain"])?), of_captain);
    assert_eq!(out(&page_of(&["captain", "help"])?), of_captain);
    let of_create = out(&page_of(&["captain", "create", "--help"])?);
    assert_eq!(out(&page_of(&["help", "captain", "create"])?), of_create);
    assert_eq!(out(&page_of(&["captain", "help", "create"])?), of_create);
    let unknown = page_of(&["help", "no-such-command"])?;
    assert_eq!(unknown.status.code(), Some(2));
    assert!(
        err(&unknown).contains("no-such-command"),
        "{}",
        err(&unknown)
    );
    Ok(())
}

#[test]
fn a_bare_helmroom_without_a_terminal_prints_the_help_and_asks_for_a_command() -> TestResult {
    let home = Home::new("bare")?;
    let bare = home.helmroom().output()?;
    assert_eq!(bare.status.code(), Some(2));
    assert!(bare.stdout.is_empty(), "{}", out(&bare));
    in_order(
        &err(&bare),
        &[
            usage("[OPTIONS] [COMMAND]\n").as_str(),
            "Get Started:",
            "  setup ",
            "More: demo, project, ",
            "'helmroom help --all' for everything.",
        ],
    );
    Ok(())
}

/// Every help page names the program by the file that was started, also the two pages that are printed before clap reads the arguments.
// why: on Windows that file is `helmroom.exe`, and tests that expected `helmroom` failed only there. A Unix program can be started under any name, so here the same is seen on every computer that runs the tests
#[cfg(unix)]
#[test]
fn every_help_page_names_the_program_by_the_file_that_was_started() -> TestResult {
    use std::os::unix::process::CommandExt;

    let home = Home::new("started-as")?;
    let page_of = |args: &[&str]| home.helmroom().arg0("bin/hr.exe").args(args).output();
    for args in [
        &["--help"][..],
        &["help"],
        &["help", "--all"],
        &["--help", "--all"],
    ] {
        let page = out(&page_of(args)?);
        assert!(
            page.contains("Usage: hr.exe [OPTIONS] [COMMAND]\n"),
            "{args:?}:\n{page}"
        );
    }
    let of_captain = out(&page_of(&["captain", "--help"])?);
    assert!(
        of_captain.contains("Usage: hr.exe captain "),
        "{of_captain}"
    );
    let bare = page_of(&[])?;
    assert_eq!(bare.status.code(), Some(2));
    assert!(
        err(&bare).contains("Usage: hr.exe [OPTIONS] [COMMAND]\n"),
        "{}",
        err(&bare)
    );
    Ok(())
}

#[test]
fn captain_and_mission_are_two_names_of_one_command() -> TestResult {
    let home = Home::new("captain")?;
    let page = |args: &[&str]| home.helmroom().args(args).output().map(|o| out(&o));
    let captain = page(&["captain", "--help"])?;
    assert!(captain.contains(&usage("captain ")), "{captain}");
    assert_eq!(captain, page(&["mission", "--help"])?);
    assert_eq!(
        page(&["captain", "create", "--help"])?,
        page(&["mission", "create", "--help"])?
    );

    let daemon = Daemon::start(r#"{"missions":[]}"#)?;
    let list = |name: &str| {
        home.helmroom()
            .args(["--url", &daemon.url, "--json", name, "list"])
            .output()
    };
    let (by_captain, by_mission) = (list("captain")?, list("mission")?);
    assert!(by_captain.status.success(), "{}", err(&by_captain));
    assert_eq!(out(&by_captain), out(&by_mission));
    let json: Value = serde_json::from_slice(&by_captain.stdout)?;
    assert_eq!(json["missions"], serde_json::json!([]));
    assert_eq!(
        daemon.asked(),
        ["GET /v1/missions", "GET /v1/missions"],
        "both names ask the daemon the same question"
    );
    Ok(())
}

/// The settings that a setup of `home` saves.
fn config_of(home: &Home) -> PathBuf {
    home.path.join("cfg").join("helmroom").join("config.toml")
}

#[test]
fn setup_with_an_address_saves_it_and_ends_on_where_helmroom_is() -> TestResult {
    let home = Home::new("setup")?;
    let daemon = Daemon::start(HEALTHY)?;
    let setup = home
        .helmroom()
        .args(["--url", &daemon.url, "setup"])
        .output()?;
    assert!(setup.status.success(), "{}", err(&setup));
    assert!(setup.stderr.is_empty(), "{}", err(&setup));
    let said = out(&setup);
    assert!(!said.contains('\x1b'), "no control codes: {said:?}");
    assert!(said.lines().count() <= 6, "{said}");
    in_order(
        &said,
        &[
            "Helmroom is set up and running.\n",
            "helmroom open\n",
            &daemon.url,
            &format!("{}/mcp\n", daemon.url),
            "helmroom captain create ",
            "helmroom setup ",
        ],
    );
    let saved = fs::read_to_string(config_of(&home))?;
    assert!(
        saved.contains(&format!("url = \"{}\"", daemon.url)),
        "{saved}"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(config_of(&home))?.permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "only its owner reads the settings");
    }
    let asked = daemon.asked();
    assert!(
        asked
            .iter()
            .all(|ask| ask.starts_with("GET ") || ask == "POST /mcp"),
        "the setup only looks at a Helmroom that runs: {asked:?}"
    );

    // why: the address that was saved is the one that every later command uses
    let status = home.helmroom().arg("status").output()?;
    assert_eq!(status.status.code(), Some(0), "{}", err(&status));
    let first = format!("Helmroom is running at {}\n", daemon.url);
    assert!(out(&status).contains(&first), "{}", out(&status));
    Ok(())
}

/// A pipe, a CI job, `NO_COLOR`, a dumb terminal, `--non-interactive`, `--json` and an option all mean that nobody answers a question.
#[test]
fn setup_never_draws_or_asks_where_nobody_can_answer() -> TestResult {
    let daemon = Daemon::start(HEALTHY)?;
    let ways: [(&[&str], &str); 6] = [
        (&["setup"], ""),
        (&["setup"], "CI"),
        (&["setup"], "NO_COLOR"),
        (&["setup", "--non-interactive"], ""),
        (&["setup", "--json"], ""),
        (&["setup", "--open-with", "terminal"], ""),
    ];
    for (args, name) in ways {
        let home = Home::new("plain")?;
        let mut cmd = home.helmroom();
        cmd.args(args).env("HELMROOM_URL", &daemon.url);
        if !name.is_empty() {
            cmd.env(name, "1");
        }
        let setup = cmd.output()?;
        assert!(setup.status.success(), "{args:?} {name}: {}", err(&setup));
        let said = out(&setup) + &err(&setup);
        assert!(!said.contains('\x1b'), "{args:?} {name}: {said:?}");
        assert!(said.contains(&daemon.url), "{args:?} {name}: {said}");
        assert!(config_of(&home).is_file(), "{args:?} {name}");
    }
    Ok(())
}

#[test]
fn setup_answers_scripts_in_json() -> TestResult {
    let home = Home::new("json")?;
    home.install("opencode")?;
    home.install("claude")?;
    home.write(".claude/.credentials.json", "{}")?;
    let folder = home.path.join("bin").canonicalize()?.display().to_string();
    // why: Windows writes a resolved path as `\\?\C:\code`, and the setup saves it as people write it
    let folder = folder.strip_prefix(r"\\?\").unwrap_or(&folder);
    let daemon = Daemon::start(HEALTHY)?;
    let setup = home
        .helmroom()
        .args(["--json", "--url", &daemon.url, "setup", "--project-dir"])
        .arg(folder)
        .output()?;
    assert!(setup.status.success(), "{}", err(&setup));
    let json: Value = serde_json::from_slice(&setup.stdout)?;
    assert_eq!(json["ok"], true);
    assert_eq!(json["url"], daemon.url.as_str());
    assert_eq!(json["mcp_url"], format!("{}/mcp", daemon.url));
    assert_eq!(json["helmroomd"]["version"], "1.0.99");
    assert_eq!(json["helmroomd"]["started"], false);
    assert_eq!(json["mcp_tools"], 1);
    assert_eq!(json["project_dir"], folder);
    assert_eq!(json["config_path"], config_of(&home).display().to_string());
    assert_eq!(json["next"][0], "helmroom open");
    let tools = json["tools"].as_array().cloned().unwrap_or_default();
    let of = |id: &str| tools.iter().find(|tool| tool["provider"] == id).cloned();
    let [claude, codex, opencode] = ["claude", "codex", "opencode"].map(of);
    assert_eq!(claude.unwrap_or_default()["status"], "ready");
    assert_eq!(codex.unwrap_or_default()["status"], "not_installed");
    let opencode = opencode.unwrap_or_default();
    assert_eq!(opencode["status"], "needs_sign_in");
    assert_eq!(opencode["sign_in_command"], "opencode auth login");
    Ok(())
}

#[test]
fn setup_names_the_option_that_is_missing_and_saves_nothing() -> TestResult {
    let daemon = Daemon::start(HEALTHY)?;
    let here = daemon.url.as_str();
    let cases: [(&[&str], &str, &str); 6] = [
        (&["--url", NOBODY, "setup"], "Unreachable", "--url"),
        (
            &["--url", "http://helm.example.com", "setup"],
            "only safe on this computer",
            "--url",
        ),
        (&["--url", "70000", "setup"], "65535", "--url"),
        (
            &["--url", here, "setup", "--project-dir", "/no/such/folder"],
            "There is no folder /no/such/folder",
            "--project-dir",
        ),
        (
            &["--url", here, "setup", "--open-with", "desktop"],
            "cannot open with desktop",
            "--open-with",
        ),
        (&["--url", "http://127.0.0.1:1", "setup"], "port 1", "--url"),
    ];
    for (args, why, option) in cases {
        // why: on macOS and Windows every program may listen on port 1
        if why == "port 1" && !cfg!(target_os = "linux") {
            continue;
        }
        let home = Home::new("missing")?;
        let setup = home.helmroom().args(args).output()?;
        assert_eq!(setup.status.code(), Some(1), "{args:?}: {}", out(&setup));
        assert!(setup.stdout.is_empty(), "{args:?}: {}", out(&setup));
        let said = err(&setup);
        let hint = said.split("\nhint: ").nth(1).unwrap_or_default();
        assert!(said.contains(why), "{args:?}: {said}");
        assert!(hint.contains(option), "{args:?}: {said}");
        assert!(!config_of(&home).exists(), "{args:?} saved something");
    }
    Ok(())
}

/// An address that somebody saved is never swapped for another one behind their back, even when it is down.
#[test]
fn setup_never_leaves_an_address_that_does_not_answer_for_another() -> TestResult {
    let home = Home::new("down")?;
    let before = format!("url = \"{NOBODY}\"\n");
    home.write("cfg/helmroom/config.toml", &before)?;
    let setup = home
        .helmroom()
        .args(["setup", "--non-interactive"])
        .output()?;
    assert_eq!(setup.status.code(), Some(1), "{}", out(&setup));
    let said = err(&setup);
    assert!(
        said.contains(NOBODY) && said.contains("Unreachable"),
        "{said}"
    );
    assert_eq!(fs::read_to_string(config_of(&home))?, before);

    let broken = Home::new("broken")?;
    broken.write("cfg/helmroom/config.toml", "this is [not toml")?;
    let setup = broken.helmroom().arg("setup").output()?;
    assert_eq!(setup.status.code(), Some(1), "{}", out(&setup));
    assert!(err(&setup).contains("cannot be read"), "{}", err(&setup));
    assert_eq!(
        fs::read_to_string(config_of(&broken))?,
        "this is [not toml",
        "a script does not replace a file that a person can still fix"
    );
    Ok(())
}

#[test]
fn setup_says_when_the_environment_overrides_what_it_saves() -> TestResult {
    let home = Home::new("override")?;
    let (saved, used) = (Daemon::start(HEALTHY)?, Daemon::start(HEALTHY)?);
    let setup = home
        .helmroom()
        .args(["--url", &saved.url, "setup"])
        .env("HELMROOM_URL", &used.url)
        .output()?;
    assert!(setup.status.success(), "{}", err(&setup));
    let said = out(&setup);
    assert!(said.contains("! HELMROOM_URL "), "{said}");
    assert!(said.lines().count() <= 6, "{said}");
    Ok(())
}

#[test]
fn setup_keeps_a_token_in_a_private_file_and_never_prints_it() -> TestResult {
    let home = Home::new("token")?;
    let word = "not-a-real-word-for-tests";
    let daemon = Daemon::start(HEALTHY)?;
    let mut setup = home
        .helmroom()
        .args(["--url", &daemon.url, "--token-stdin", "setup"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = setup.stdin.take() {
        writeln!(stdin, "{word}")?;
    }
    let setup = setup.wait_with_output()?;
    assert!(setup.status.success(), "{}", err(&setup));
    let shown = out(&home.helmroom().args(["config", "show"]).output()?);
    let config = fs::read_to_string(config_of(&home))?;
    for text in [&out(&setup), &err(&setup), &shown, &config] {
        assert!(!text.contains(word), "{text}");
    }
    let file = home.path.join("cfg").join("helmroom").join("token");
    assert_eq!(fs::read_to_string(&file)?.trim(), word);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&file)?.permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "only its owner reads the token");
    }
    Ok(())
}

#[test]
fn setup_adds_helmroom_to_the_ai_clients_that_are_named() -> TestResult {
    let home = Home::new("connect")?;
    home.write(
        ".cursor/mcp.json",
        r#"{"mcpServers":{"other":{"url":"x"}}}"#,
    )?;
    let daemon = Daemon::start(HEALTHY)?;
    // why: there is no codex in this home, so that one cannot work, and the others still do
    let setup = home
        .helmroom()
        .args(["--url", &daemon.url, "setup", "--connect", "cursor,codex"])
        .output()?;
    assert_eq!(setup.status.code(), Some(1), "{}", out(&setup));
    assert!(err(&setup).starts_with("Codex: "), "{}", err(&setup));
    let by_hand = format!("codex mcp add helmroom --url {}/mcp\n", daemon.url);
    assert!(out(&setup).contains(&by_hand), "{}", out(&setup));
    let cursor: Value = serde_json::from_slice(&fs::read(home.path.join(".cursor/mcp.json"))?)?;
    assert_eq!(cursor["mcpServers"]["other"]["url"], "x");
    let added = &cursor["mcpServers"]["helmroom"]["url"];
    assert_eq!(added, &format!("{}/mcp", daemon.url));
    Ok(())
}

#[test]
fn setup_help_lists_every_answer_a_script_can_give() -> TestResult {
    let home = Home::new("setup-help")?;
    let page = out(&home.helmroom().args(["setup", "--help"]).output()?);
    in_order(&page, &[usage("setup [OPTIONS]\n").as_str(), "Options:"]);
    for option in [
        "--non-interactive\n",
        "--url <URL>",
        "--project-dir <FOLDER>",
        "--open-with <desktop|browser|terminal>",
        "--connect <CLIENTS>",
        "--json",
    ] {
        assert!(page.contains(option), "no {option} in:\n{page}");
    }
    for inner in ["--installed-version", "--path-hint"] {
        assert!(!page.contains(inner), "{inner} is for the installer");
    }
    Ok(())
}

/// Whether a Helmroom that is in use may answer at the usual address of this computer.
// why: these tests look at the usual address, and none may ask or judge a Helmroom that somebody works with
fn is_usual_address_taken() -> bool {
    std::net::TcpStream::connect(("127.0.0.1", 7710)).is_ok()
}

#[test]
fn status_and_doctor_say_that_nothing_is_set_up_and_name_no_dead_address() -> TestResult {
    if is_usual_address_taken() {
        return Ok(());
    }
    let home = Home::new("new")?;
    let status = home.helmroom().arg("status").output()?;
    assert_eq!(status.status.code(), Some(1));
    assert_eq!(
        out(&status),
        "Helmroom is not set up yet. Run: helmroom setup\n"
    );
    let doctor = home.helmroom().arg("doctor").output()?;
    assert_eq!(doctor.status.code(), Some(1));
    assert!(
        err(&doctor).contains("Helmroom is not set up yet. Run: helmroom setup\n"),
        "{}",
        err(&doctor)
    );
    let as_json = home.helmroom().args(["status", "--json"]).output()?;
    let json: Value = serde_json::from_slice(&as_json.stdout)?;
    assert_eq!(json["status"], "not_set_up");
    assert_eq!(json["url"], Value::Null);
    for said in [out(&status), err(&doctor), out(&as_json)] {
        assert!(!said.contains("127.0.0.1"), "{said}");
    }
    Ok(())
}

#[test]
fn status_and_doctor_never_call_a_stopped_helmroom_ready() -> TestResult {
    let home = Home::new("stopped")?;
    let free = TcpListener::bind("127.0.0.1:0")?.local_addr()?;
    home.write(
        "cfg/helmroom/config.toml",
        &format!("url = \"http://{free}\"\n"),
    )?;
    let status = home.helmroom().arg("status").output()?;
    assert_eq!(status.status.code(), Some(1));
    let said = out(&status);
    assert!(
        said.contains("Helmroom is stopped. Start it with: helmroom open\n"),
        "{said}"
    );
    assert!(
        !said.contains("running") && !said.contains("ready"),
        "{said}"
    );
    let doctor = home.helmroom().arg("doctor").output()?;
    assert_eq!(doctor.status.code(), Some(1));
    assert!(
        err(&doctor).contains("hint: Start it with `helmroom open`"),
        "{}",
        err(&doctor)
    );
    let as_json = home.helmroom().args(["status", "--json"]).output()?;
    let json: Value = serde_json::from_slice(&as_json.stdout)?;
    assert_eq!(json["status"], "stopped");
    assert_eq!(json["daemon_version"], Value::Null);
    Ok(())
}

#[test]
fn hello_without_a_terminal_says_who_is_on_board_in_plain_text() -> TestResult {
    let home = Home::new("hello")?;
    home.install("claude")?;
    home.install("agy")?;
    let hello = home.helmroom().arg("hello").output()?;
    assert!(hello.status.success(), "{}", err(&hello));
    assert_eq!(
        out(&hello),
        "☸ Captain Nova has a crew of 2.\n🟧 Claude  🟦 Gemini\nAll in one chat with Helmroom.\nhelmroom.dev · Powered by AgentOSS\n"
    );
    let quiet = home
        .helmroom()
        .arg("hello")
        .env("NO_COLOR", "1")
        .env("TERM", "dumb")
        .output()?;
    assert_eq!(out(&quiet), out(&hello));

    let json: Value =
        serde_json::from_slice(&home.helmroom().args(["hello", "--json"]).output()?.stdout)?;
    assert_eq!(json["image"], Value::Null);
    assert!(
        json["text"]
            .as_str()
            .is_some_and(|text| text.contains("Powered by AgentOSS")),
        "{json}"
    );

    let alone = Home::new("hello-alone")?;
    let example = alone.helmroom().arg("hello").output()?;
    assert!(example.status.success());
    assert!(
        out(&example).contains("An example crew:\n"),
        "{}",
        out(&example)
    );
    Ok(())
}

fn checksum(data: &[u8]) -> u32 {
    !data.iter().fold(u32::MAX, |sum, byte| {
        (0..8).fold(sum ^ u32::from(*byte), |sum, _| {
            sum >> 1 ^ (0xEDB8_8320 * (sum & 1))
        })
    })
}

fn number(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .fold(0, |sum, byte| sum << 8 | usize::from(*byte))
}

/// The parts of a PNG picture by name, each with a checksum that was found right.
fn png_parts(data: &[u8]) -> Vec<(String, Vec<u8>)> {
    assert_eq!(
        &data[..8],
        b"\x89PNG\r\n\x1a\n",
        "the file begins like a PNG"
    );
    let (mut at, mut parts) = (8, Vec::new());
    while at < data.len() {
        let size = number(&data[at..at + 4]);
        let named = &data[at + 4..at + 8 + size];
        assert_eq!(
            number(&data[at + 8 + size..at + 12 + size]),
            usize::try_from(checksum(named)).unwrap_or(0),
            "the checksum of a part"
        );
        parts.push((
            String::from_utf8_lossy(&named[..4]).into_owned(),
            named[4..].to_vec(),
        ));
        at += 12 + size;
    }
    parts
}

#[test]
fn hello_saves_the_card_as_a_picture_that_holds_nothing_private() -> TestResult {
    let home = Home::new("picture")?;
    home.install("claude")?;
    home.install("codex")?;
    let file = home.path.join("card.png");
    let saved = home
        .helmroom()
        .args(["hello", "--save"])
        .arg(&file)
        .output()?;
    assert!(saved.status.success(), "{}", err(&saved));
    assert_eq!(out(&saved), "Saved ~/card.png\n");

    let data = fs::read(&file)?;
    let parts = png_parts(&data);
    let names: Vec<&str> = parts.iter().map(|(name, _)| name.as_str()).collect();
    // why: a picture made of these three parts has pixels and nothing else: no text, no date, no name of a program or a folder
    assert_eq!(names, ["IHDR", "IDAT", "IEND"]);
    let header = &parts[0].1;
    assert_eq!((number(&header[..4]), number(&header[4..8])), (1200, 630));
    assert_eq!(
        &header[8..],
        [8, 2, 0, 0, 0],
        "8 bits of red, green and blue"
    );
    let pixels = miniz_oxide::inflate::decompress_to_vec_zlib(&parts[1].1)
        .map_err(|err| format!("the picture does not unpack: {err:?}"))?;
    assert_eq!(pixels.len(), 630 * (1 + 1200 * 3), "every row is there");
    let home_text = home.path.display().to_string();
    assert!(
        !data
            .windows(home_text.len())
            .any(|part| part == home_text.as_bytes()),
        "the picture does not name the home folder"
    );

    // why: the same crew gives the same picture, so a card can be compared and cached
    let again = home.path.join("again.png");
    let json: Value = serde_json::from_slice(
        &home
            .helmroom()
            .args(["hello", "--json", "--save"])
            .arg(&again)
            .output()?
            .stdout,
    )?;
    assert_eq!(json["image"], again.display().to_string().as_str());
    assert_eq!(fs::read(&again)?, data);

    let nowhere = home
        .helmroom()
        .args(["hello", "--save"])
        .arg(home.path.join("no-such-folder").join("card.png"))
        .output()?;
    assert_eq!(nowhere.status.code(), Some(2));
    assert!(
        err(&nowhere).starts_with("error [E_INVALID_INPUT]: The card could not be saved to "),
        "{}",
        err(&nowhere)
    );
    Ok(())
}
