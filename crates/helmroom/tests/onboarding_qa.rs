#![forbid(unsafe_code)]
//! The first minute with Helmroom, run as the real program without a terminal: the grouped help, the card as text and as a picture, and the guided setup as a plain guide.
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
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// An address on this computer where nothing listens.
const NOBODY: &str = "http://127.0.0.1:1";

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
                while !request.windows(4).any(|end| end == b"\r\n\r\n") {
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

#[test]
fn help_lists_the_commands_in_groups_and_the_pruned_ones_still_run() -> TestResult {
    let home = Home::new("help")?;
    let help = home.helmroom().arg("--help").output()?;
    assert!(help.status.success(), "{}", err(&help));
    let page = out(&help);
    in_order(
        &page,
        &[
            "Usage: helmroom [OPTIONS] [COMMAND]",
            "Get Started:",
            "  open (up) ",
            "  setup ",
            "  hello ",
            "  demo ",
            "  doctor ",
            "  update ",
            "Command Room:",
            "  captain (mission) ",
            "  crewmate (crew) ",
            "  chat ",
            "  workspace ",
            "  project (projects) ",
            "Knowledge, Timers & Sandboxes:",
            "  pin (pins) ",
            "  skill (skills) ",
            "  schedule (schedules) ",
            "  sandbox (sandboxes) ",
            "Plans & Models:",
            "  providers ",
            "  models ",
            "  usage ",
            "System:",
            "  restart ",
            "  config ",
            "  mcp ",
            "  uninstall ",
            "Options:",
            "Run 'helmroom <cmd> --help' for details.",
            "Examples:",
        ],
    );
    assert!(
        !page.contains('\x1b'),
        "piped help has no control codes: {page:?}"
    );
    assert!(!page.contains("Commands:"), "{page}");
    for pruned in ["  inbox ", "  feedback ", "  completions "] {
        assert!(!page.contains(pruned), "`{pruned}` in:\n{page}");
    }
    assert_eq!(out(&home.helmroom().arg("-h").output()?), page);

    for still_runs in [
        &["inbox", "--help"][..],
        &["feedback", "--help"],
        &["completions", "bash"],
    ] {
        let ran = home.helmroom().args(still_runs).output()?;
        assert!(ran.status.success(), "{still_runs:?}: {}", err(&ran));
        assert!(!ran.stdout.is_empty(), "{still_runs:?}");
    }
    // why: completions are for the commands people type, and a hidden one that showed up there would not be hidden
    let completions = out(&home.helmroom().args(["completions", "bash"]).output()?);
    for name in ["setup", "hello", "captain", "mission", "crewmate"] {
        assert!(completions.contains(name), "bash completes `{name}`");
    }
    Ok(())
}

#[test]
fn a_bare_helmroom_without_a_terminal_prints_the_grouped_help_and_asks_for_a_command() -> TestResult
{
    let home = Home::new("bare")?;
    let bare = home.helmroom().output()?;
    assert_eq!(bare.status.code(), Some(2));
    assert!(bare.stdout.is_empty(), "{}", out(&bare));
    in_order(
        &err(&bare),
        &["Usage: helmroom", "Get Started:", "  open (up) ", "System:"],
    );
    Ok(())
}

#[test]
fn captain_and_mission_are_two_names_of_one_command() -> TestResult {
    let home = Home::new("captain")?;
    let page = |args: &[&str]| home.helmroom().args(args).output().map(|o| out(&o));
    let captain = page(&["captain", "--help"])?;
    assert!(captain.contains("Usage: helmroom captain"), "{captain}");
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

#[test]
fn setup_without_a_terminal_is_a_plain_guide_to_what_is_on_this_computer() -> TestResult {
    let home = Home::new("setup")?;
    home.install("claude")?;
    home.install("codex")?;
    home.write(".claude/.credentials.json", "{}")?;

    let setup = home.helmroom().args(["--url", NOBODY, "setup"]).output()?;
    assert!(setup.status.success(), "{}", err(&setup));
    assert!(setup.stderr.is_empty(), "{}", err(&setup));
    let guide = out(&setup);
    assert!(
        !guide.contains('\x1b'),
        "the plain guide has no control codes: {guide:?}"
    );
    in_order(
        &guide,
        &[
            "helmroom setup ",
            "AI coding tools on this computer\n",
            "  ✓ Claude       ready\n",
            "  ○ Codex        installed — sign in with `codex login`\n",
            "  · Gemini       not installed\n",
            "  · Grok         not installed\n",
            "  · OpenCode     not installed\n",
            "  · OpenRouter   not installed\n",
            "Helmroom\n",
            "helmroom     ",
            "  ○ helmroomd    installed, not running — `helmroom open` starts it\n",
            "desktop app  ",
            "1 tool is ready, 1 more after a sign-in.\n",
            "What next?\n",
            "  1  Open Helmroom now           helmroom open\n",
            "  2  Run a 5-second live demo    helmroom demo --once\n",
            "  3  Run a health check          helmroom doctor\n",
            "  4  Show the CLI cheat sheet\n",
            "Everyday commands\n",
            "  helmroom open ",
            "  helmroom captain create ",
            "  helmroom crewmate spawn ",
            "  helmroom chat send ",
            "  helmroom workspace list ",
            "  helmroom sandbox list ",
            "  helmroom update ",
        ],
    );
    assert!(
        guide.ends_with("open' anytime to launch your command room.\n"),
        "{guide}"
    );

    // why: a terminal that asks for no colour, or a CI job, gets the same guide, and an installer that hands over gets one more line
    let same = home
        .helmroom()
        .args(["--url", NOBODY, "setup"])
        .env("NO_COLOR", "1")
        .env("CI", "true")
        .env("TERM", "dumb")
        .output()?;
    assert_eq!(out(&same), guide);
    let after_install = home
        .helmroom()
        .args(["--url", NOBODY, "setup", "--from-install"])
        .output()?;
    assert!(after_install.status.success());
    assert!(
        out(&after_install).contains(" is installed."),
        "{}",
        out(&after_install)
    );
    assert!(!guide.contains(" is installed."), "{guide}");
    Ok(())
}

#[test]
fn setup_finds_nothing_in_an_empty_home_and_still_shows_the_way() -> TestResult {
    let home = Home::new("empty")?;
    // why: a config file that cannot be read must not stand between a person and the first screen
    home.write("cfg/helmroom/config.toml", "this is [not toml")?;
    let setup = home.helmroom().args(["--url", NOBODY, "setup"]).output()?;
    assert!(setup.status.success(), "{}", err(&setup));
    let guide = out(&setup);
    in_order(
        &guide,
        &[
            "  · Claude       not installed\n",
            "  · OpenRouter   not installed\n",
            "No AI coding tool found yet. Add one to give a Captain a crew:\n",
            "  npm i -g @anthropic-ai/claude-code",
            "What next?\n",
        ],
    );
    assert!(
        !guide.contains('✓') && !guide.contains("ready\n"),
        "nothing is called ready that is not: {guide}"
    );
    Ok(())
}

#[test]
fn setup_sees_a_running_daemon_and_answers_scripts_in_json() -> TestResult {
    let home = Home::new("running")?;
    home.install("opencode")?;
    let daemon = Daemon::start(r#"{"ok":true,"version":"1.0.99"}"#)?;

    let setup = home
        .helmroom()
        .args(["--url", &daemon.url, "setup"])
        .output()?;
    assert!(setup.status.success(), "{}", err(&setup));
    let line = format!("  ✓ helmroomd    running, 1.0.99 at {}\n", daemon.url);
    assert!(out(&setup).contains(&line), "{}", out(&setup));
    assert_eq!(
        daemon.asked(),
        ["GET /healthz"],
        "one question, and nothing changed"
    );

    // why: HELMROOM_URL names the daemon for every command, so it does for the setup
    let by_env = home
        .helmroom()
        .args(["--json", "setup"])
        .env("HELMROOM_URL", &daemon.url)
        .output()?;
    assert!(by_env.status.success(), "{}", err(&by_env));
    let json: Value = serde_json::from_slice(&by_env.stdout)?;
    assert_eq!(json["helmroomd"]["status"], "running");
    assert_eq!(json["helmroomd"]["version"], "1.0.99");
    assert_eq!(json["helmroomd"]["url"], daemon.url.as_str());
    let tools = json["tools"].as_array().cloned().unwrap_or_default();
    let names: Vec<_> = tools.iter().map(|tool| tool["provider"].clone()).collect();
    assert_eq!(
        names,
        [
            "claude",
            "codex",
            "gemini",
            "grok",
            "opencode",
            "openrouter"
        ]
    );
    assert_eq!(tools[4]["status"], "needs_sign_in");
    assert_eq!(tools[4]["sign_in_command"], "opencode auth login");
    assert_eq!(tools[0]["status"], "not_installed");
    assert_eq!(
        json["next"],
        serde_json::json!(["helmroom open", "helmroom demo --once", "helmroom doctor"])
    );

    let remote = home
        .helmroom()
        .args(["--url", "http://helm.example.com", "setup"])
        .output()?;
    assert_eq!(
        remote.status.code(),
        Some(2),
        "plain http off this computer is refused"
    );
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

    // why: the installer says when it began, and the card may only claim a time it can know
    let began = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() - 1_500;
    let timed = home
        .helmroom()
        .args(["hello", "--installed-at", &began.to_string()])
        .output()?;
    assert_eq!(timed.status.code(), Some(0));
    let said = out(&timed);
    let took = said
        .split_once(" Installed in ")
        .and_then(|(_, rest)| rest.split_once(" seconds."))
        .and_then(|(seconds, _)| seconds.parse::<f32>().ok());
    assert!(took.is_some_and(|took| took >= 1.5), "{said}");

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
