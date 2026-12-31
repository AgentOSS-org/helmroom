//! The screens of `helmroom setup`: review everything on one screen, apply it, connect AI clients.

use std::cell::{Cell, RefCell};

use helmroom_core::error::{CaptainError, ErrorCode};

use crate::config::{OpenWith, is_same_url};
use crate::moment::in_home;
use crate::open_cmd::{LaunchOutcome, launch};
use crate::room::{self, Found, Room};
use crate::scan::{self, Readiness, Tool};
use crate::setup_cmd::{
    Applied, Candidate, FIRST_CAPTAIN, Link, LinkOf, Origin, Plan, STEPS, SetupOptions, Steps,
    Token, captains, check_address, check_folder, folder_off_path, path_line, plural, preselect,
    summary,
};
use crate::tui::{
    Editor, Frame, Ink, Key, Line, Screen, Size, Waited, clip, mark, pad, password_in, width, wrap,
};

const REVIEW_KEYS: &str = "↑↓ move   ↵ select   Esc quit";
const PICK_KEYS: &str = "↑↓ move   ↵ select   Esc back   Ctrl+C quit";
const TOOL_KEYS: &str = "↑↓ move   ↵ look again   Esc back   Ctrl+C quit";
const INPUT_KEYS: &str = "↵ save   Esc back   Ctrl+C quit";
const WAIT_KEYS: &str = "Esc back   Ctrl+C quit";
const CONNECT_KEYS: &str = "↑↓ move   Space toggle   ↵ confirm   Esc back";
const ONE: &str = "Set up · 1 of 2";
const TWO: &str = "Set up · 2 of 2";
const LABEL: usize = 17;
const ROWS: usize = 5;

/// What a screen ended with.
#[derive(Debug, PartialEq, Eq)]
enum Go<T> {
    To(T),
    Back,
    Quit,
}

const OPEN_WITH: [(OpenWith, &str, &str); 3] = [
    (
        OpenWith::Desktop,
        "Open Helmroom",
        "in its own window, the desktop app",
    ),
    (
        OpenWith::Browser,
        "Open in browser",
        "the same rooms as a web page",
    ),
    (
        OpenWith::Terminal,
        "Keep in terminal",
        "only start it and print its address",
    ),
];

struct Wizard {
    plan: Plan,
    badge: &'static str,
}

enum End {
    Finish,
    Open(OpenWith),
}

/// Which characters of a typed text are shown as dots.
type Secret = fn(&[char]) -> std::ops::Range<usize>;

struct Input {
    title: &'static str,
    hint: &'static str,
    label: &'static str,
    secret: Secret,
}

fn moved(key: Key, cursor: usize, count: usize) -> usize {
    match key {
        _ if count == 0 => 0,
        Key::Up | Key::Char('k') => (cursor + count - 1) % count,
        Key::Down | Key::Char('j') => (cursor + 1) % count,
        Key::Home => 0,
        Key::End => count - 1,
        _ => cursor,
    }
}

fn message(ink: Ink, text: &str, size: Size, rows: usize) -> Vec<Line> {
    wrap(text, size.inner(), rows)
        .into_iter()
        .map(|row| Line::new().add(ink, format!("  {row}")))
        .collect()
}

fn title(text: &str) -> Vec<Line> {
    vec![
        Line::new(),
        Line::new().bold(format!("  {text}")),
        Line::new(),
    ]
}

fn emphasis(is_selected: bool) -> Ink {
    if is_selected { Ink::Bold } else { Ink::Plain }
}

fn wait_frame(
    badge: &'static str,
    place: &'static str,
    sign: char,
    what: &str,
    size: Size,
) -> Frame {
    let gap = (size.inner() + 4).saturating_sub(width(what) + 2) / 2;
    let line = Line::new()
        .plain(" ".repeat(gap))
        .accent(sign.to_string())
        .plain(format!(" {what}"));
    let mut body = vec![Line::new(); 5];
    body.push(line);
    Frame {
        badge,
        place,
        body,
        footer: WAIT_KEYS,
        cursor: None,
    }
}

impl Wizard {
    fn frame(&self, place: &'static str, footer: &'static str, body: Vec<Line>) -> Frame {
        Frame {
            badge: self.badge,
            place,
            body,
            footer,
            cursor: None,
        }
    }

    // Screen 1 ----------------------------------------------------------------

    fn tools_row(&self) -> (Ink, String) {
        let ready = self.plan.ready_tools();
        let waiting = self
            .plan
            .tools
            .iter()
            .filter(|tool| tool.readiness() == Readiness::NeedsSignIn)
            .count();
        let found = ready.len() + waiting;
        match (ready.as_slice(), waiting) {
            ([], 0) => (
                Ink::Warn,
                "None found yet. Press Enter to see how to add one".to_string(),
            ),
            ([], n) => (Ink::Warn, format!("{n} found, not signed in yet")),
            (names, 0) => (
                Ink::Plain,
                format!("{} ready · {found} found", names.join(", ")),
            ),
            (names, n) => {
                let need = if n == 1 { "needs" } else { "need" };
                let names = names.join(", ");
                (
                    Ink::Plain,
                    format!("{names} ready · {n} more {need} a sign-in"),
                )
            }
        }
    }

    fn address_row(&self) -> (Ink, String) {
        match self.plan.current() {
            None => (Ink::Warn, "! None found. Choose one.".to_string()),
            Some(target) => match target.problem() {
                Some(why) => (Ink::Warn, format!("! {why}")),
                None => (
                    Ink::Plain,
                    format!("{} · {}", target.url, target.contents()),
                ),
            },
        }
    }

    fn address_hint(&self) -> (Ink, String) {
        let Some(target) = self.plan.current() else {
            return (Ink::Warn, "Press Enter to choose an address.".to_string());
        };
        let (origin, url) = (target.origin(), &target.url);
        if target.problem().is_some() {
            let next = if target.is_locked() {
                "Press Enter to type its token, or to choose another address."
            } else {
                "Press Enter to try it again, or to choose another address."
            };
            return (Ink::Warn, format!("{origin}: {url} does not work. {next}"));
        }
        if self.plan.is_overridden() {
            return (Ink::Warn, self.plan.override_note().unwrap_or_default());
        }
        if self.is_replacing() {
            let note = "config.toml has another address, which saving replaces.";
            return (Ink::Warn, format!("{origin}. {note}"));
        }
        let mine = env!("CARGO_PKG_VERSION");
        let text = match (&target.found, self.plan.busy_port) {
            (Found::Running(room), _) if room.version != mine && room::is_here(url) => format!(
                "{origin}, still as version {}. `helmroom restart` brings it to {mine}.",
                room.version
            ),
            (Found::Running(room), _) => format!("{origin}, version {}.", room.version),
            (_, Some(port)) if target.origin == Origin::New => {
                format!("Another program uses port {port}, so setup picked the next free one.")
            }
            _ => "helmroomd runs here in the background, for this computer only.".to_string(),
        };
        (Ink::Dim, text)
    }

    /// Whether saving puts the address from `HELMROOM_URL` over another one in the config file.
    fn is_replacing(&self) -> bool {
        let is_from_env = |target: &Candidate| target.origin == Origin::Env;
        self.plan.current().is_some_and(is_from_env)
            && (self.plan.saved.as_ref())
                .is_some_and(|saved| !is_same_url(&saved.url, &self.plan.url()))
    }

    fn row_hint(&self, cursor: usize) -> (Ink, String) {
        let plan = &self.plan;
        match cursor {
            0 => {
                if plan.broken.is_some() {
                    let text = "config.toml cannot be read. Saving replaces it, and the old one stays as config.toml.bak.";
                    return (Ink::Warn, text.to_string());
                }
                if let Some(note) = plan.override_note() {
                    return (Ink::Warn, note);
                }
                if self.is_replacing() {
                    let text = "HELMROOM_URL and config.toml name different addresses. Saving puts the one from HELMROOM_URL in config.toml.";
                    return (Ink::Warn, text.to_string());
                }
                let starts = plan
                    .current()
                    .is_some_and(|target| target.found == Found::Startable);
                let text = if starts {
                    "Press Enter to save this and start Helmroom, or select a row to change it."
                } else {
                    "Press Enter to accept, or select a row to change it."
                };
                (Ink::Dim, text.to_string())
            }
            1 => (
                Ink::Dim,
                "The coding tools your Captains and crewmates run on. Press Enter for each one."
                    .to_string(),
            ),
            2 => self.address_hint(),
            3 => (
                Ink::Dim,
                "Captains that you create with `helmroom captain create` get this folder, unless you pass --repo."
                    .to_string(),
            ),
            _ => {
                let wanted = plan.open_with.unwrap_or(OpenWith::Desktop);
                let text = match plan.windows().problem(wanted, &plan.url()) {
                    Some(why) if plan.open_with() != wanted => {
                        format!("What `helmroom open` does too. No app window: {why}.")
                    }
                    _ => "What `helmroom open` does too.".to_string(),
                };
                (Ink::Dim, text)
            }
        }
    }

    fn review_frame(&self, size: Size, cursor: usize, error: Option<&str>) -> Frame {
        let end = size.inner() + 2;
        let folder = self.plan.project_dir().map_or_else(
            || (Ink::Dim, "Not set".to_string()),
            |folder| (Ink::Plain, in_home(&folder)),
        );
        let (_, with, _) = OPEN_WITH[self.window()];
        let overridden = self.plan.is_overridden().then_some("HELMROOM_URL");
        let rows = [
            ("AI tools", self.tools_row(), None),
            ("Daemon address", self.address_row(), overridden),
            ("Project folder", folder, None),
            ("After setup", (Ink::Plain, with.to_string()), None),
        ];
        let first = mark(cursor == 0).add(emphasis(cursor == 0), self.plan.action());
        let mut body = vec![Line::new(), first, Line::new()];
        for (n, (label, (ink, value), overridden)) in (1..).zip(rows) {
            let note = overridden.map(|name| format!("  ! overridden by {name}"));
            let note = note.unwrap_or_default();
            let room = end.saturating_sub(4 + LABEL + width(&note));
            let ink = if n == cursor && ink == Ink::Plain {
                Ink::Bold
            } else {
                ink
            };
            let line = mark(n == cursor).dim(pad(label, LABEL));
            body.push(line.add(ink, clip(&value, room)).add(Ink::Warn, note));
        }
        body.push(Line::new());
        let (ink, text) = match error {
            Some(why) => (Ink::Bad, format!("✗ {why}")),
            None => self.row_hint(cursor),
        };
        body.extend(message(ink, &text, size, 3));
        self.frame(ONE, REVIEW_KEYS, body)
    }

    async fn review(&mut self, screen: &mut Screen) -> Go<()> {
        // why: an address that does not work is the first thing to look at
        let mut cursor = if self.plan.blocked().is_some() { 2 } else { 0 };
        let mut error: Option<String> = None;
        loop {
            let key = screen
                .key(|size| self.review_frame(size, cursor, error.as_deref()))
                .await;
            error = None;
            match key {
                Key::Enter if cursor == 0 => match self.plan.blocked() {
                    None => return Go::To(()),
                    Some(why) => {
                        error = Some(format!("{why}. Fix this under Daemon address first."));
                    }
                },
                Key::Enter => {
                    let done = match cursor {
                        1 => self.show_tools(screen).await,
                        2 => self.pick_address(screen).await,
                        3 => self.edit_folder(screen).await,
                        _ => self.pick_window(screen).await,
                    };
                    match done {
                        Go::To(()) => cursor = 0,
                        Go::Back => {}
                        Go::Quit => return Go::Quit,
                    }
                    cursor = if self.plan.blocked().is_some() {
                        2
                    } else {
                        cursor
                    };
                }
                Key::Esc => return Go::Back,
                Key::Quit => return Go::Quit,
                key => cursor = moved(key, cursor, ROWS),
            }
        }
    }

    // AI tools ----------------------------------------------------------------

    fn tools_frame(&self, size: Size, cursor: usize) -> Frame {
        const NAME: usize = 14;
        let mut body = title("The AI coding tools on this computer");
        for (n, tool) in self.plan.tools.iter().enumerate() {
            let is_selected = n == cursor;
            let (sign, ink, status) = match tool.readiness() {
                Readiness::Ready => (Ink::Good, "✓ ", "ready"),
                Readiness::NeedsSignIn => (Ink::Warn, "! ", "installed, not signed in"),
                Readiness::Missing => (Ink::Dim, "· ", "not installed"),
            };
            let name = match tool.readiness() {
                Readiness::Missing if !is_selected => Ink::Dim,
                _ => emphasis(is_selected),
            };
            let rest = match tool.readiness() {
                Readiness::Ready => Ink::Plain,
                Readiness::NeedsSignIn => Ink::Warn,
                Readiness::Missing => Ink::Dim,
            };
            body.push(
                mark(is_selected)
                    .add(sign, ink)
                    .add(name, pad(tool.plan.display_name(), NAME))
                    .add(rest, status),
            );
        }
        body.push(Line::new());
        body.extend(self.plan.tools.get(cursor).map_or_else(Vec::new, |tool| {
            let (ink, text) = Self::tool_hint(tool);
            message(ink, &text, size, 2)
        }));
        self.frame(ONE, TOOL_KEYS, body)
    }

    fn tool_hint(tool: &Tool) -> (Ink, String) {
        let name = tool.plan.display_name();
        match (tool.readiness(), &tool.program) {
            (Readiness::Ready, Some(path)) => (
                Ink::Dim,
                format!(
                    "{name} is signed in, and any Captain can use it: {}",
                    in_home(path)
                ),
            ),
            (Readiness::NeedsSignIn, _) => (
                Ink::Plain,
                format!(
                    "Run `{}` in another terminal, then press Enter here to look again.",
                    scan::sign_in_command(tool.plan)
                ),
            ),
            _ => (
                Ink::Plain,
                format!(
                    "Run `{}` in another terminal, then press Enter here to look again.",
                    tool.plan.install_hint()
                ),
            ),
        }
    }

    async fn show_tools(&mut self, screen: &mut Screen) -> Go<()> {
        let mut cursor = 0;
        loop {
            match screen.key(|size| self.tools_frame(size, cursor)).await {
                Key::Enter => {
                    let look = tokio::task::spawn_blocking(scan::tools_here);
                    let badge = self.badge;
                    let view = |size, sign| wait_frame(badge, ONE, sign, "Looking again", size);
                    match screen.wait(view, look).await {
                        Waited::Done(tools) => {
                            self.plan.tools = tools.unwrap_or_else(|_| self.plan.tools.clone());
                        }
                        Waited::Back => {}
                        Waited::Quit => return Go::Quit,
                    }
                }
                Key::Esc => return Go::Back,
                Key::Quit => return Go::Quit,
                key => cursor = moved(key, cursor, self.plan.tools.len()),
            }
        }
    }

    // Address -----------------------------------------------------------------

    fn address_frame(&self, size: Size, cursor: usize, error: Option<&str>) -> Frame {
        const ORIGIN: usize = 27;
        let candidates = &self.plan.candidates;
        let mut body = title("Where does Helmroom run?");
        for (n, target) in candidates.iter().enumerate() {
            let ink = if target.problem().is_some() {
                Ink::Warn
            } else {
                Ink::Plain
            };
            let room = size.inner().saturating_sub(2 + ORIGIN);
            let text = match &target.found {
                Found::Startable => target.url.clone(),
                _ if target.is_locked() => "needs an access token".to_string(),
                _ => target.contents(),
            };
            body.push(
                mark(n == cursor)
                    .add(emphasis(n == cursor), pad(target.origin(), ORIGIN))
                    .add(ink, clip(&text, room)),
            );
        }
        let is_last = cursor == candidates.len();
        body.push(mark(is_last).add(emphasis(is_last), "Type another address…"));
        body.push(Line::new());
        let (ink, text) = match (error, candidates.get(cursor)) {
            (Some(why), _) => (Ink::Bad, format!("✗ {why}")),
            (None, None) => (
                Ink::Dim,
                "Another port of this computer, or a Helmroom on another one.".to_string(),
            ),
            (None, Some(target)) => match target.problem() {
                Some(why) if target.is_locked() => (
                    Ink::Warn,
                    format!("{}: {why}. Press Enter to type it.", target.url),
                ),
                Some(why) => (
                    Ink::Warn,
                    format!("{}: {why}. Press Enter to try it again.", target.url),
                ),
                None => match &target.found {
                    Found::Running(room) => (
                        Ink::Dim,
                        format!("{}, version {}", target.url, room.version),
                    ),
                    _ => (
                        Ink::Dim,
                        "helmroomd starts here in the background, for this computer only.".into(),
                    ),
                },
            },
        };
        body.extend(message(ink, &text, size, 2));
        self.frame(ONE, PICK_KEYS, body)
    }

    async fn pick_address(&mut self, screen: &mut Screen) -> Go<()> {
        let mut cursor = self.plan.chosen;
        let mut error: Option<String> = None;
        loop {
            let key = screen
                .key(|size| self.address_frame(size, cursor, error.as_deref()))
                .await;
            error = None;
            match key {
                Key::Enter if cursor == self.plan.candidates.len() => {
                    match self.edit_address(screen).await {
                        Go::Back => {}
                        done => return done,
                    }
                }
                Key::Enter => {
                    let target = self.plan.candidates[cursor].clone();
                    if target.is_locked() {
                        match self.edit_token(screen, target.url).await {
                            Go::Back => continue,
                            done => return done,
                        }
                    }
                    // why: whoever started Helmroom in the meantime should not have to start over
                    if target.problem().is_some() {
                        let badge = self.badge;
                        let view = |size, sign| wait_frame(badge, ONE, sign, "Looking again", size);
                        match screen.wait(view, target.look_again()).await {
                            Waited::Done(found) => self.plan.candidates[cursor].found = found,
                            Waited::Back => continue,
                            Waited::Quit => return Go::Quit,
                        }
                    }
                    error = self.plan.candidates[cursor].problem();
                    if error.is_none() {
                        self.plan.chosen = cursor;
                        return Go::To(());
                    }
                }
                Key::Esc => return Go::Back,
                Key::Quit => return Go::Quit,
                key => cursor = moved(key, cursor, self.plan.candidates.len() + 1),
            }
        }
    }

    /// Takes `url` as the chosen address, in place of what was known about it.
    fn choose(&mut self, url: String, token: Option<Token>, found: Found) {
        let same = |c: &Candidate| crate::config::is_same_url(&c.url, &url);
        let at = self.plan.candidates.iter().position(same);
        if let Some(known) = at.and_then(|n| self.plan.candidates.get_mut(n)) {
            (known.token, known.found) = (token, found);
        } else {
            self.plan.candidates.retain(|c| c.origin != Origin::Typed);
            self.plan.candidates.push(Candidate {
                origin: Origin::Typed,
                url,
                token,
                found,
            });
        }
        self.plan.chosen = at.unwrap_or(self.plan.candidates.len() - 1);
    }

    async fn edit_address(&mut self, screen: &mut Screen) -> Go<()> {
        let typed = |c: &&Candidate| c.origin == Origin::Typed;
        let known = self.plan.candidates.iter().find(typed);
        let mut editor = Editor::new(known.map_or("", |c| c.url.as_str()));
        let mut error: Option<String> = None;
        let input = Input {
            title: "Address of Helmroom",
            hint: "A free port, such as 7800, or https://host:7710 for another computer",
            label: "Address",
            secret: password_in,
        };
        loop {
            let raw = match self.ask(screen, &input, &mut editor, error.take()).await {
                Go::To(raw) => raw,
                Go::Back => return Go::Back,
                Go::Quit => return Go::Quit,
            };
            let url = match check_address(&raw) {
                Ok(url) => url,
                Err(why) => {
                    error = Some(why);
                    continue;
                }
            };
            let token = self.plan.token_for(&url);
            let badge = self.badge;
            let view = |size, sign| wait_frame(badge, ONE, sign, "Connecting", size);
            let look = room::look(&url, token.as_ref().map(Token::value));
            match screen.wait(view, look).await {
                Waited::Done(Found::Down(why)) => error = Some(why),
                Waited::Done(Found::Running(room)) if room.is_locked() => {
                    match self.edit_token(screen, url).await {
                        Go::Back => {}
                        done => return done,
                    }
                }
                Waited::Done(found) => {
                    self.choose(url, token, found);
                    return Go::To(());
                }
                Waited::Back => {}
                Waited::Quit => return Go::Quit,
            }
        }
    }

    async fn edit_token(&mut self, screen: &mut Screen, url: String) -> Go<()> {
        let mut editor = Editor::default();
        let mut error: Option<String> = None;
        let input = Input {
            title: "Access token",
            hint: "This Helmroom asks who you are. The token is saved for this address only.",
            label: "Token",
            secret: |typed| 0..typed.len(),
        };
        loop {
            let raw = match self.ask(screen, &input, &mut editor, error.take()).await {
                Go::To(raw) => raw.trim().to_string(),
                Go::Back => return Go::Back,
                Go::Quit => return Go::Quit,
            };
            if raw.is_empty() {
                error = Some("Type or paste the token first".to_string());
                continue;
            }
            if !raw.chars().all(|c| c.is_ascii_graphic()) {
                error =
                    Some("A token has only letters, digits and signs, and no spaces".to_string());
                continue;
            }
            let badge = self.badge;
            let view = |size, sign| wait_frame(badge, ONE, sign, "Checking the token", size);
            match screen.wait(view, room::look(&url, Some(&raw))).await {
                Waited::Done(Found::Running(room)) if !room.is_locked() => {
                    self.choose(url, Some(Token::New(raw)), Found::Running(room));
                    return Go::To(());
                }
                Waited::Done(Found::Running(_)) => {
                    error = Some("Helmroom refused this token".to_string());
                }
                Waited::Done(Found::Down(why)) => error = Some(why),
                Waited::Done(Found::Startable) => {
                    error = Some("Helmroom does not run at this address any more".to_string());
                }
                Waited::Back => {}
                Waited::Quit => return Go::Quit,
            }
        }
    }

    // Text --------------------------------------------------------------------

    fn input_frame(
        &self,
        size: Size,
        input: &Input,
        editor: &Editor,
        error: Option<&str>,
    ) -> Frame {
        let label = format!("  {} › ", input.label);
        let from = width(&label);
        let room = (size.inner() + 2).saturating_sub(from);
        let (shown, at) = editor.view(room, input.secret);
        let mut body = vec![
            Line::new(),
            Line::new().bold(format!("  {}", input.title)),
            Line::new().dim(format!("  {}", input.hint)),
            Line::new(),
            Line::new().accent(label).plain(shown),
            Line::new(),
        ];
        if let Some(why) = error {
            body.extend(message(Ink::Bad, &format!("✗ {why}"), size, 3));
        }
        Frame {
            cursor: Some((4, from + at)),
            ..self.frame(ONE, INPUT_KEYS, body)
        }
    }

    async fn ask(
        &self,
        screen: &mut Screen,
        input: &Input,
        editor: &mut Editor,
        mut error: Option<String>,
    ) -> Go<String> {
        loop {
            let view = |size| self.input_frame(size, input, editor, error.as_deref());
            match screen.key(view).await {
                Key::Enter => return Go::To(editor.value()),
                Key::Esc => return Go::Back,
                Key::Quit => return Go::Quit,
                key => {
                    if editor.press(key) {
                        error = None;
                    }
                }
            }
        }
    }

    async fn edit_folder(&mut self, screen: &mut Screen) -> Go<()> {
        let now = self.plan.project_dir().map(|folder| in_home(&folder));
        let mut editor = Editor::new(&now.unwrap_or_default());
        let mut error = None;
        let input = Input {
            title: "Project folder",
            hint: "Such as ~/code/app. Leave it empty for none.",
            label: "Folder",
            secret: |_| 0..0,
        };
        loop {
            match self.ask(screen, &input, &mut editor, error.take()).await {
                Go::To(raw) => match check_folder(&raw, room::is_here(&self.plan.url())) {
                    Ok(folder) => {
                        self.plan.project_dir = Some(folder);
                        return Go::To(());
                    }
                    Err(why) => error = Some(why),
                },
                Go::Back => return Go::Back,
                Go::Quit => return Go::Quit,
            }
        }
    }

    // After setup -------------------------------------------------------------

    /// Which row of `OPEN_WITH` counts now.
    fn window(&self) -> usize {
        let now = self.plan.open_with();
        OPEN_WITH
            .iter()
            .position(|(with, ..)| *with == now)
            .unwrap_or(0)
    }

    fn window_frame(&self, size: Size, cursor: usize, error: Option<&str>) -> Frame {
        let mut body = title("When Helmroom runs, and when you type `helmroom open`");
        for (n, (with, name, note)) in OPEN_WITH.into_iter().enumerate() {
            let problem = self.plan.windows().problem(with, &self.plan.url());
            let ink = if problem.is_some() && n != cursor {
                Ink::Dim
            } else {
                emphasis(n == cursor)
            };
            let line = mark(n == cursor).add(ink, pad(name, 20));
            body.push(line.dim(problem.unwrap_or(note)));
        }
        body.push(Line::new());
        if let Some(why) = error {
            body.extend(message(Ink::Bad, &format!("✗ {why}"), size, 2));
        }
        self.frame(ONE, PICK_KEYS, body)
    }

    async fn pick_window(&mut self, screen: &mut Screen) -> Go<()> {
        let mut cursor = self.window();
        let mut error: Option<String> = None;
        loop {
            let view = |size| self.window_frame(size, cursor, error.as_deref());
            let key = screen.key(view).await;
            error = None;
            match key {
                Key::Enter => {
                    let (with, name, _) = OPEN_WITH[cursor];
                    match self.plan.windows().problem(with, &self.plan.url()) {
                        Some(why) => error = Some(format!("{name} does not work here: {why}.")),
                        None => {
                            self.plan.open_with = Some(with);
                            return Go::To(());
                        }
                    }
                }
                Key::Esc => return Go::Back,
                Key::Quit => return Go::Quit,
                key => cursor = moved(key, cursor, OPEN_WITH.len()),
            }
        }
    }

    // Applying ----------------------------------------------------------------

    fn apply_frame(
        &self,
        size: Size,
        steps: &Steps,
        sign: char,
        failed: Option<(&str, usize)>,
    ) -> Frame {
        const NAME: usize = 18;
        let mut body = title(if failed.is_some() {
            "Setup could not finish"
        } else {
            "Setting up Helmroom"
        });
        for (n, name) in STEPS.into_iter().enumerate() {
            let line = Line::new().plain("  ");
            let line = match n.cmp(&steps.now) {
                std::cmp::Ordering::Less => line.add(Ink::Good, "✓"),
                std::cmp::Ordering::Equal if failed.is_some() => line.add(Ink::Bad, "✗"),
                std::cmp::Ordering::Equal => line.accent(sign.to_string()),
                std::cmp::Ordering::Greater => line.dim("·"),
            };
            let ink = if n > steps.now { Ink::Dim } else { Ink::Plain };
            let detail = clip(&steps.details[n], size.inner().saturating_sub(NAME + 2));
            body.push(line.add(ink, format!(" {}", pad(name, NAME))).dim(detail));
        }
        body.push(Line::new());
        let Some((why, cursor)) = failed else {
            return self.frame(ONE, WAIT_KEYS, body);
        };
        let mut why = message(Ink::Bad, why, size, 3);
        why.resize(3, Line::new());
        body.extend(why);
        for (n, label) in ["Retry", "Back to settings"].into_iter().enumerate() {
            body.push(mark(n == cursor).add(emphasis(n == cursor), label));
        }
        self.frame(ONE, PICK_KEYS, body)
    }

    async fn apply(&self, screen: &mut Screen, is_saved: &Cell<bool>) -> Go<Applied> {
        loop {
            let steps = RefCell::new(Steps::default());
            let view = |size: Size, sign| self.apply_frame(size, &steps.borrow(), sign, None);
            let ended = screen.wait(view, Box::pin(self.plan.apply(&steps))).await;
            is_saved.set(is_saved.get() || steps.borrow().is_saved);
            let why = match ended {
                Waited::Done(Ok(applied)) => return Go::To(applied),
                Waited::Done(Err(why)) => why,
                Waited::Back => return Go::Back,
                Waited::Quit => return Go::Quit,
            };
            let steps = steps.into_inner();
            let mut cursor = 0;
            loop {
                let view = |size| self.apply_frame(size, &steps, ' ', Some((&why, cursor)));
                match screen.key(view).await {
                    Key::Enter if cursor == 0 => break,
                    Key::Enter | Key::Esc => return Go::Back,
                    Key::Quit => return Go::Quit,
                    key => cursor = moved(key, cursor, 2),
                }
            }
        }
    }
}

// Screen 2 --------------------------------------------------------------------

struct Finish<'a> {
    wizard: &'a Wizard,
    applied: &'a Applied,
    links: RefCell<Vec<LinkOf>>,
}

impl<'a> Finish<'a> {
    fn new(wizard: &'a Wizard, applied: &'a Applied, known: &[LinkOf]) -> Self {
        // why: somebody who went back and came here again already connected these
        let link = |client| {
            let known = known.iter().find(|(other, _)| *other == client);
            known.cloned().unwrap_or((client, Link::Off))
        };
        let clients = wizard.plan.clients.iter().filter(|_| applied.is_open);
        Self {
            links: RefCell::new(clients.map(|client| link(*client)).collect()),
            wizard,
            applied,
        }
    }

    fn checked(&self) -> usize {
        let links = self.links.borrow();
        links.iter().filter(|(_, link)| *link == Link::On).count()
    }

    /// The ways out of the setup, the usual one first.
    fn actions(&self) -> Vec<(End, String, &'static str)> {
        let plan = &self.wizard.plan;
        let clients = match self.checked() {
            0 => String::new(),
            n => format!("Connect {n} client{} & ", plural(n)),
        };
        let label = |alone: &str, after: &str| {
            if clients.is_empty() {
                alone.to_string()
            } else {
                format!("{clients}{after}")
            }
        };
        let runs = if room::is_here(self.applied.url()) {
            "it keeps running in the background"
        } else {
            ""
        };
        let later = "open it later with: helmroom open";
        match plan.open_with() {
            OpenWith::Desktop => vec![
                (
                    End::Open(OpenWith::Desktop),
                    label("Launch Helmroom", "launch Helmroom"),
                    "the desktop app; it keeps running in the background",
                ),
                (End::Finish, label("Finish for now", "finish"), later),
            ],
            OpenWith::Browser => vec![
                (
                    End::Open(OpenWith::Browser),
                    label("Open Helmroom in your browser", "open Helmroom"),
                    runs,
                ),
                (End::Finish, label("Finish for now", "finish"), later),
            ],
            OpenWith::Terminal => {
                let mut ways = vec![(End::Finish, label("Finish", "finish"), runs)];
                let url = self.applied.url();
                if plan.windows().problem(OpenWith::Browser, url).is_none() {
                    ways.push((
                        End::Open(OpenWith::Browser),
                        label("Open it in your browser once", "open it once"),
                        "",
                    ));
                }
                ways
            }
        }
    }

    fn notes(&self, cursor: usize, size: Size) -> Vec<Line> {
        let links = self.links.borrow();
        if let Some((client, Link::Failed(_))) = links.get(cursor) {
            let text = format!("By hand: {}", client.by_hand(&self.applied.mcp()));
            return message(Ink::Warn, &text, size, 2);
        }
        let text = if !self.applied.is_open {
            "This Helmroom asks AI clients for a token. See: helmroom mcp config --help".to_string()
        } else if links.is_empty() {
            format!("None found here. For a first Captain: helmroom {FIRST_CAPTAIN}")
        } else {
            "A client you check here can start Captains and talk to them for you.".to_string()
        };
        message(Ink::Dim, &text, size, 2)
    }

    fn frame(&self, size: Size, cursor: usize, busy: Option<(usize, char)>) -> Frame {
        let links = self.links.borrow();
        let tools = self.wizard.plan.ready_tools().len();
        let tools = match tools {
            0 => "no AI tools yet".to_string(),
            n => format!("{n} AI tool{}", plural(n)),
        };
        let ready = format!(" · {tools} · {}", captains(self.applied.captains));
        let note = self.wizard.plan.override_note();
        let mut body = vec![
            Line::new()
                .add(Ink::Good, "  ✓")
                .bold(" Helmroom ready")
                .plain(ready),
            Line::new()
                .dim("  Web  ")
                .plain(self.applied.url())
                .dim("   ·   MCP  ")
                .plain(self.applied.mcp()),
            note.map_or_else(Line::new, |note| {
                let room = size.inner().saturating_sub(2);
                Line::new().add(Ink::Warn, format!("  ! {}", clip(&note, room)))
            }),
            Line::new()
                .bold("  Add Helmroom to your AI clients")
                .dim("   optional"),
        ];
        for (n, (client, link)) in links.iter().enumerate() {
            let row = mark(n == cursor);
            let row = match (link, busy) {
                (Link::On, Some((now, sign))) if now == n => row.accent(format!(" {sign}  ")),
                (Link::On, _) => row.add(Ink::Good, "[x] "),
                (Link::Off, _) => row.dim("[ ] "),
                (Link::Done, _) => row.add(Ink::Good, " ✓  "),
                (Link::Failed(_), _) => row.add(Ink::Bad, " ✗  "),
            };
            let row = row.add(emphasis(n == cursor), pad(client.name(), 14));
            body.push(match link {
                Link::Done => row.add(Ink::Good, "connected"),
                Link::Failed(why) => row.add(Ink::Bad, clip(why, size.inner().saturating_sub(20))),
                Link::Off | Link::On => row,
            });
        }
        let mut notes = self.notes(cursor, size);
        notes.resize(2, Line::new());
        body.extend(notes);
        for (n, (_, text, note)) in (links.len()..).zip(self.actions()) {
            let line = mark(n == cursor).add(emphasis(n == cursor), text);
            body.push(line.dim(format!("   {note}")));
        }
        let keys = if busy.is_some() {
            WAIT_KEYS
        } else {
            CONNECT_KEYS
        };
        self.wizard.frame(TWO, keys, body)
    }

    /// Adds Helmroom to every checked client. Returns the first one that refused.
    async fn connect(&self, now: &Cell<usize>) -> Option<usize> {
        let count = self.links.borrow().len();
        let mut failed = None;
        for n in 0..count {
            let (client, link) = self.links.borrow()[n].clone();
            if link != Link::On {
                continue;
            }
            now.set(n);
            let link = match client.connect(&self.applied.mcp()).await {
                Ok(()) => Link::Done,
                Err(why) => {
                    failed = failed.or(Some(n));
                    Link::Failed(why)
                }
            };
            self.links.borrow_mut()[n].1 = link;
        }
        failed
    }

    async fn run(&self, screen: &mut Screen) -> Go<End> {
        let count = self.links.borrow().len();
        let ways = self.actions().len();
        let mut cursor = count;
        loop {
            match screen.key(|size| self.frame(size, cursor, None)).await {
                Key::Char(' ') | Key::Enter if cursor < count => {
                    let link = &mut self.links.borrow_mut()[cursor].1;
                    *link = match link {
                        Link::On => Link::Off,
                        Link::Done => Link::Done,
                        Link::Off | Link::Failed(_) => Link::On,
                    };
                }
                Key::Enter => {
                    if self.checked() > 0 {
                        let now = Cell::new(0);
                        let view =
                            |size: Size, sign| self.frame(size, cursor, Some((now.get(), sign)));
                        match screen.wait(view, self.connect(&now)).await {
                            Waited::Done(None) => {}
                            Waited::Done(Some(failed)) => {
                                cursor = failed;
                                continue;
                            }
                            Waited::Back => continue,
                            Waited::Quit => return Go::Quit,
                        }
                    }
                    let way = self.actions().into_iter().nth(cursor - count);
                    return Go::To(way.map_or(End::Finish, |(end, ..)| end));
                }
                Key::Esc => return Go::Back,
                Key::Quit => return Go::Quit,
                key => cursor = moved(key, cursor, count + ways),
            }
        }
    }
}

// End -------------------------------------------------------------------------

type Saved = Option<(Applied, Vec<LinkOf>)>;

/// Goes through the screens. Returns what was applied last, also when somebody quits later.
async fn screens(wizard: &mut Wizard, screen: &mut Screen, is_saved: &Cell<bool>) -> (Saved, End) {
    let mut done: Saved = None;
    loop {
        let badge = wizard.badge;
        let view = |size: Size, sign: char| Frame {
            footer: "Esc quit",
            ..wait_frame(badge, ONE, sign, "Looking for AI tools and Helmroom", size)
        };
        match screen.wait(view, Box::pin(wizard.plan.survey())).await {
            Waited::Done(()) => {}
            Waited::Back | Waited::Quit => return (done, End::Finish),
        }
        if let Some((applied, _)) = &done {
            // why: somebody who comes back sees the address that was just saved, also where the environment names another one
            let same = |c: &Candidate| crate::config::is_same_url(&c.url, applied.url());
            let plan = &mut wizard.plan;
            plan.chosen = plan
                .candidates
                .iter()
                .position(same)
                .unwrap_or_else(|| preselect(&plan.candidates));
        }
        let applied = loop {
            match wizard.review(screen).await {
                Go::To(()) => {}
                Go::Back | Go::Quit => return (done, End::Finish),
            }
            match wizard.apply(screen, is_saved).await {
                Go::To(applied) => break applied,
                Go::Back => {}
                Go::Quit => return (done, End::Finish),
            }
        };
        let is_same = |(before, _): &&(Applied, Vec<LinkOf>)| before.url() == applied.url();
        let known = done
            .as_ref()
            .filter(is_same)
            .map(|(_, links)| links.clone());
        // why: what this setup started now runs, and the frame of the next review has to say so
        for target in &mut wizard.plan.candidates {
            if target.url == applied.url() {
                target.found = Found::Running(Room {
                    version: applied.version.clone(),
                    captains: Some(applied.captains),
                });
            }
        }
        let finish = Finish::new(wizard, &applied, &known.unwrap_or_default());
        let go = finish.run(screen).await;
        let links = finish.links.into_inner();
        match go {
            Go::To(end) => return (Some((applied, links)), end),
            Go::Quit => return (Some((applied, links)), End::Finish),
            Go::Back => {
                let plan = &mut wizard.plan;
                plan.saved = Some(applied.config.clone());
                plan.broken = None;
                (plan.project_dir, plan.open_with) = (None, None);
                done = Some((applied, links));
            }
        }
    }
}

/// What stays on the screen when somebody leaves before the end: how to go on.
fn stopped(is_saved: bool, off_path: Option<&str>) -> Vec<Line> {
    let title = if is_saved {
        let text = " Your settings are saved, but Helmroom was not checked yet.";
        Line::new().add(Ink::Warn, "!").plain(text)
    } else {
        Line::new().plain("Setup stopped, and no settings were changed.")
    };
    let mut lines = vec![
        title,
        Line::new().dim("  Continue ").plain("helmroom setup"),
    ];
    lines.extend(off_path.map(path_line));
    lines
}

pub(crate) async fn run(plan: Plan, options: &SetupOptions) -> Result<u8, CaptainError> {
    let is_mine = options.installed_version.as_deref() == Some(env!("CARGO_PKG_VERSION"));
    let mut wizard = Wizard {
        plan,
        badge: if is_mine {
            "installed, signature verified"
        } else {
            ""
        },
    };
    let mut screen = Screen::enter().map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("This terminal cannot show the setup: {err}"),
            "Run `helmroom setup --non-interactive` instead.",
        )
    })?;
    let is_saved = Cell::new(false);
    let (done, end) = Box::pin(screens(&mut wizard, &mut screen, &is_saved)).await;
    let has_colour = screen.has_colour();
    // why: from here on everything is printed on the normal screen and stays there
    drop(screen);
    let off_path = options.path_hint.clone().or_else(folder_off_path);
    if options.installed_version.is_some() {
        // why: the installer's own lines are right above
        crate::print_out("");
    }
    let lines = match done {
        Some((applied, links)) => {
            let opened = match end {
                End::Open(with) => launch(applied.url(), Some(with)),
                End::Finish => LaunchOutcome::None,
            };
            let note = wizard.plan.override_note();
            summary(
                &applied,
                &links,
                note.as_deref(),
                opened,
                off_path.as_deref(),
            )
        }
        None => stopped(is_saved.get(), off_path.as_deref()),
    };
    for line in lines {
        crate::print_out(&line.paint(has_colour));
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use helmroom_core::provider::ProviderPlan;

    use super::*;
    use crate::config::{ClientConfig, OpenWith, default_url};
    use crate::connect::Client;
    use crate::open_cmd::Windows;
    use crate::tui::{BODY, ROWS as FRAME_ROWS};

    const SIZES: [(usize, usize); 6] =
        [(160, 19), (90, 28), (80, 24), (80, 18), (78, 16), (60, 16)];
    const SMALL: (usize, usize) = (78, 16);
    const TEAM: &str = "https://team.example:7710";

    fn running(captains: Option<usize>) -> Found {
        Found::Running(Room {
            version: env!("CARGO_PKG_VERSION").to_string(),
            captains,
        })
    }

    fn target(origin: Origin, url: &str, found: Found) -> Candidate {
        Candidate {
            origin,
            url: url.to_string(),
            token: None,
            found,
        }
    }

    fn tool(plan: ProviderPlan, is_here: bool, is_signed_in: bool) -> Tool {
        Tool {
            plan,
            program: is_here.then(|| "/usr/bin/tool".into()),
            is_signed_in,
        }
    }

    fn wizard(candidates: Vec<Candidate>) -> Wizard {
        Wizard {
            badge: "installed, signature verified",
            plan: Plan {
                chosen: preselect(&candidates),
                candidates,
                tools: vec![
                    tool(ProviderPlan::Claude, true, true),
                    tool(ProviderPlan::Codex, true, true),
                    tool(ProviderPlan::Gemini, true, false),
                    tool(ProviderPlan::Grok, false, false),
                    tool(ProviderPlan::OpenCode, false, false),
                    tool(ProviderPlan::OpenRouter, false, false),
                ],
                clients: Client::ALL.to_vec(),
                windows: Some(Windows {
                    has_desktop_app: true,
                    has_screen: true,
                }),
                ..Plan::default()
            },
        }
    }

    fn fresh() -> Wizard {
        wizard(vec![target(Origin::New, &default_url(), Found::Startable)])
    }

    /// The longest of everything.
    fn crowded() -> Wizard {
        let long = format!("https://{}.example:7710", "a-long-host-name".repeat(6));
        let mut wizard = wizard(vec![
            target(Origin::Env, &long, running(Some(1234))),
            target(
                Origin::File,
                TEAM,
                Found::Down("it does not answer ".repeat(20)),
            ),
            target(Origin::Local, &default_url(), running(None)),
            target(Origin::New, "http://127.0.0.1:7711", Found::Startable),
            target(Origin::Typed, "https://typed.example", running(Some(0))),
        ]);
        for tool in &mut wizard.plan.tools {
            (tool.program, tool.is_signed_in) = (Some("/usr/bin/tool".into()), true);
        }
        wizard.plan.env_url = Some("https://elsewhere.example".to_string());
        wizard.plan.project_dir = Some(Some(format!("/{}", "李".repeat(120)).into()));
        wizard.plan.busy_port = Some(7710);
        wizard
    }

    fn applied(url: &str) -> Applied {
        Applied {
            config: ClientConfig {
                url: url.to_string(),
                ..ClientConfig::default()
            },
            path: "/x/config.toml".into(),
            version: "1.0.0".to_string(),
            is_new: true,
            captains: 3,
            mcp_tools: 40,
            is_open: true,
        }
    }

    fn text(frame: &Frame, (cols, rows): (usize, usize)) -> String {
        assert!(
            frame.body.len() <= BODY,
            "{} rows: {frame:?}",
            frame.body.len()
        );
        let shown = frame.rows(Size { cols, rows });
        assert_eq!(shown.len(), FRAME_ROWS);
        assert!(rows >= shown.len());
        for row in &shown {
            assert!(
                row.width() <= cols,
                "{} of {cols}: {}",
                row.width(),
                row.text()
            );
        }
        if let Some((row, col)) = frame.cursor {
            assert!(row < BODY && col < cols);
        }
        shown.iter().map(|row| row.text() + "\n").collect()
    }

    fn review(wizard: &Wizard, cursor: usize) -> String {
        let (cols, rows) = SMALL;
        text(
            &wizard.review_frame(Size { cols, rows }, cursor, None),
            SMALL,
        )
    }

    #[test]
    fn every_screen_fits_every_size_and_shows_no_secret() {
        let wizard = crowded();
        let long = "a reason that goes on and on ".repeat(20);
        let applied = applied(&wizard.plan.url());
        let finish = Finish::new(&wizard, &applied, &[]);
        *finish.links.borrow_mut() = vec![
            (Client::ClaudeCode, Link::Done),
            (Client::Codex, Link::On),
            (Client::Cursor, Link::Failed(long.clone())),
        ];
        let mut steps = Steps {
            now: 1,
            ..Steps::default()
        };
        steps.details[1].clone_from(&long);
        for (cols, rows) in SIZES {
            let size = Size { cols, rows };
            let mut frames = vec![
                wizard.apply_frame(size, &steps, '⠋', None),
                wizard.apply_frame(size, &steps, ' ', Some((&long, 0))),
                wait_frame(
                    wizard.badge,
                    ONE,
                    '⠋',
                    "Looking for AI tools and Helmroom",
                    size,
                ),
            ];
            for cursor in 0..7 {
                frames.push(wizard.review_frame(size, cursor, None));
                frames.push(wizard.review_frame(size, cursor, Some(&long)));
                frames.push(wizard.tools_frame(size, cursor));
                frames.push(wizard.address_frame(size, cursor, None));
                frames.push(wizard.address_frame(size, cursor, Some(&long)));
                frames.push(wizard.window_frame(size, cursor, None));
                frames.push(wizard.window_frame(size, cursor, Some(&long)));
                frames.push(finish.frame(size, cursor, None));
                frames.push(finish.frame(size, cursor, Some((1, '⠋'))));
            }
            let secrets: [Secret; 2] = [password_in, |typed| 0..typed.len()];
            for secret in secrets {
                let input = Input {
                    title: "Access token",
                    hint: "Such as",
                    label: "Token",
                    secret,
                };
                let editor = Editor::new(&format!("https://me:{}", "hunter2".repeat(40)));
                frames.push(wizard.input_frame(size, &input, &editor, Some(&long)));
            }
            for frame in frames {
                let shown = text(&frame, (cols, rows));
                assert!(!shown.contains("hunter2"), "{shown}");
                assert!(
                    shown.contains("Set up · ") && shown.contains("Esc "),
                    "{shown}"
                );
            }
        }
    }

    #[test]
    fn leaving_early_says_how_to_go_on() {
        for (is_saved, first) in [
            (false, "no settings were changed"),
            (true, "settings are saved"),
        ] {
            let text: Vec<String> = stopped(is_saved, Some("/x/bin"))
                .iter()
                .map(Line::text)
                .collect();
            assert!(text[0].contains(first), "{text:?}");
            assert_eq!(text[1], "  Continue helmroom setup");
            assert!(text[2].starts_with("  PATH     "), "{text:?}");
            assert_eq!(stopped(is_saved, None).len(), 2);
        }
    }

    #[test]
    fn the_usual_way_is_one_enter() {
        let wizard = fresh();
        assert_eq!(wizard.plan.blocked(), None);
        let shown = review(&wizard, 0);
        for part in [
            "▸ Continue with these settings",
            "AI tools         Claude, Codex ready · 1 more needs a sign-in",
            "Daemon address   http://127.0.0.1:7710 · starts when you continue",
            "Project folder   Not set",
            "After setup      Open Helmroom",
            "✓ installed, signature verified",
            "save this and start Helmroom",
        ] {
            assert!(shown.contains(part), "no {part} in\n{shown}");
        }
        let there = wizard_with_captains(3);
        assert!(review(&there, 0).contains("http://127.0.0.1:7710 · running · 3 Captains"));
    }

    fn wizard_with_captains(count: usize) -> Wizard {
        wizard(vec![target(
            Origin::Local,
            &default_url(),
            running(Some(count)),
        )])
    }

    #[test]
    fn an_address_somebody_configured_is_never_swapped_for_another() {
        let other = || target(Origin::Local, &default_url(), running(Some(9)));
        for origin in [Origin::Env, Origin::File, Origin::EnvAndFile, Origin::Typed] {
            let down = Found::Down("team.example does not answer".to_string());
            let wizard = wizard(vec![target(origin, TEAM, down), other()]);
            assert_eq!(wizard.plan.chosen, 0, "{origin:?}");
            let shown = review(&wizard, 2);
            assert!(
                shown.contains("▸ Daemon address   ! Unreachable: team.example does not answer"),
                "{shown}"
            );
            assert!(shown.contains("choose another address"), "{shown}");
            assert!(wizard.plan.blocked().is_some());
        }
        assert_eq!(preselect(&[other()]), 0);
        let locked = wizard(vec![target(Origin::File, TEAM, running(None)), other()]);
        assert_eq!(locked.plan.chosen, 0);
        assert!(review(&locked, 2).contains("! It asks for an access token"));
    }

    #[test]
    fn what_the_environment_overrides_is_visible_before_saving() {
        let mut wizard = fresh();
        wizard.plan.env_url = Some("http://127.0.0.1:9000".to_string());
        let shown = review(&wizard, 0);
        assert!(shown.contains("! overridden by HELMROOM_URL"), "{shown}");
        assert!(
            shown.contains("HELMROOM_URL in your environment overrides"),
            "{shown}"
        );
        wizard.plan.env_url = Some("http://localhost:7710/".to_string());
        assert!(
            !review(&wizard, 0).contains("overrid"),
            "the same address is no override"
        );
        wizard.plan.given_token = Some(Token::Env("a".into()));
        wizard.plan.candidates[0].token = Some(Token::New("b".into()));
        assert!(review(&wizard, 0).contains("HELMROOM_TOKEN in your environment overrides"));
    }

    #[test]
    fn running_it_again_says_what_enter_does() {
        let mut wizard = wizard_with_captains(3);
        assert_eq!(wizard.plan.action(), "Continue with these settings");
        wizard.plan.saved = Some(ClientConfig::default());
        assert_eq!(wizard.plan.action(), "Keep current settings");
        wizard.plan.open_with = Some(OpenWith::Browser);
        assert_eq!(wizard.plan.action(), "Save changes");
        wizard.plan.open_with = None;
        wizard.plan.project_dir = Some(Some("/code".into()));
        assert_eq!(wizard.plan.action(), "Save changes");
        wizard.plan.project_dir = None;
        wizard.choose("http://127.0.0.1:7800".into(), None, Found::Startable);
        assert_eq!(wizard.plan.action(), "Save changes");
        assert_eq!(wizard.plan.url(), "http://127.0.0.1:7800");
        // Nothing but an unreadable file is there, so saving is always a change.
        wizard.plan.saved = None;
        wizard.plan.broken = Some("line 3".into());
        assert_eq!(wizard.plan.action(), "Save changes");
        assert!(review(&wizard, 0).contains("config.toml.bak"));
    }

    #[test]
    fn the_last_screen_changes_nothing_until_a_client_is_checked() {
        let wizard = wizard_with_captains(3);
        let applied = applied(&default_url());
        let finish = Finish::new(&wizard, &applied, &[]);
        let (cols, rows) = SMALL;
        let shown = |cursor| text(&finish.frame(Size { cols, rows }, cursor, None), SMALL);
        let first = shown(3);
        for part in [
            "✓ Helmroom ready · 2 AI tools · 3 Captains",
            "Web  http://127.0.0.1:7710   ·   MCP  http://127.0.0.1:7710/mcp",
            "    [ ] Claude Code",
            "    [ ] Codex",
            "    [ ] Cursor",
            "  ▸ Launch Helmroom   the desktop app; it keeps running in the background",
            "    Finish for now   open it later with: helmroom open",
        ] {
            assert!(first.contains(part), "no {part} in\n{first}");
        }
        finish.links.borrow_mut()[0].1 = Link::On;
        finish.links.borrow_mut()[1].1 = Link::On;
        let checked = shown(3);
        assert!(checked.contains("[x] Claude Code"), "{checked}");
        assert!(
            checked.contains("▸ Connect 2 clients & launch Helmroom"),
            "{checked}"
        );
        finish.links.borrow_mut()[1].1 = Link::Failed("no".into());
        let failed = shown(1);
        assert!(
            failed.contains("By hand: codex mcp add helmroom --url http://127.0.0.1:7710/mcp"),
            "{failed}"
        );

        // Somebody who goes back and comes here again already connected this one.
        let again = Finish::new(&wizard, &applied, &[(Client::Cursor, Link::Done)]);
        assert!(again.links.borrow().contains(&(Client::Cursor, Link::Done)));
        // A client could not use a Helmroom that asks for a token, so none is offered.
        let locked = Applied {
            is_open: false,
            ..applied.clone()
        };
        let locked = Finish::new(&wizard, &locked, &[]).frame(Size { cols, rows }, 0, None);
        let locked = text(&locked, SMALL);
        assert!(!locked.contains("[ ]") && locked.contains("asks AI clients for a token"));
    }

    #[test]
    fn every_window_says_what_happens_with_it() {
        let mut wizard = wizard_with_captains(0);
        let applied = applied(&default_url());
        let first = |wizard: &Wizard| Finish::new(wizard, &applied, &[]).actions()[0].1.clone();
        assert_eq!(first(&wizard), "Launch Helmroom");
        wizard.plan.open_with = Some(OpenWith::Browser);
        assert_eq!(first(&wizard), "Open Helmroom in your browser");
        wizard.plan.open_with = Some(OpenWith::Terminal);
        assert_eq!(first(&wizard), "Finish");
        // Without a screen there is nothing to open it in.
        wizard.plan.open_with = None;
        wizard.plan.windows = Some(Windows {
            has_desktop_app: true,
            has_screen: false,
        });
        assert_eq!(first(&wizard), "Finish");
        assert_eq!(Finish::new(&wizard, &applied, &[]).actions().len(), 1);
    }
}
