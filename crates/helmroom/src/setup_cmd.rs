//! `helmroom setup`: a guided first minute. It shows what is ready on this computer, starts the product with one key, and ends on what is true here now and the commands for tomorrow.
//!
//! A person at a terminal moves between three views (`setup_tui`). Enter alone takes the first choice at every step, Esc goes one step back, and leaving early changes nothing. Where single keys cannot be read, a numbered question takes their place. Everybody else (a pipe, a CI job, `NO_COLOR`, `TERM=dumb`) gets the same facts as plain text, and nothing waits for a key. A script or an agent names what to start with `--run`.

use std::fmt::Write as _;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};

use helmroom_core::error::{CaptainError, ErrorCode};
use helmroom_core::provider::ProviderPlan;
use helmroom_core::security::{is_explicit_loopback_host, validate_cli_url};
use serde_json::json;

use crate::moment;
use crate::open_cmd::{
    clean_current_exe_path, default_open_listen, has_desktop_app, resolve_helmroomd_binary,
    running_daemon_version,
};
use crate::scan::{self, Readiness, Tool};

/// Text columns of a view. With its margin a view is as wide as the first-install card, so a window that showed the card also has room for the setup.
pub(crate) const WIDE: usize = 74;
/// Rows a view has for what it says. The longest view, the ready check after an install with no tool found, takes them all.
// why: only the Unix screen draws views of a fixed height, so elsewhere this is compiled for the tests alone
#[cfg(any(unix, test))]
pub(crate) const BODY: usize = 17;

#[derive(Debug, Clone)]
pub(crate) struct SetupOptions {
    /// The daemon that was asked for with `--url` or `HELMROOM_URL`, passed on to the commands this screen starts.
    pub url: Option<String>,
    pub token_file: Option<PathBuf>,
    pub is_from_install: bool,
    pub is_json: bool,
    /// What to start without asking: the answer to the one question of the setup, given as an option.
    pub run: Option<Action>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Daemon {
    Running(String),
    /// Installed on this computer, and not running.
    Stopped,
    /// No `helmroomd` on this computer.
    Missing,
    /// On another computer, and it does not answer. Nothing here can start it.
    Unreachable,
}

/// What was found on this computer.
#[derive(Debug, Clone)]
pub(crate) struct Report {
    pub tools: Vec<Tool>,
    pub daemon: Daemon,
    pub url: String,
    pub has_desktop: bool,
    /// The folder of the CLI, while `PATH` does not list it.
    pub off_path: Option<String>,
}

impl Report {
    /// How this computer calls the CLI: by its name, or by its full path while its folder is not on `PATH`.
    pub fn program(&self) -> String {
        match &self.off_path {
            Some(folder) => format!("{folder}{}helmroom", std::path::MAIN_SEPARATOR),
            None => "helmroom".to_string(),
        }
    }

    /// The sentence every way out of the setup ends on.
    pub fn farewell(&self) -> String {
        format!(
            "Run '{} open' anytime to launch your command room.",
            self.program()
        )
    }

    fn json(&self) -> serde_json::Value {
        let tools: Vec<_> = self
            .tools
            .iter()
            .map(|tool| {
                json!({
                    "provider": tool.plan.id(),
                    "name": tool.plan.display_name(),
                    "program": tool.plan.binary_name(),
                    "path": tool.program.as_ref().map(|path| path.display().to_string()),
                    "installed": tool.program.is_some(),
                    "signed_in": tool.is_signed_in,
                    "status": match tool.readiness() {
                        Readiness::Ready => "ready",
                        Readiness::NeedsSignIn => "needs_sign_in",
                        Readiness::Missing => "not_installed",
                    },
                    "sign_in_command": scan::sign_in_command(tool.plan),
                    "install_command": tool.plan.install_hint(),
                })
            })
            .collect();
        let (status, version) = match &self.daemon {
            Daemon::Running(version) => ("running", Some(version.as_str())),
            Daemon::Stopped => ("stopped", None),
            Daemon::Missing => ("not_installed", None),
            Daemon::Unreachable => ("unreachable", None),
        };
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "on_path": self.off_path.is_none(),
            "tools": tools,
            "helmroomd": { "status": status, "version": version, "url": self.url },
            "desktop_app": { "installed": self.has_desktop },
            "next": ENTRIES
                .iter()
                .filter(|entry| !entry.command.is_empty())
                .map(|entry| format!("helmroom {}", entry.command.join(" ")))
                .collect::<Vec<_>>(),
        })
    }
}

/// The folder of this program, if `PATH` does not list it.
fn folder_off_path() -> Option<String> {
    let exe = clean_current_exe_path(&std::env::current_exe().ok()?);
    let folder = exe.parent()?;
    let real = folder.canonicalize().ok();
    let is_same =
        |other: &Path| other == folder || (real.is_some() && other.canonicalize().ok() == real);
    let is_listed = std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|listed| is_same(&listed)));
    (!is_listed).then(|| moment::in_home(folder))
}

/// A name or a number that came from outside, safe to print: no control codes, and not longer than a line can take.
fn shown(text: &str) -> String {
    text.chars()
        .map(|ch| if ch.is_control() { '?' } else { ch })
        .take(WIDE)
        .collect()
}

async fn look(url: &str) -> Report {
    let is_here = url::Url::parse(url)
        .ok()
        .is_some_and(|url| url.host_str().is_some_and(is_explicit_loopback_host));
    let daemon = match running_daemon_version(url).await {
        Some(version) => Daemon::Running(shown(&version)),
        None if !is_here => Daemon::Unreachable,
        None if resolve_helmroomd_binary().is_some() => Daemon::Stopped,
        None => Daemon::Missing,
    };
    Report {
        tools: scan::tools_here(),
        daemon,
        url: url.to_string(),
        has_desktop: has_desktop_app(),
        off_path: folder_off_path(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ink {
    Plain,
    Bold,
    Dim,
    Wheel,
    Good,
    Warn,
}

impl Ink {
    const fn code(self) -> &'static str {
        match self {
            Self::Plain => "",
            Self::Bold => "1",
            Self::Dim => "2",
            Self::Wheel => "1;38;5;202",
            Self::Good => "32",
            Self::Warn => "33",
        }
    }
}

/// One line of a view, as pieces of text that each have one colour.
// why: a line is cut to the width of a view and padded by its letters, which a string with colour codes in it cannot be
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Line(Vec<(Ink, String)>);

impl Line {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn of(ink: Ink, text: impl Into<String>) -> Self {
        Self::new().add(ink, text)
    }

    #[must_use]
    pub fn add(mut self, ink: Ink, text: impl Into<String>) -> Self {
        self.0.push((ink, text.into()));
        self
    }

    #[cfg(unix)]
    #[must_use]
    pub fn then(mut self, mut more: Self) -> Self {
        self.0.append(&mut more.0);
        self
    }

    pub fn wide(&self) -> usize {
        self.0.iter().map(|(_, text)| text.chars().count()).sum()
    }

    /// The line as text of at most `room` letters, with colour codes only if `is_colored`.
    pub fn render(&self, is_colored: bool, room: usize) -> String {
        let is_cut = self.wide() > room;
        let mut left = if is_cut { room.saturating_sub(1) } else { room };
        let mut out = String::new();
        for (ink, text) in &self.0 {
            let part: String = text.chars().take(left).collect();
            left -= part.chars().count();
            if part.is_empty() {
                continue;
            }
            if is_colored && *ink != Ink::Plain {
                let _ = write!(out, "\x1b[{}m{part}\x1b[0m", ink.code());
            } else {
                out.push_str(&part);
            }
        }
        if is_cut && room > 0 {
            out.push('…');
        }
        out
    }
}

/// What the launcher starts. The first three are also the values of `--run`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum Action {
    Open,
    Demo,
    Doctor,
    // why: without a terminal the guide prints the cheat sheet anyway, so there is nothing to ask for
    #[value(skip)]
    Sheet,
}

pub(crate) struct Entry {
    pub action: Action,
    pub title: &'static str,
    /// What follows `helmroom` to do it. Empty for what the setup shows itself.
    pub command: &'static [&'static str],
    pub about: &'static str,
}

pub(crate) const ENTRIES: [Entry; 4] = [
    Entry {
        action: Action::Open,
        title: "Open Helmroom now",
        command: &["open"],
        about: "Starts helmroomd and opens the desktop app or the web console.",
    },
    Entry {
        action: Action::Demo,
        title: "Run a 5-second live demo",
        command: &["demo", "--once"],
        about: "A simulated Captain and 3 crewmates. No API keys, nothing saved.",
    },
    Entry {
        action: Action::Doctor,
        title: "Run a health check",
        command: &["doctor"],
        about: "Checks the daemon and every AI provider connection.",
    },
    Entry {
        action: Action::Sheet,
        title: "Show the CLI cheat sheet",
        command: &[],
        about: "The everyday commands on one screen.",
    },
];

/// The everyday commands, as what follows `helmroom`, each with a few words where the command does not say it all.
// why: `M` stands for a Captain's id. A test runs every line through the argument parser, so the sheet cannot name a command that does not exist
pub(crate) const SHEET: [(&str, &str); 8] = [
    ("open", "open your command room"),
    (
        "captain create --title \"Docs\" --goal \"Write the API guide\"",
        "",
    ),
    ("captain list", "your Captains and their ids"),
    (
        "crewmate spawn --mission M --title Scout --prompt \"Map the API\"",
        "",
    ),
    ("chat send --mission M \"How is it going?\"", ""),
    ("workspace list --mission M", "files the crew shares"),
    ("sandbox list --mission M", "its MicroVM sandboxes"),
    ("update", "install the newest signed release"),
];

fn mark(ink: Ink, sign: &str, name: &str) -> Line {
    Line::of(ink, format!("  {sign} ")).add(
        if ink == Ink::Dim {
            Ink::Dim
        } else {
            Ink::Plain
        },
        format!("{name:<12} "),
    )
}

fn tool_line(tool: &Tool) -> Line {
    let name = tool.plan.display_name();
    match tool.readiness() {
        Readiness::Ready => mark(Ink::Good, "✓", name).add(Ink::Plain, "ready"),
        Readiness::NeedsSignIn => mark(Ink::Warn, "○", name).add(
            Ink::Plain,
            format!(
                "installed — sign in with `{}`",
                scan::sign_in_command(tool.plan)
            ),
        ),
        Readiness::Missing => mark(Ink::Dim, "·", name).add(Ink::Dim, "not installed"),
    }
}

fn count(tools: &[Tool], readiness: Readiness) -> usize {
    tools.iter().filter(|t| t.readiness() == readiness).count()
}

fn summary(tools: &[Tool]) -> Vec<Line> {
    let ready = count(tools, Readiness::Ready);
    let waiting = count(tools, Readiness::NeedsSignIn);
    let text = match (ready, waiting) {
        (0, 0) => {
            return vec![
                Line::of(
                    Ink::Plain,
                    "No AI coding tool found yet. Add one to give a Captain a crew:",
                ),
                Line::of(
                    Ink::Bold,
                    format!("  {}", ProviderPlan::Claude.install_hint()),
                )
                .add(Ink::Dim, "   (Claude Code)"),
            ];
        }
        (0, 1) => "Sign in to it, and it can join a Captain's crew.".to_string(),
        (0, _) => "Sign in to one of them, and it can join a Captain's crew.".to_string(),
        (1, 0) => "1 tool is ready. A Captain can put it to work right away.".to_string(),
        (n, 0) => format!("{n} tools are ready. One Captain can run them all in one chat."),
        (1, w) => format!("1 tool is ready, {w} more after a sign-in."),
        (n, w) => format!("{n} tools are ready, {w} more after a sign-in."),
    };
    vec![Line::of(Ink::Plain, text)]
}

/// The first view: the tools on this computer, and the parts of Helmroom.
pub(crate) fn ready_lines(report: &Report, is_from_install: bool) -> Vec<Line> {
    let version = env!("CARGO_PKG_VERSION");
    let mut lines = Vec::new();
    if is_from_install {
        lines.push(
            Line::of(Ink::Good, "✓ ").add(Ink::Plain, format!("helmroom {version} is installed. ")),
        );
        lines.push(Line::new());
    }
    lines.push(Line::of(Ink::Bold, "AI coding tools on this computer"));
    lines.extend(report.tools.iter().map(tool_line));
    lines.push(Line::new());
    lines.push(Line::of(Ink::Bold, "Helmroom"));
    lines.push(match &report.off_path {
        None => {
            mark(Ink::Good, "✓", "helmroom").add(Ink::Plain, format!("{version}, on your PATH"))
        }
        Some(folder) => mark(Ink::Warn, "○", "helmroom")
            .add(Ink::Plain, format!("{version} — add {folder} to your PATH")),
    });
    lines.push(match &report.daemon {
        Daemon::Running(running) => mark(Ink::Good, "✓", "helmroomd")
            .add(Ink::Plain, format!("running, {running} at {}", report.url)),
        Daemon::Stopped => mark(Ink::Warn, "○", "helmroomd").add(
            Ink::Plain,
            "installed, not running — `helmroom open` starts it",
        ),
        Daemon::Missing => mark(Ink::Dim, "·", "helmroomd").add(
            Ink::Dim,
            "not found next to helmroom — run the installer again",
        ),
        Daemon::Unreachable => mark(Ink::Warn, "○", "helmroomd")
            .add(Ink::Plain, format!("no answer from {}", report.url)),
    });
    lines.push(if report.has_desktop {
        mark(Ink::Good, "✓", "desktop app").add(Ink::Plain, "installed")
    } else {
        mark(Ink::Dim, "·", "desktop app")
            .add(Ink::Dim, "not installed — Helmroom opens in your browser")
    });
    lines.push(Line::new());
    lines.extend(summary(&report.tools));
    lines
}

/// The second view: what one key starts. `chosen` is the entry the arrow keys are on.
pub(crate) fn launch_lines(chosen: Option<usize>) -> Vec<Line> {
    let mut lines = vec![Line::of(Ink::Bold, "What next?")];
    for (i, entry) in ENTRIES.iter().enumerate() {
        let is_chosen = chosen == Some(i);
        let pointer = if is_chosen { "▸ " } else { "  " };
        let title = format!("{}  {:<28}", i + 1, entry.title);
        let mut line = Line::of(Ink::Wheel, pointer)
            .add(if is_chosen { Ink::Bold } else { Ink::Plain }, title);
        if !entry.command.is_empty() {
            line = line.add(Ink::Dim, format!("helmroom {}", entry.command.join(" ")));
        }
        lines.push(Line::new());
        lines.push(line);
        lines.push(Line::of(Ink::Dim, format!("     {}", entry.about)));
    }
    lines
}

/// The third view: the commands for every day.
pub(crate) fn sheet_lines() -> Vec<Line> {
    let mut lines = vec![Line::of(Ink::Bold, "Everyday commands")];
    for (command, note) in SHEET {
        let command = format!("  helmroom {command}");
        lines.push(if note.is_empty() {
            Line::of(Ink::Plain, command)
        } else {
            Line::of(Ink::Plain, format!("{command:<40}")).add(Ink::Dim, note)
        });
    }
    lines.push(Line::new());
    lines.push(Line::of(
        Ink::Dim,
        "M is a Captain's id from `helmroom captain list`, such as m-1a2b3c4d5e.",
    ));
    lines.push(Line::of(
        Ink::Dim,
        "Add --help to any command for its options, or --json for scripts.",
    ));
    lines
}

/// The lines as text, one below the other, with colour codes only if `is_colored`.
fn rendered(lines: &[Line], is_colored: bool) -> String {
    let mut text = String::new();
    for line in lines {
        let line = line.render(is_colored, usize::MAX);
        let _ = writeln!(text, "{}", line.trim_end());
    }
    text
}

fn text_of(lines: &[Line]) -> String {
    rendered(lines, false)
}

/// The commands for the day after, as what follows `helmroom`, each with what it gives.
// why: a test runs each through the argument parser, so the setup cannot end on a command that does not exist
pub(crate) const TOMORROW: [(&str, &str); 3] = [
    ("open", "your command room, in the app or the browser"),
    ("setup", "this check again, after a sign-in or a new tool"),
    ("update", "the newest signed release, and what is new"),
];

fn fact(ink: Ink, sign: &str, text: impl Into<String>) -> Line {
    let rest = if ink == Ink::Dim {
        Ink::Dim
    } else {
        Ink::Plain
    };
    Line::of(ink, format!("{sign} ")).add(rest, text)
}

/// The names as a sentence begins with them: `Claude is`, `Claude and Codex are`, `Claude, Codex and Gemini are`.
fn named(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => format!("{one} is"),
        [first @ .., last] => format!("{} and {last} are", first.join(", ")),
    }
}

/// What is true on this computer right now, in a few lines: the daemon, and the tools a Captain can put to work.
// why: the setup ends on these, so its last words are about the person's own computer, and not that a setup is over
pub(crate) fn result_lines(report: &Report) -> Vec<Line> {
    let program = report.program();
    let mut lines = vec![match &report.daemon {
        Daemon::Running(version) => fact(
            Ink::Good,
            "✓",
            format!("helmroomd {version} is running at {}", report.url),
        ),
        Daemon::Stopped => fact(
            Ink::Warn,
            "○",
            format!("helmroomd is installed, not running — `{program} open` starts it"),
        ),
        Daemon::Missing => fact(
            Ink::Dim,
            "·",
            "helmroomd was not found next to helmroom — run the installer again",
        ),
        Daemon::Unreachable => fact(
            Ink::Warn,
            "○",
            format!("no answer from helmroomd at {}", report.url),
        ),
    }];
    let with = |readiness| {
        report
            .tools
            .iter()
            .filter(move |tool| tool.readiness() == readiness)
    };
    let ready: Vec<&str> = with(Readiness::Ready)
        .map(|tool| tool.plan.display_name())
        .collect();
    if !ready.is_empty() {
        let text = format!("{} ready to join a crew", named(&ready));
        lines.push(fact(Ink::Good, "✓", text));
    }
    for tool in with(Readiness::NeedsSignIn) {
        let (name, sign_in) = (tool.plan.display_name(), scan::sign_in_command(tool.plan));
        lines.push(fact(
            Ink::Warn,
            "○",
            format!("{name} joins after `{sign_in}`"),
        ));
    }
    if ready.is_empty() && with(Readiness::NeedsSignIn).next().is_none() {
        let add = ProviderPlan::Claude.install_hint();
        lines.push(fact(
            Ink::Dim,
            "·",
            format!("no AI coding tool yet — add one with `{add}`"),
        ));
    }
    if let Some(folder) = &report.off_path {
        lines.push(fact(
            Ink::Warn,
            "○",
            format!("add {folder} to your PATH to type just `helmroom`"),
        ));
    }
    lines
}

/// The two or three commands a person needs the day after, each with what it gives them, and the farewell.
pub(crate) fn tomorrow_lines(report: &Report) -> Vec<Line> {
    let program = report.program();
    let commands = TOMORROW.map(|(command, gives)| (format!("{program} {command}"), gives));
    let wide = commands.iter().map(|(command, _)| command.chars().count());
    let wide = wide.max().unwrap_or(0);
    let mut lines = vec![Line::of(Ink::Bold, "Tomorrow")];
    for (command, gives) in commands {
        lines.push(Line::of(Ink::Plain, format!("  {command:<wide$}  ")).add(Ink::Dim, gives));
    }
    lines.push(Line::new());
    lines.push(Line::of(Ink::Plain, report.farewell()));
    lines
}

/// What the setup ends on, whichever way a person leaves it: what is true on this computer now, and the commands for tomorrow.
pub(crate) fn closing_lines(report: &Report) -> Vec<Line> {
    let mut lines = result_lines(report);
    lines.push(Line::new());
    lines.append(&mut tomorrow_lines(report));
    lines
}

/// Everything the setup knows, as plain text: for a pipe, a CI job, `NO_COLOR` and `TERM=dumb`.
pub(crate) fn plain_guide(report: &Report, is_from_install: bool) -> String {
    let mut text = format!("helmroom setup {}\n\n", env!("CARGO_PKG_VERSION"));
    text.push_str(&text_of(&ready_lines(report, is_from_install)));
    text.push('\n');
    text.push_str(&text_of(&launch_lines(None)));
    // why: a script or an agent cannot press a key, so the guide names the option that answers the question
    let _ = write!(
        text,
        "\nNothing is asked and nothing is started here. To start one, name it:\n  {} setup --run open     (or --run demo, --run doctor)\n\n",
        report.program()
    );
    text.push_str(&text_of(&sheet_lines()));
    text.push('\n');
    text.push_str(&text_of(&tomorrow_lines(report)));
    text
}

/// Why `action` cannot do anything useful right now, and what to do first.
pub(crate) fn why_not(action: Action, report: &Report) -> Option<(String, String)> {
    match (action, &report.daemon) {
        (Action::Doctor, Daemon::Running(_)) => None,
        (Action::Doctor, Daemon::Unreachable) => Some((
            format!(
                "No answer from {}, so nothing can be checked yet.",
                report.url
            ),
            "Start helmroomd on that computer, or check the address and the network.".to_string(),
        )),
        (Action::Doctor, _) => Some((
            format!(
                "helmroomd is not running at {}, so nothing can be checked yet.",
                report.url
            ),
            format!(
                "Open Helmroom first with `{0} open`, then run `{0} doctor`.",
                report.program()
            ),
        )),
        _ => None,
    }
}

/// `helmroom <args>` as a program of its own, asking the daemon this setup looks at.
fn command_for(opts: &SetupOptions, args: &[&str]) -> io::Result<Command> {
    let exe = clean_current_exe_path(&std::env::current_exe()?);
    let mut command = Command::new(exe);
    if let Some(url) = &opts.url {
        command.args(["--url", url]);
    }
    if let Some(file) = &opts.token_file {
        command.arg("--token-file").arg(file);
    }
    command.args(args);
    Ok(command)
}

/// What a program ended with, as the number this one can end with.
fn code_of(status: ExitStatus) -> u8 {
    // why: a program that a signal stopped has no number, and it did not end well
    status
        .code()
        .map_or(1, |code| u8::try_from(code).unwrap_or(1))
}

/// Runs `helmroom <args>` in this terminal, and returns what it ended with.
// why: the setup starts the very command it names, so what a person sees here is what the command does when they type it later
pub(crate) fn run(opts: &SetupOptions, args: &[&str]) -> io::Result<u8> {
    Ok(code_of(command_for(opts, args)?.status()?))
}

/// Starts `action` and says whether the setup is over with it.
pub(crate) fn start(action: Action, opts: &SetupOptions, report: &Report) -> io::Result<bool> {
    let Some(entry) = ENTRIES.iter().find(|entry| entry.action == action) else {
        return Ok(false);
    };
    if entry.command.is_empty() {
        print!("\n{}", text_of(&sheet_lines()));
        return Ok(false);
    }
    if let Some((why, first)) = why_not(action, report) {
        println!("{why}\n{first}");
        return Ok(false);
    }
    // why: seeing the command once is how a person learns to type it the next time
    println!("$ {} {}", report.program(), entry.command.join(" "));
    let is_well = run(opts, entry.command)? == 0;
    // why: once Helmroom is open the person is in the product, and the setup has done its work
    Ok(is_well && action == Action::Open)
}

/// `helmroom setup --run <what>`: the ready check, the command, and what is true afterwards, with no question in between. Returns what the command ended with.
// why: a script or an agent has no terminal to press keys in, so the one answer the setup asks for comes as an option
async fn run_unasked(
    action: Action,
    opts: &SetupOptions,
    report: Report,
) -> Result<u8, CaptainError> {
    let entry = ENTRIES
        .iter()
        .find(|entry| entry.action == action && !entry.command.is_empty());
    let Some(entry) = entry else {
        return Ok(0);
    };
    if let Some((why, first)) = why_not(action, &report) {
        return Err(CaptainError::new(
            ErrorCode::ProviderUnavailable,
            why,
            first,
        ));
    }
    let said = entry.command.join(" ");
    let could_not_run = |err: &io::Error| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("`helmroom {said}` could not be started: {err}"),
            "Check that Helmroom is still installed, then run that command by hand.",
        )
    };
    if opts.is_json {
        // why: a script reads one JSON document, so the command gives its answer as JSON too and the setup puts it into its own
        let output = command_for(opts, &[&["--json"], entry.command].concat())
            .and_then(|mut command| {
                command
                    .stdin(Stdio::null())
                    .stderr(Stdio::inherit())
                    .output()
            })
            .map_err(|err| could_not_run(&err))?;
        let code = code_of(output.status);
        let answer = serde_json::from_slice::<serde_json::Value>(&output.stdout)
            .unwrap_or_else(|_| json!(String::from_utf8_lossy(&output.stdout).trim()));
        let mut json = look(&report.url).await.json();
        if let Some(fields) = json.as_object_mut() {
            fields.insert(
                "ran".to_string(),
                json!({ "command": format!("helmroom {said}"), "exit_code": code, "output": answer }),
            );
        }
        crate::emit_json(&json)?;
        return Ok(code);
    }
    println!(
        "helmroom setup {}\n\n{}\n$ {} {said}",
        env!("CARGO_PKG_VERSION"),
        text_of(&ready_lines(&report, opts.is_from_install)),
        report.program()
    );
    let code = run(opts, entry.command).map_err(|err| could_not_run(&err))?;
    let after = look(&report.url).await;
    print!("\n{}", text_of(&closing_lines(&after)));
    Ok(code)
}

fn is_set(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|value| !value.is_empty())
}

/// Whether somebody can answer a question here.
fn is_person_here() -> bool {
    let is_dumb = match std::env::var("TERM") {
        Ok(term) if !term.is_empty() => term == "dumb",
        // why: a Unix terminal always names itself, and a Windows console never does
        _ => !cfg!(windows),
    };
    io::stdin().is_terminal()
        && io::stdout().is_terminal()
        && !is_set("NO_COLOR")
        && !is_set("CI")
        && !is_dumb
}

/// The setup for a terminal that cannot show the views: the same facts, and a numbered question.
// why: Windows reads whole lines only, and a small window has no room for a view
async fn ask(opts: &SetupOptions, mut report: Report) -> io::Result<()> {
    print!(
        "helmroom setup {}\n\n{}",
        env!("CARGO_PKG_VERSION"),
        text_of(&ready_lines(&report, opts.is_from_install)),
    );
    let mut is_listed = false;
    loop {
        if !is_listed {
            print!("\n{}", text_of(&launch_lines(None)));
            is_listed = true;
        }
        // why: Enter alone takes the first choice, so a person gets through without reading the numbers
        print!("\nType 1, 2, 3 or 4 and Enter. Enter alone is 1, q leaves: ");
        io::stdout().flush()?;
        let mut answer = String::new();
        if io::stdin().read_line(&mut answer)? == 0 {
            println!();
            break;
        }
        let entry = match answer.trim() {
            "q" | "Q" | "quit" | "exit" => break,
            "" | "1" => 0,
            "2" => 1,
            "3" => 2,
            "4" => 3,
            // why: here Esc arrives with the Enter that follows it. It goes back to the list, as it goes back a view on the screen with single keys
            "\x1b" | "b" | "back" => {
                is_listed = false;
                continue;
            }
            _ => continue,
        };
        if start(ENTRIES[entry].action, opts, &report)? {
            break;
        }
        report = look(&report.url).await;
    }
    let after = look(&report.url).await;
    print!("\n{}", text_of(&closing_lines(&after)));
    Ok(())
}

/// Whether this terminal can show the views: it gives single keys, draws colours and symbols, and is large enough.
fn can_show_views() -> bool {
    cfg!(unix) && moment::can_play()
}

#[cfg(not(unix))]
async fn show(opts: &SetupOptions, report: Report) -> io::Result<()> {
    ask(opts, report).await
}

#[cfg(unix)]
async fn show(opts: &SetupOptions, mut report: Report) -> io::Result<()> {
    use crate::setup_tui::{Screen, Step, wait_for_key, watch};

    let mut screen = Screen::default();
    let is_open = loop {
        match watch(&mut screen, &report, opts.is_from_install)? {
            Step::Quit => break false,
            Step::Stay => {}
            Step::Run(action) => {
                if start(action, opts, &report)? {
                    break true;
                }
                report = look(&report.url).await;
                if !wait_for_key()? {
                    break false;
                }
            }
        }
    };
    let after = look(&report.url).await;
    // why: the views are gone from the screen by now. What `helmroom open` printed is not, and a line keeps it apart from the ending
    let gap = if is_open { "\n" } else { "" };
    print!("{gap}{}", rendered(&closing_lines(&after), true));
    Ok(())
}

/// Runs the setup and returns what the program ends with: 0, or what the command named with `--run` ended with.
pub(crate) async fn handle_setup(opts: &SetupOptions) -> Result<u8, CaptainError> {
    let url = match opts.url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => validate_cli_url(raw)?
            .as_str()
            .trim_end_matches('/')
            .to_string(),
        None => format!("http://{}", default_open_listen()),
    };
    let report = look(&url).await;
    if let Some(action) = opts.run {
        return run_unasked(action, opts, report).await;
    }
    if opts.is_json {
        crate::emit_json(&report.json())?;
        return Ok(0);
    }
    let shown = if !is_person_here() {
        print!("{}", plain_guide(&report, opts.is_from_install));
        io::stdout().flush()
    } else if can_show_views() {
        show(opts, report).await
    } else {
        ask(opts, report).await
    };
    shown.map(|()| 0).map_err(|err| could_not_show(&err))
}

fn could_not_show(err: &io::Error) -> CaptainError {
    CaptainError::new(
        ErrorCode::Internal,
        format!("The setup could not use this terminal: {err}"),
        "Run `helmroom setup | cat` for the same guide as plain text.",
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use clap::Parser;

    use super::*;

    pub(crate) fn report(daemon: Daemon, ready: usize, waiting: usize) -> Report {
        let tools = scan::tools(&[], None, &|_| None)
            .into_iter()
            .enumerate()
            .map(|(i, tool)| Tool {
                program: (i < ready + waiting).then(|| PathBuf::from(tool.plan.binary_name())),
                is_signed_in: i < ready,
                ..tool
            })
            .collect();
        Report {
            tools,
            daemon,
            url: "http://127.0.0.1:7710".to_string(),
            has_desktop: false,
            off_path: None,
        }
    }

    #[test]
    fn the_plain_guide_says_what_was_found_and_has_no_control_codes() {
        let guide = plain_guide(&report(Daemon::Stopped, 2, 1), false);
        for text in [
            "AI coding tools on this computer",
            "  ✓ Claude       ready",
            "  ✓ Codex        ready",
            "  ○ Gemini       installed — sign in with `agy login`",
            "  · Grok         not installed",
            "  ✓ helmroom     ",
            "  ○ helmroomd    installed, not running — `helmroom open` starts it",
            "  · desktop app  not installed — Helmroom opens in your browser",
            "2 tools are ready, 1 more after a sign-in.",
            "  1  Open Helmroom now           helmroom open",
            "  2  Run a 5-second live demo    helmroom demo --once",
            "  3  Run a health check          helmroom doctor",
            "  4  Show the CLI cheat sheet\n",
            "Everyday commands",
            "  helmroom captain create --title \"Docs\" --goal \"Write the API guide\"",
            "  helmroom update                       install the newest signed release",
            "Nothing is asked and nothing is started here. To start one, name it:\n  helmroom setup --run open     (or --run demo, --run doctor)\n",
        ] {
            assert!(guide.contains(text), "`{text}` in:\n{guide}");
        }
        assert!(!guide.contains('\x1b'), "{guide:?}");
        assert!(
            guide.ends_with(
                "\nTomorrow\n  helmroom open    your command room, in the app or the browser\n  helmroom setup   this check again, after a sign-in or a new tool\n  helmroom update  the newest signed release, and what is new\n\nRun 'helmroom open' anytime to launch your command room.\n"
            ),
            "{guide}"
        );
        assert!(
            guide.lines().all(|line| line == line.trim_end()),
            "{guide:?}"
        );
    }

    #[test]
    fn every_view_fits_the_width_of_the_card() {
        let full = report(Daemon::Running("1.3.0".into()), 6, 0);
        let empty = Report {
            off_path: Some("~/.local/bin".into()),
            ..report(Daemon::Missing, 0, 0)
        };
        for lines in [
            ready_lines(&full, true),
            ready_lines(&empty, true),
            ready_lines(&report(Daemon::Stopped, 0, 6), false),
            launch_lines(Some(0)),
            sheet_lines(),
        ] {
            for line in &lines {
                assert!(line.wide() <= WIDE, "{} wide: {line:?}", line.wide());
            }
            assert!(lines.len() <= BODY, "{} rows", lines.len());
        }
    }

    #[test]
    fn the_summary_counts_what_is_ready_and_calls_nothing_ready_that_is_not() {
        let say =
            |ready, waiting| text_of(&summary(&report(Daemon::Stopped, ready, waiting).tools));
        assert!(say(0, 0).contains("No AI coding tool found yet"));
        assert!(say(0, 0).contains("npm i -g @anthropic-ai/claude-code"));
        assert_eq!(
            say(0, 1),
            "Sign in to it, and it can join a Captain's crew.\n"
        );
        assert!(say(0, 3).starts_with("Sign in to one of them"));
        assert!(say(1, 0).starts_with("1 tool is ready."));
        assert!(say(4, 0).starts_with("4 tools are ready."));
        assert_eq!(say(1, 2), "1 tool is ready, 2 more after a sign-in.\n");
    }

    #[test]
    fn a_line_is_cut_by_its_letters_and_coloured_only_when_asked() {
        let line = Line::of(Ink::Good, "✓ ").add(Ink::Plain, "ready and waiting");
        assert_eq!(line.wide(), 19);
        assert_eq!(line.render(false, 80), "✓ ready and waiting");
        assert_eq!(line.render(false, 9), "✓ ready …");
        assert_eq!(line.render(true, 80), "\x1b[32m✓ \x1b[0mready and waiting");
        assert_eq!(line.render(true, 2), "\x1b[32m✓\x1b[0m…");
        assert_eq!(Line::new().render(true, 10), "");
    }

    #[test]
    fn the_cheat_sheet_names_only_commands_that_parse() {
        for (command, _) in SHEET {
            let line = format!("helmroom {}", command.replace(" M", " m-1"));
            let words = split_like_a_shell(&line);
            let parsed = crate::Cli::try_parse_from(&words);
            assert!(
                parsed.is_ok(),
                "{line}: {:?}",
                parsed.err().map(|e| e.to_string())
            );
        }
        for entry in ENTRIES.iter().filter(|entry| !entry.command.is_empty()) {
            let words = [&["helmroom"], entry.command].concat();
            assert!(crate::Cli::try_parse_from(words).is_ok(), "{}", entry.title);
        }
    }

    /// Splits at spaces, keeping what stands in double quotes together.
    fn split_like_a_shell(line: &str) -> Vec<String> {
        let mut words = vec![String::new()];
        let mut is_quoted = false;
        for ch in line.chars() {
            match ch {
                '"' => is_quoted = !is_quoted,
                ' ' if !is_quoted => words.push(String::new()),
                _ => {
                    if let Some(word) = words.last_mut() {
                        word.push(ch);
                    }
                }
            }
        }
        words
    }

    #[test]
    fn a_daemon_on_another_computer_that_does_not_answer_is_not_called_startable() {
        let away = Report {
            url: "https://helm.example.com".to_string(),
            ..report(Daemon::Unreachable, 1, 0)
        };
        let said = text_of(&ready_lines(&away, false));
        assert!(
            said.contains("  ○ helmroomd    no answer from https://helm.example.com\n"),
            "{said}"
        );
        assert!(!said.contains("starts it"), "{said}");
        assert_eq!(away.json()["helmroomd"]["status"], "unreachable");
        let (why, first) = why_not(Action::Doctor, &away).unwrap_or_default();
        assert_eq!(
            why,
            "No answer from https://helm.example.com, so nothing can be checked yet."
        );
        assert!(
            first.starts_with("Start helmroomd on that computer"),
            "{first}"
        );
        assert_eq!(
            text_of(&result_lines(&away)),
            "○ no answer from helmroomd at https://helm.example.com\n✓ Claude is ready to join a crew\n"
        );
    }

    #[test]
    fn a_health_check_without_a_daemon_says_so_instead_of_failing() {
        let down = report(Daemon::Stopped, 1, 0);
        let (why, first) = why_not(Action::Doctor, &down).unwrap_or_default();
        assert_eq!(
            why,
            "helmroomd is not running at http://127.0.0.1:7710, so nothing can be checked yet."
        );
        // why: this is the hint of the error that `--run doctor` ends with, so it has to name what to run first
        assert_eq!(
            first,
            "Open Helmroom first with `helmroom open`, then run `helmroom doctor`."
        );
        assert!(
            why_not(
                Action::Doctor,
                &report(Daemon::Running("1.3.0".into()), 1, 0)
            )
            .is_none()
        );
        assert!(why_not(Action::Open, &down).is_none());
        assert!(why_not(Action::Demo, &down).is_none());
    }

    #[test]
    fn a_program_off_the_path_is_named_in_full_and_what_comes_from_outside_is_made_printable() {
        let away = Report {
            off_path: Some("~/.local/bin".into()),
            ..report(Daemon::Stopped, 0, 0)
        };
        // why: on Windows a program is named with a backslash after its folder
        assert_eq!(
            away.farewell(),
            format!(
                "Run '~/.local/bin{}helmroom open' anytime to launch your command room.",
                std::path::MAIN_SEPARATOR
            )
        );
        assert!(text_of(&ready_lines(&away, false)).contains("add ~/.local/bin to your PATH"));
        assert_eq!(shown("1.3.0\x1b[2J\n"), "1.3.0?[2J?");
        assert_eq!(shown(&"x".repeat(500)).len(), WIDE);
    }

    #[test]
    fn the_setup_ends_on_what_is_true_on_this_computer_and_the_commands_for_tomorrow() {
        let said = |report: &Report| text_of(&closing_lines(report));
        assert_eq!(
            said(&report(Daemon::Running("1.3.0".into()), 2, 1)),
            "✓ helmroomd 1.3.0 is running at http://127.0.0.1:7710\n✓ Claude and Codex are ready to join a crew\n○ Gemini joins after `agy login`\n\nTomorrow\n  helmroom open    your command room, in the app or the browser\n  helmroom setup   this check again, after a sign-in or a new tool\n  helmroom update  the newest signed release, and what is new\n\nRun 'helmroom open' anytime to launch your command room.\n"
        );
        let nothing = Report {
            off_path: Some("~/.local/bin".into()),
            ..report(Daemon::Missing, 0, 0)
        };
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(
            said(&nothing),
            format!(
                "· helmroomd was not found next to helmroom — run the installer again\n· no AI coding tool yet — add one with `npm i -g @anthropic-ai/claude-code`\n○ add ~/.local/bin to your PATH to type just `helmroom`\n\nTomorrow\n  ~/.local/bin{sep}helmroom open    your command room, in the app or the browser\n  ~/.local/bin{sep}helmroom setup   this check again, after a sign-in or a new tool\n  ~/.local/bin{sep}helmroom update  the newest signed release, and what is new\n\nRun '~/.local/bin{sep}helmroom open' anytime to launch your command room.\n"
            )
        );
        let lines =
            |ready, waiting| text_of(&result_lines(&report(Daemon::Stopped, ready, waiting)));
        assert_eq!(
            lines(1, 0),
            "○ helmroomd is installed, not running — `helmroom open` starts it\n✓ Claude is ready to join a crew\n"
        );
        assert!(
            lines(4, 0).ends_with("✓ Claude, Codex, Gemini and Grok are ready to join a crew\n"),
            "{}",
            lines(4, 0)
        );
        assert!(
            lines(0, 2).ends_with(
                "starts it\n○ Claude joins after `claude auth login`\n○ Codex joins after `codex login`\n"
            ),
            "nothing is called ready that is not: {}",
            lines(0, 2)
        );

        // why: every tool waiting for a sign-in, and the program off the PATH, is the most there is to say, and it still fits a terminal of 80 columns
        let most = Report {
            off_path: Some("~/.local/bin".into()),
            ..report(Daemon::Stopped, 0, 6)
        };
        for line in said(&most).lines() {
            assert!(line.chars().count() < 80, "{line}");
        }
        let coloured = rendered(&closing_lines(&most), true);
        assert!(coloured.contains("\x1b[33m○ \x1b[0m"), "{coloured:?}");
        assert!(!said(&most).contains('\x1b'));
    }

    #[test]
    fn the_commands_for_tomorrow_and_the_values_of_run_are_real() {
        use clap::ValueEnum;

        for (command, _) in TOMORROW {
            let parsed = crate::Cli::try_parse_from(["helmroom", command]);
            assert!(parsed.is_ok(), "helmroom {command}");
        }
        // why: `--run` takes the entries of the launcher that start a command, by the name of that command
        let values: Vec<String> = Action::value_variants()
            .iter()
            .filter_map(Action::to_possible_value)
            .map(|value| value.get_name().to_string())
            .collect();
        assert_eq!(values, ["open", "demo", "doctor"]);
        for (value, action) in values.iter().zip(Action::value_variants()) {
            let entry = ENTRIES.iter().find(|entry| entry.action == *action);
            assert_eq!(
                entry.map(|entry| entry.command.first()),
                Some(Some(&value.as_str()))
            );
            let parsed = crate::Cli::try_parse_from(["helmroom", "setup", "--run", value]);
            assert!(
                matches!(
                    parsed.map(|cli| cli.command),
                    Ok(Some(crate::Commands::Setup { run: Some(run), .. })) if run == *action
                ),
                "--run {value}"
            );
        }
        assert!(crate::Cli::try_parse_from(["helmroom", "setup", "--run", "sheet"]).is_err());

        // why: the help of `setup` names the values where the option stands. That list is written by hand, so it is held against the real one
        let cmd = <crate::Cli as clap::CommandFactory>::command();
        let shown = cmd
            .find_subcommand("setup")
            .and_then(|setup| setup.get_arguments().find(|arg| arg.get_id() == "run"))
            .and_then(|arg| arg.get_value_names())
            .and_then(|names| names.first())
            .map(ToString::to_string);
        assert_eq!(shown, Some(values.join("|")));
    }

    #[test]
    fn the_json_report_lists_every_tool_with_its_state() {
        let json = report(Daemon::Running("1.3.0".into()), 1, 1).json();
        assert_eq!(json["tools"].as_array().map(Vec::len), Some(6));
        assert_eq!(json["tools"][0]["provider"], "claude");
        assert_eq!(json["tools"][0]["status"], "ready");
        assert_eq!(json["tools"][1]["status"], "needs_sign_in");
        assert_eq!(json["tools"][1]["sign_in_command"], "codex login");
        assert_eq!(json["tools"][2]["status"], "not_installed");
        assert_eq!(json["helmroomd"]["status"], "running");
        assert_eq!(json["helmroomd"]["version"], "1.3.0");
        assert_eq!(json["desktop_app"]["installed"], false);
        assert_eq!(
            json["next"],
            json!(["helmroom open", "helmroom demo --once", "helmroom doctor"])
        );
    }
}
