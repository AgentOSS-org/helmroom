//! `helmroom setup`: looks at what is on this computer, saves the settings, starts Helmroom and checks that it answers.
//!
//! A person at a terminal reviews everything on one screen first (`setup_tui`). Everybody else (a pipe, a CI job, `NO_COLOR`, `TERM=dumb`, `--non-interactive`, `--json`, or any setting given as a flag) gets the same steps with no question and no control codes, and an error that names the flag where something is missing.

use std::cell::RefCell;
use std::fs;
use std::io::{self, IsTerminal, Write as _};
use std::path::{Path, PathBuf};

use helmroom_core::error::{CaptainError, ErrorCode};
use helmroom_core::platform::user_home_dir;
use helmroom_core::security::validate_cli_url;
use serde_json::{Value, json};

use crate::config::{
    ClientConfig, OpenWith, config_path, default_url, is_same_url, load_saved_config, save_config,
    save_token, saved_config_path, saved_token,
};
use crate::connect::Client;
use crate::moment::in_home;
use crate::open_cmd::{LaunchOutcome, Windows, clean_current_exe_path, ensure_daemon};
use crate::room::{self, Found};
use crate::scan::{self, Readiness, Tool};
use crate::status_cmd::tools_line;
use crate::tui::{Ink, Line};

/// What to type for a first Captain, as what follows `helmroom`.
// why: a test runs it through the argument parser, so the setup cannot end on a command that does not exist
pub(crate) const FIRST_CAPTAIN: &str =
    "captain create --title \"Docs\" --goal \"Write the API guide\"";

#[derive(Debug, Clone, Default)]
pub(crate) struct SetupOptions {
    /// The address given with `--url`.
    pub url: Option<String>,
    pub token: Option<Token>,
    pub project_dir: Option<String>,
    pub open_with: Option<OpenWith>,
    pub connect: Vec<Client>,
    pub is_non_interactive: bool,
    pub is_json: bool,
    /// The version the installer put here a moment ago, after it checked the signature.
    pub installed_version: Option<String>,
    /// The folder of this program, while `PATH` does not list it.
    pub path_hint: Option<String>,
}

/// An access token, and where it comes from.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Token {
    /// From `HELMROOM_TOKEN`. It stays there and is not saved.
    Env(String),
    /// From this file, which the settings name.
    File(String, PathBuf),
    /// Typed or piped in here, and saved to a private file.
    New(String),
}

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Token(•••)")
    }
}

impl Token {
    pub fn value(&self) -> &str {
        match self {
            Self::Env(value) | Self::File(value, _) | Self::New(value) => value,
        }
    }
}

// Addresses -------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Origin {
    /// `--url`, or typed in the setup.
    Typed,
    Env,
    File,
    EnvAndFile,
    /// It already runs on this computer.
    Local,
    /// A new one on this computer.
    New,
}

#[derive(Debug, Clone)]
pub(crate) struct Candidate {
    pub origin: Origin,
    pub url: String,
    pub token: Option<Token>,
    pub found: Found,
}

pub(crate) fn plural(count: usize) -> &'static str {
    if count == 1 { "" } else { "s" }
}

/// `3 Captains`
pub(crate) fn captains(count: usize) -> String {
    match count {
        0 => "no Captains yet".to_string(),
        n => format!("{n} Captain{}", plural(n)),
    }
}

impl Candidate {
    async fn look(origin: Origin, url: String, token: Option<Token>) -> Self {
        let found = room::look(&url, token.as_ref().map(Token::value)).await;
        Self {
            origin,
            url,
            token,
            found,
        }
    }

    pub async fn look_again(&self) -> Found {
        room::look(&self.url, self.token.as_ref().map(Token::value)).await
    }

    pub fn origin(&self) -> &'static str {
        match self.origin {
            Origin::Typed => "Your address",
            Origin::Env => "From HELMROOM_URL",
            Origin::File => "From config.toml",
            Origin::EnvAndFile => "HELMROOM_URL, config.toml",
            Origin::Local => "Running on this computer",
            Origin::New => "New on this computer",
        }
    }

    fn is_configured(&self) -> bool {
        matches!(
            self.origin,
            Origin::Typed | Origin::Env | Origin::File | Origin::EnvAndFile
        )
    }

    pub fn is_locked(&self) -> bool {
        matches!(&self.found, Found::Running(room) if room.is_locked())
    }

    /// Why this one cannot be used now.
    pub fn problem(&self) -> Option<String> {
        match &self.found {
            Found::Down(why) => Some(format!("Unreachable: {why}")),
            Found::Running(room) if room.is_locked() => Some(match self.token {
                Some(_) => "It refused the access token".to_string(),
                None => "It asks for an access token".to_string(),
            }),
            Found::Running(_) | Found::Startable => None,
        }
    }

    /// What is there, in a few words after the address.
    pub fn contents(&self) -> String {
        match &self.found {
            Found::Running(room) => match room.captains {
                Some(count) => format!("running · {}", captains(count)),
                None => "running".to_string(),
            },
            Found::Startable => "starts when you continue".to_string(),
            Found::Down(_) => "unreachable".to_string(),
        }
    }
}

/// The address to start with. One that somebody configured is never replaced, even when it is down.
pub(crate) fn preselect(candidates: &[Candidate]) -> usize {
    let find = |fits: &dyn Fn(&Candidate) -> bool| candidates.iter().position(fits);
    find(&|c| c.is_configured())
        .or_else(|| find(&|c| c.problem().is_none()))
        .unwrap_or(0)
}

/// Reads an address as people type it: a whole URL, `localhost:7800`, or a port of this computer.
pub(crate) fn check_address(raw: &str) -> Result<String, String> {
    let text = raw.trim();
    if text.is_empty() {
        return Err("Type an address, such as http://127.0.0.1:7710".to_string());
    }
    let url = if text.chars().all(|c| c.is_ascii_digit()) {
        match text.parse::<u16>() {
            Ok(port) if port > 0 => format!("http://127.0.0.1:{port}"),
            _ => return Err("A port is a number from 1 to 65535".to_string()),
        }
    } else if text.contains("://") {
        text.to_string()
    } else if room::is_here(&format!("http://{text}")) {
        format!("http://{text}")
    } else {
        return Err("Start the address of another computer with https://".to_string());
    };
    let parsed = url::Url::parse(&url)
        .map_err(|_| "This address is not complete; it needs at least https://host".to_string())?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(
            "An address cannot hold a password. Leave it out; setup asks for a token if it needs one."
                .to_string(),
        );
    }
    match validate_cli_url(&url) {
        Ok(url) => Ok(url.as_str().trim_end_matches('/').to_string()),
        Err(err) if err.code == ErrorCode::TransportInsecure => {
            Err("http:// is only safe on this computer. Use https:// for another one.".to_string())
        }
        Err(err) => Err(format!("{} {}", err.message, err.hint)),
    }
}

/// Reads a folder as people type it. Empty means none.
pub(crate) fn check_folder(raw: &str, is_here: bool) -> Result<Option<PathBuf>, String> {
    let text = raw.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let path = match (text.strip_prefix('~'), user_home_dir()) {
        (Some(rest), Some(home))
            if is_here && (rest.is_empty() || rest.starts_with(['/', '\\'])) =>
        {
            home.join(rest.trim_start_matches(['/', '\\']))
        }
        _ => PathBuf::from(text),
    };
    if !is_here {
        // why: the folder is on the computer of that Helmroom, where nothing here can look for it
        return if text.starts_with('/') || path.is_absolute() {
            Ok(Some(path))
        } else {
            Err("Type the whole path, as it is on the computer of that Helmroom".to_string())
        };
    }
    let path = path
        .canonicalize()
        .ok()
        .filter(|path| path.is_dir())
        .ok_or_else(|| format!("There is no folder {text} on this computer"))?;
    // why: Windows writes a resolved path as `\\?\C:\code`, which most programs do not take
    let shown = path.display().to_string();
    Ok(Some(match shown.strip_prefix(r"\\?\") {
        Some(plain) if !plain.starts_with("UNC") => PathBuf::from(plain),
        _ => path,
    }))
}

/// The project that this terminal is in: the nearest folder with a `.git`, below the home folder.
fn project_here() -> Option<PathBuf> {
    let here = std::env::current_dir().ok()?;
    let home = user_home_dir();
    here.ancestors()
        .take_while(|folder| Some(*folder) != home.as_deref())
        .find(|folder| folder.join(".git").exists())
        .map(Path::to_path_buf)
}

// Plan ------------------------------------------------------------------------

/// Everything that was found, and everything that somebody chose.
#[derive(Debug, Default)]
pub(crate) struct Plan {
    pub env_url: Option<String>,
    pub given_url: Option<String>,
    pub given_token: Option<Token>,
    pub saved: Option<ClientConfig>,
    /// Why the config file there is cannot be read.
    pub broken: Option<String>,
    pub candidates: Vec<Candidate>,
    pub chosen: usize,
    /// The usual port, where another program made setup pick the next one.
    pub busy_port: Option<u16>,
    pub tools: Vec<Tool>,
    pub clients: Vec<Client>,
    pub windows: Option<Windows>,
    /// The project folder this terminal is in, offered on the first setup.
    pub project_here: Option<PathBuf>,
    /// Only what somebody chose in this setup. The rest is what was saved or found.
    pub project_dir: Option<Option<PathBuf>>,
    pub open_with: Option<OpenWith>,
}

/// The steps of applying, with what each one says.
#[derive(Debug, Default)]
pub(crate) struct Steps {
    pub now: usize,
    pub details: [String; 3],
    /// Whether the settings are in the file by now.
    pub is_saved: bool,
}

pub(crate) const STEPS: [&str; 3] = ["Settings file", "Helmroom daemon", "Command room"];

impl Steps {
    fn say(&mut self, text: impl Into<String>) {
        self.details[self.now.min(2)] = text.into();
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Applied {
    pub config: ClientConfig,
    pub path: PathBuf,
    pub version: String,
    /// Whether this setup started it.
    pub is_new: bool,
    pub captains: usize,
    pub mcp_tools: usize,
    /// Whether AI clients can use it without a token.
    pub is_open: bool,
}

impl Applied {
    pub fn url(&self) -> &str {
        &self.config.url
    }

    pub fn mcp(&self) -> String {
        room::mcp_url(&self.config.url)
    }
}

impl Plan {
    pub fn new(options: &SetupOptions, env_url: Option<String>) -> Result<Self, CaptainError> {
        let mut plan = Self {
            env_url,
            given_url: options.url.clone(),
            given_token: options.token.clone(),
            open_with: options.open_with,
            project_here: project_here(),
            ..Self::default()
        };
        match load_saved_config() {
            Ok(saved) => plan.saved = saved,
            Err(err) if err.code == ErrorCode::InvalidInput => plan.broken = Some(err.message),
            Err(err) => return Err(err),
        }
        Ok(plan)
    }

    pub fn current(&self) -> Option<&Candidate> {
        self.candidates.get(self.chosen)
    }

    pub fn url(&self) -> String {
        self.current()
            .map_or_else(default_url, |target| target.url.clone())
    }

    /// The token this computer has for `url`.
    pub fn token_for(&self, url: &str) -> Option<Token> {
        self.given_token.clone().or_else(|| {
            let saved = self.saved.as_ref()?;
            let value = saved_token(saved, url).ok().flatten()?;
            Some(Token::File(value, saved.token_file.clone()?))
        })
    }

    /// Looks at the AI tools and every address at once, and changes nothing.
    pub async fn survey(&mut self) {
        let mut places: Vec<(Origin, String)> = Vec::new();
        let known = [
            (Origin::Typed, self.given_url.clone()),
            (Origin::Env, self.env_url.clone()),
            (Origin::File, self.saved.as_ref().map(|c| c.url.clone())),
            (Origin::Local, Some(default_url())),
        ];
        for (origin, url) in known {
            let Some(url) = url else { continue };
            let url = url.trim().trim_end_matches('/').to_string();
            match places
                .iter_mut()
                .find(|(_, known)| is_same_url(known, &url))
            {
                Some(known) if known.0 == Origin::Env && origin == Origin::File => {
                    known.0 = Origin::EnvAndFile;
                }
                Some(_) => {}
                None => places.push((origin, url)),
            }
        }
        let look = |n: usize| {
            let place = places.get(n).cloned();
            let token = place.as_ref().and_then(|(_, url)| self.token_for(url));
            async move {
                let (origin, url) = place?;
                Some(Candidate::look(origin, url, token).await)
            }
        };
        let (a, b, c, d, tools, clients) = tokio::join!(
            look(0),
            look(1),
            look(2),
            look(3),
            tokio::task::spawn_blocking(scan::tools_here),
            tokio::task::spawn_blocking(|| {
                Client::ALL.into_iter().filter(|c| c.is_here()).collect()
            }),
        );
        self.tools = tools.unwrap_or_default();
        self.clients = clients.unwrap_or_default();
        self.windows = Some(Windows::here());
        self.candidates = [a, b, c, d].into_iter().flatten().collect();
        // why: nobody asked for a Helmroom that only might have been at the usual address
        self.candidates
            .retain(|c| c.origin != Origin::Local || matches!(c.found, Found::Running(_)));
        self.busy_port = None;
        let usual = default_url();
        let runs =
            |c: &Candidate| is_same_url(&c.url, &usual) && matches!(c.found, Found::Running(_));
        if !self.candidates.iter().any(runs) {
            let first = helmroom_core::contract::DEFAULT_APP_PORT;
            let port = room::free_port(first).unwrap_or(first);
            let url = format!("http://127.0.0.1:{port}");
            if !self.candidates.iter().any(|c| is_same_url(&c.url, &url)) {
                let new = Candidate::look(Origin::New, url, None).await;
                self.busy_port = (port != first).then_some(first);
                self.candidates.push(new);
            }
        }
        self.chosen = preselect(&self.candidates);
    }

    pub fn windows(&self) -> Windows {
        self.windows.unwrap_or(Windows {
            has_desktop_app: false,
            has_screen: false,
        })
    }

    /// What somebody wants Helmroom shown in, if anybody ever said so.
    fn wanted_window(&self) -> Option<OpenWith> {
        self.open_with
            .or_else(|| self.saved.as_ref().and_then(|saved| saved.open_with))
    }

    pub fn open_with(&self) -> OpenWith {
        self.windows().best(self.wanted_window(), &self.url())
    }

    pub fn project_dir(&self) -> Option<PathBuf> {
        match (&self.project_dir, &self.saved) {
            (Some(chosen), _) => chosen.clone(),
            (None, Some(saved)) => saved.project_dir.clone(),
            // why: that folder is here, and a Helmroom elsewhere has other ones
            (None, None) => self
                .project_here
                .clone()
                .filter(|_| room::is_here(&self.url())),
        }
    }

    pub fn action(&self) -> &'static str {
        if self.broken.is_some() {
            return "Save changes";
        }
        let Some(saved) = &self.saved else {
            return "Continue with these settings";
        };
        let has_new_token = self
            .current()
            .is_some_and(|c| matches!(c.token, Some(Token::New(_))));
        let is_same = is_same_url(&saved.url, &self.url())
            && !has_new_token
            && saved.project_dir == self.project_dir()
            && saved.open_with == self.wanted_window();
        if is_same {
            "Keep current settings"
        } else {
            "Save changes"
        }
    }

    pub fn blocked(&self) -> Option<String> {
        self.current().map_or_else(
            || Some("No address was found. Choose one first".to_string()),
            Candidate::problem,
        )
    }

    /// Whether `HELMROOM_URL` names another address than the chosen one.
    pub fn is_overridden(&self) -> bool {
        self.env_url
            .as_deref()
            .is_some_and(|env| !is_same_url(env, &self.url()))
    }

    /// What the environment will do to the saved settings.
    pub fn override_note(&self) -> Option<String> {
        let has_other_token = matches!(self.given_token, Some(Token::Env(_)))
            && self
                .current()
                .is_some_and(|c| matches!(c.token, Some(Token::New(_))));
        let (names, verb, it) = match (self.is_overridden(), has_other_token) {
            (true, true) => ("HELMROOM_URL and HELMROOM_TOKEN", "override", "them"),
            (true, false) => ("HELMROOM_URL", "overrides", "it"),
            (false, true) => ("HELMROOM_TOKEN", "overrides", "it"),
            (false, false) => return None,
        };
        Some(format!(
            "{names} in your environment {verb} what you save here. Unset {it} to use these settings."
        ))
    }

    /// Saves the settings, starts Helmroom if it does not run, and checks that it really answers.
    pub async fn apply(&self, steps: &RefCell<Steps>) -> Result<Applied, String> {
        let target = self.current().ok_or("no address is chosen")?;
        if let Some(why) = target.problem() {
            return Err(why);
        }
        let token = target.token.as_ref().map(Token::value);
        let url = target.url.as_str();
        let say = |text: String| steps.borrow_mut().say(text);
        let words = |err: CaptainError| err.message;

        say("saving".to_string());
        if self.broken.is_some()
            && let Some(old) = saved_config_path()
        {
            fs::copy(&old, old.with_extension("toml.bak"))
                .map_err(|err| format!("cannot keep a copy of {}: {err}", in_home(&old)))?;
        }
        let token_file = match &target.token {
            Some(Token::New(value)) => Some(save_token(value).map_err(words)?),
            Some(Token::File(_, path)) => Some(path.clone()),
            Some(Token::Env(_)) | None => None,
        };
        let config = ClientConfig {
            url: url.to_string(),
            token_file,
            project_dir: self.project_dir(),
            open_with: self.wanted_window(),
            ..self.saved.clone().unwrap_or_default()
        };
        let path = save_config(&config).map_err(words)?;
        say(in_home(&path));

        {
            let mut steps = steps.borrow_mut();
            steps.is_saved = true;
            steps.now = 1;
            steps.say(match target.found {
                Found::Startable => format!("starting helmroomd at {url}"),
                _ => format!("asking {url}"),
            });
        }
        let listen = room::listen_address(url);
        let answer = Box::pin(ensure_daemon(url, listen, None))
            .await
            .map_err(words)?;
        let how = if answer.is_new { "started" } else { "running" };
        say(format!("version {}, {how} at {url}", answer.version));

        steps.borrow_mut().now = 2;
        say("asking for your Captains".to_string());
        let count = match target.look_again().await {
            Found::Running(room) => room.captains.ok_or(match token {
                Some(_) => "Helmroom refused the access token",
                None => "Helmroom asks for an access token",
            })?,
            Found::Down(why) => return Err(why),
            Found::Startable => return Err(format!("Helmroom at {url} stopped again")),
        };
        let mcp_tools = room::mcp_tools(url, token)
            .await
            .map_err(|why| format!("{} {why}", room::mcp_url(url)))?;
        let is_open = token.is_none()
            || matches!(room::look(url, None).await, Found::Running(room) if !room.is_locked());
        say(format!("{}, {mcp_tools} MCP tools", captains(count)));
        steps.borrow_mut().now = 3;
        Ok(Applied {
            config,
            path,
            version: answer.version,
            is_new: answer.is_new,
            captains: count,
            mcp_tools,
            is_open,
        })
    }

    pub fn ready_tools(&self) -> Vec<&'static str> {
        self.tools
            .iter()
            .filter(|tool| tool.readiness() == Readiness::Ready)
            .map(|tool| tool.plan.display_name())
            .collect()
    }
}

// End -------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Link {
    Off,
    On,
    Done,
    Failed(String),
}

pub(crate) type LinkOf = (Client, Link);

/// The folder of this program, if `PATH` does not list it.
pub(crate) fn folder_off_path() -> Option<String> {
    let exe = clean_current_exe_path(&std::env::current_exe().ok()?);
    let folder = exe.parent()?;
    let real = folder.canonicalize().ok();
    let is_same =
        |other: &Path| other == folder || (real.is_some() && other.canonicalize().ok() == real);
    let is_listed = std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|listed| is_same(&listed)));
    (!is_listed).then(|| folder.display().to_string())
}

/// How to put `folder` on `PATH`.
pub(crate) fn path_line(folder: &str) -> Line {
    let label = Line::new().dim("  PATH     ");
    if cfg!(windows) {
        return label.plain(format!("add {folder} to your PATH"));
    }
    let folder = in_home(Path::new(folder)).replacen("~/", "$HOME/", 1);
    label
        .plain(format!("export PATH=\"{folder}:$PATH\""))
        .dim("   (add it to your shell profile)")
}

/// The lines that stay in the terminal. Never more than six, so that no window scrolls them away.
pub(crate) fn summary(
    applied: &Applied,
    links: &[LinkOf],
    note: Option<&str>,
    opened: LaunchOutcome,
    off_path: Option<&str>,
) -> Vec<Line> {
    let mcp = applied.mcp();
    let label = |label: &str| Line::new().dim(format!("  {label:<8} "));
    let with = |wanted: fn(&Link) -> bool| -> Vec<Client> {
        links
            .iter()
            .filter(|(_, link)| wanted(link))
            .map(|(client, _)| *client)
            .collect()
    };
    let names = |clients: &[Client]| {
        let names: Vec<&str> = clients.iter().map(|client| client.name()).collect();
        names.join(", ")
    };
    let done = with(|link| *link == Link::Done);
    let failed = with(|link| matches!(link, Link::Failed(_)));
    let title = match opened {
        LaunchOutcome::Desktop => " Helmroom is set up, and its app is opening.",
        LaunchOutcome::Browser => " Helmroom is set up, and it is opening in your browser.",
        LaunchOutcome::None => " Helmroom is set up and running.",
    };
    let next = match (failed.split_first(), note) {
        (Some((first, rest)), _) => {
            let line = label("By hand").plain(first.by_hand(&mcp));
            if rest.is_empty() {
                line
            } else {
                line.dim(format!("   ({} too)", names(rest)))
            }
        }
        (None, Some(note)) => Line::new().add(Ink::Warn, format!("  ! {note}")),
        (None, None) if !done.is_empty() => {
            label("Next").plain(format!("ask {} to start a Captain", names(&done)))
        }
        (None, None) => label("Next").plain(format!("helmroom {FIRST_CAPTAIN}")),
    };
    let mut lines = vec![
        Line::new().add(Ink::Good, "✓").bold(title),
        label("Open").plain("helmroom open"),
        label("Web, MCP")
            .plain(applied.url())
            .dim("   ·   ")
            .plain(&mcp),
        next,
        label("Change")
            .plain("helmroom setup")
            .dim(format!("   ({})", in_home(&applied.path))),
    ];
    lines.extend(off_path.map(path_line));
    lines
}

fn print_lines(lines: &[Line], has_colour: bool) {
    for line in lines {
        crate::print_out(&line.paint(has_colour));
    }
}

fn is_set(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|value| !value.is_empty())
}

/// Whether somebody can answer a question here.
pub(crate) fn is_person_here() -> bool {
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

/// `helmroom setup`. Returns what the program ends with.
pub(crate) async fn handle_setup(
    options: SetupOptions,
    env_url: Option<String>,
) -> Result<u8, CaptainError> {
    let has_answers = options.url.is_some()
        || matches!(options.token, Some(Token::File(..) | Token::New(_)))
        || options.project_dir.is_some()
        || options.open_with.is_some()
        || !options.connect.is_empty();
    let can_ask =
        !options.is_non_interactive && !options.is_json && !has_answers && is_person_here();
    let mut plan = Plan::new(&options, env_url)?;
    if can_ask && cfg!(unix) {
        return Box::pin(crate::setup_tui::run(plan, &options)).await;
    }
    // why: the screens need a Unix terminal, so elsewhere the same review is a few lines and one question
    if can_ask && !is_accepted_in_lines(&mut plan).await {
        crate::print_out(
            "Setup stopped, and no settings were changed. Continue with: helmroom setup",
        );
        return Ok(0);
    }
    unattended(plan, &options).await
}

/// Shows what the setup is about to do and waits for Enter. A problem needs no question: the setup names it.
async fn is_accepted_in_lines(plan: &mut Plan) -> bool {
    plan.survey().await;
    let target = match plan.current() {
        Some(target) if plan.blocked().is_none() && plan.broken.is_none() => target,
        _ => return true,
    };
    let window = match plan.open_with() {
        OpenWith::Desktop => "Helmroom",
        OpenWith::Browser => "the browser",
        OpenWith::Terminal => "nothing, only this terminal",
    };
    crate::print_out(&format!(
        "Set up Helmroom {}\n  AI tools        {}\n  Daemon address  {} · {}\n  Opens in        {window}\nTo change something, press Ctrl+C and see: helmroom setup --help",
        env!("CARGO_PKG_VERSION"),
        tools_line(&plan.tools),
        target.url,
        target.contents(),
    ));
    print!("Press Enter to save this and start Helmroom: ");
    let _ = io::stdout().flush();
    let mut line = String::new();
    // why: a terminal that is gone has not agreed to anything
    matches!(io::stdin().read_line(&mut line), Ok(1..))
}

fn missing(message: String, hint: &str) -> CaptainError {
    CaptainError::new(ErrorCode::ProviderUnavailable, message, hint)
}

/// The setup without a person: the same steps, no question, and no control codes.
async fn unattended(mut plan: Plan, options: &SetupOptions) -> Result<u8, CaptainError> {
    if let Some(why) = &plan.broken {
        return Err(missing(
            format!("{} cannot be read. {why}", in_home(&config_path())),
            "Fix or remove that file, then run `helmroom setup` again.",
        ));
    }
    if let Some(raw) = &options.url {
        let url = check_address(raw)
            .map_err(|why| missing(why, "Pass the address of Helmroom with --url <address>."))?;
        plan.given_url = Some(url);
    }
    plan.survey().await;
    if let Some(raw) = &options.project_dir {
        let folder = check_folder(raw, room::is_here(&plan.url())).map_err(|why| {
            missing(
                why,
                "Pass a folder that exists with --project-dir <folder>.",
            )
        })?;
        plan.project_dir = Some(folder);
    }
    if let Some(with) = options.open_with
        && let Some(why) = plan.windows().problem(with, &plan.url())
    {
        let name = format!("{with:?}").to_ascii_lowercase();
        return Err(missing(
            format!("Helmroom cannot open with {name} here: {why}."),
            "Pass another one with --open-with <desktop|browser|terminal>, or leave it out.",
        ));
    }
    if let (Some(why), Some(target)) = (plan.blocked(), plan.current()) {
        let message = format!("{} ({}) does not work. {why}.", target.origin(), target.url);
        return Err(missing(
            message,
            if target.is_locked() {
                "Pass its access token with --token-file <file>."
            } else {
                "Pass the address of a Helmroom that runs with --url <address>, or the port for a new one, such as --url 7800."
            },
        ));
    }

    let steps = RefCell::new(Steps::default());
    let applied = plan.apply(&steps).await.map_err(|why| {
        let step = STEPS[steps.borrow().now.min(2)];
        missing(format!("{step}: {why}"), "Run `helmroom doctor` for more.")
    })?;
    let mut links: Vec<LinkOf> = Vec::new();
    for client in &options.connect {
        let link = if applied.is_open {
            match client.connect(&applied.mcp()).await {
                Ok(()) => Link::Done,
                Err(why) => Link::Failed(why),
            }
        } else {
            Link::Failed("this Helmroom asks AI clients for a token".to_string())
        };
        links.push((*client, link));
    }
    let off_path = options.path_hint.clone().or_else(folder_off_path);
    let failed = links
        .iter()
        .filter_map(|(client, link)| match link {
            Link::Failed(why) => Some(format!("{}: {why}", client.name())),
            _ => None,
        })
        .collect::<Vec<_>>();
    if options.is_json {
        crate::emit_json(&report(&plan, &applied, &links, off_path.is_none()))?;
    } else {
        let note = plan.override_note();
        let none = LaunchOutcome::None;
        print_lines(
            &summary(&applied, &links, note.as_deref(), none, off_path.as_deref()),
            false,
        );
        for why in &failed {
            eprintln!("{why}");
        }
    }
    Ok(u8::from(!failed.is_empty()))
}

/// What is known about one AI tool, for scripts.
pub(crate) fn tool_report(tool: &Tool) -> Value {
    json!({
        "provider": tool.plan.id(),
        "name": tool.plan.display_name(),
        "program": tool.plan.binary_name(),
        "path": tool.program.as_ref().map(|path| path.display().to_string()),
        "status": match tool.readiness() {
            Readiness::Ready => "ready",
            Readiness::NeedsSignIn => "needs_sign_in",
            Readiness::Missing => "not_installed",
        },
        "sign_in_command": scan::sign_in_command(tool.plan),
        "install_command": tool.plan.install_hint(),
    })
}

fn report(plan: &Plan, applied: &Applied, links: &[LinkOf], is_on_path: bool) -> Value {
    let clients: Vec<Value> = links
        .iter()
        .map(|(client, link)| {
            let error = match link {
                Link::Failed(why) => Some(why),
                _ => None,
            };
            json!({
                "name": client.name(),
                "connected": *link == Link::Done,
                "error": error,
                "by_hand": error.map(|_| client.by_hand(&applied.mcp())),
            })
        })
        .collect();
    json!({
        "ok": !links.iter().any(|(_, link)| matches!(link, Link::Failed(_))),
        "version": env!("CARGO_PKG_VERSION"),
        "config_path": applied.path.display().to_string(),
        "url": applied.url(),
        "mcp_url": applied.mcp(),
        "mcp_tools": applied.mcp_tools,
        "helmroomd": { "version": applied.version, "started": applied.is_new },
        "captains": applied.captains,
        "project_dir": applied.config.project_dir,
        "open_with": plan.open_with(),
        "tools": plan.tools.iter().map(tool_report).collect::<Vec<_>>(),
        "clients": clients,
        "on_path": is_on_path,
        "warning": plan.override_note(),
        "next": ["helmroom open", format!("helmroom {FIRST_CAPTAIN}")],
    })
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;

    use super::*;

    fn applied() -> Applied {
        Applied {
            config: ClientConfig::default(),
            path: "/x/config.toml".into(),
            version: "1.0.0".to_string(),
            is_new: true,
            captains: 0,
            mcp_tools: 40,
            is_open: true,
        }
    }

    #[test]
    fn addresses_are_read_as_people_type_them() {
        for (typed, url) in [
            ("7800", "http://127.0.0.1:7800"),
            (" localhost:7800 ", "http://localhost:7800"),
            ("127.0.0.1:7800/", "http://127.0.0.1:7800"),
            ("http://[::1]:7800", "http://[::1]:7800"),
            ("https://team.example:7710/", "https://team.example:7710"),
        ] {
            assert_eq!(check_address(typed).as_deref(), Ok(url), "{typed}");
        }
        for (typed, why) in [
            ("", "Type an address"),
            ("0", "from 1 to 65535"),
            ("70000", "from 1 to 65535"),
            ("team.example", "https://"),
            ("http://team.example:7710", "only safe on this computer"),
            ("https://", "not complete"),
            ("ftp://127.0.0.1", "Unsupported URL scheme"),
        ] {
            let said = check_address(typed).err().unwrap_or_default();
            assert!(said.contains(why), "{typed}: {said}");
        }
        let said = check_address("https://me:hunter2@team.example").err();
        let said = said.unwrap_or_default();
        assert!(
            said.contains("cannot hold a password") && !said.contains("hunter2"),
            "{said}"
        );
    }

    #[test]
    fn a_folder_has_to_exist_on_the_computer_of_its_helmroom() -> io::Result<()> {
        let real = std::env::temp_dir().canonicalize()?;
        let real = real.display().to_string();
        assert_eq!(check_folder("  ", true), Ok(None));
        assert!(matches!(check_folder(&real, true), Ok(Some(_))));
        assert!(matches!(check_folder("~", true), Ok(Some(path)) if path.is_absolute()));
        let said = check_folder("/no/such/李", true).err().unwrap_or_default();
        assert_eq!(said, "There is no folder /no/such/李 on this computer");
        assert_eq!(check_folder("/no/such", false), Ok(Some("/no/such".into())));
        assert!(check_folder("code/app", false).is_err());
        Ok(())
    }

    #[test]
    fn the_end_is_never_longer_than_six_lines() {
        let links = [
            (Client::ClaudeCode, Link::Done),
            (Client::Codex, Link::Failed("no".into())),
            (Client::Cursor, Link::Failed("no".into())),
        ];
        let note = Some("HELMROOM_URL overrides this.");
        for links in [&links[..], &links[..1], &[]] {
            for note in [None, note] {
                for opened in [
                    LaunchOutcome::Desktop,
                    LaunchOutcome::Browser,
                    LaunchOutcome::None,
                ] {
                    let lines = summary(&applied(), links, note, opened, Some("/x/bin"));
                    assert!(lines.len() <= 6, "{lines:?}");
                    let text: String = lines.iter().map(|line| line.text() + "\n").collect();
                    for part in [
                        "Helmroom is set up",
                        "helmroom open",
                        "7710/mcp",
                        "helmroom setup",
                        "PATH",
                    ] {
                        assert!(text.contains(part), "no {part} in\n{text}");
                    }
                }
            }
        }
        let text = |links: &[LinkOf]| -> String {
            let lines = summary(&applied(), links, None, LaunchOutcome::None, None);
            lines.iter().map(|line| line.text() + "\n").collect()
        };
        assert!(text(&links).contains("By hand  codex mcp add helmroom --url"));
        assert!(text(&links).contains("(Cursor too)"));
        assert!(text(&links[..1]).contains("ask Claude Code to start a Captain"));
        assert_eq!(
            text(&[]).lines().count(),
            5,
            "PATH is named only when it is needed"
        );
    }

    #[test]
    fn the_first_command_it_teaches_exists() {
        let words = [
            "helmroom", "captain", "create", "--title", "Docs", "--goal", "Write",
        ];
        assert!(FIRST_CAPTAIN.starts_with("captain create --title \"Docs\" --goal \"Write"));
        assert!(crate::Cli::try_parse_from(words).is_ok());
    }

    #[test]
    fn a_token_is_never_printed_by_accident() {
        for token in [
            Token::Env("hunter2".into()),
            Token::New("hunter2".into()),
            Token::File("hunter2".into(), "/x".into()),
        ] {
            assert_eq!(format!("{token:?}"), "Token(•••)");
        }
    }
}
