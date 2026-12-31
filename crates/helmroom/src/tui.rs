//! One frame on the alternate screen, drawn again from row 1 on every key and every resize.
//!
//! A frame has 16 rows: header, line, 12 rows of body, line, footer. Every row is cut to the window by
//! display width, and placed by its row number, so nothing can wrap or scroll.

use std::{
    future::Future,
    io::{self, Write as _},
    time::Duration,
};

use tokio::sync::mpsc::UnboundedReceiver;
use unicode_width::UnicodeWidthChar;

const BRAND_MARK: &str = "☸";
const BRAND_SLUG: &str = "helmroom";
const BRAND_TITLE: &str = "Helmroom";

pub const ROWS: usize = 16;
pub const BODY: usize = ROWS - 4;
const MIN_COLS: usize = 60;
const MAX_COLS: usize = 88;
const TICK: Duration = Duration::from_millis(100);
const SPINNER: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];

// Text ------------------------------------------------------------------------

pub fn char_width(c: char) -> usize {
    c.width().unwrap_or(0)
}

pub fn width(text: &str) -> usize {
    text.chars().map(char_width).sum()
}

/// Cuts `text` to `cols` columns, with `…` in place of what is missing.
pub fn clip(text: &str, cols: usize) -> String {
    if width(text) <= cols {
        return text.to_string();
    }
    let mut used = 0;
    let mut kept: String = text
        .chars()
        .take_while(|c| {
            used += char_width(*c);
            used < cols
        })
        .collect();
    if cols > 0 {
        kept.push('…');
    }
    kept
}

pub fn pad(text: &str, cols: usize) -> String {
    let text = clip(text, cols);
    let gap = cols - width(&text);
    text + &" ".repeat(gap)
}

/// Breaks `text` at spaces into at most `rows` rows. Only a word wider than a row is broken itself.
pub fn wrap(text: &str, cols: usize, rows: usize) -> Vec<String> {
    let mut done: Vec<String> = Vec::new();
    let mut row = String::new();
    for word in text.split_whitespace() {
        let mut word = word.to_string();
        if !row.is_empty() && width(&row) + 1 + width(&word) > cols {
            done.push(std::mem::take(&mut row));
        }
        while width(&word) > cols {
            let mut used = 0;
            let fits = word.chars().take_while(|c| {
                used += char_width(*c);
                used <= cols
            });
            let head: String = fits.collect();
            if head.is_empty() {
                break;
            }
            word = word[head.len()..].to_string();
            done.push(head);
        }
        if !row.is_empty() {
            row.push(' ');
        }
        row += &word;
    }
    if !row.is_empty() {
        done.push(row);
    }
    if done.len() > rows {
        let rest = done.split_off(rows.saturating_sub(1)).join(" ");
        done.push(clip(&rest, cols));
    }
    done
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ink {
    Plain,
    Bold,
    Dim,
    Accent,
    Good,
    Warn,
    Bad,
}

impl Ink {
    fn code(self) -> &'static str {
        match self {
            Self::Plain => "",
            Self::Bold => "1",
            Self::Dim => "2",
            Self::Accent => "1;38;5;202",
            Self::Good => "32",
            Self::Warn => "33",
            Self::Bad => "91",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Line(Vec<(Ink, String)>);

impl Line {
    pub fn new() -> Self {
        Self::default()
    }

    /// Names out of external configs or databases may hold control characters, which must never reach the terminal.
    pub fn add(mut self, ink: Ink, text: impl AsRef<str>) -> Self {
        self.0.push((
            ink,
            text.as_ref().chars().filter(|c| !c.is_control()).collect(),
        ));
        self
    }

    pub fn plain(self, text: impl AsRef<str>) -> Self {
        self.add(Ink::Plain, text)
    }
    pub fn bold(self, text: impl AsRef<str>) -> Self {
        self.add(Ink::Bold, text)
    }
    pub fn dim(self, text: impl AsRef<str>) -> Self {
        self.add(Ink::Dim, text)
    }
    pub fn accent(self, text: impl AsRef<str>) -> Self {
        self.add(Ink::Accent, text)
    }

    pub fn width(&self) -> usize {
        self.0.iter().map(|(_, text)| width(text)).sum()
    }

    #[cfg(test)]
    pub fn text(&self) -> String {
        self.0.iter().map(|(_, text)| text.as_str()).collect()
    }

    fn clip(self, cols: usize) -> Self {
        if self.width() <= cols {
            return self;
        }
        let mut left = cols;
        let mut kept = Vec::new();
        for (ink, text) in self.0 {
            if width(&text) >= left {
                kept.push((ink, clip(&(text + "  "), left)));
                break;
            }
            left -= width(&text);
            kept.push((ink, text));
        }
        Self(kept)
    }

    pub fn paint(&self, has_colour: bool) -> String {
        let paint = |(ink, text): &(Ink, String)| match ink.code() {
            code if has_colour && !code.is_empty() => format!("\x1b[{code}m{text}\x1b[0m"),
            _ => text.clone(),
        };
        self.0.iter().map(paint).collect()
    }
}

/// The start of a row that can be selected.
pub fn mark(is_selected: bool) -> Line {
    Line::new().accent(if is_selected { "  ▸ " } else { "    " })
}

// Frame -----------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct Frame {
    pub badge: &'static str,
    pub place: &'static str,
    pub body: Vec<Line>,
    pub footer: &'static str,
    /// Row in the body and column of the text cursor.
    pub cursor: Option<(usize, usize)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub cols: usize,
    pub rows: usize,
}

impl Size {
    fn is_enough(self) -> bool {
        self.cols >= MIN_COLS && self.rows >= ROWS
    }

    /// Columns between the margins.
    pub fn inner(self) -> usize {
        self.cols.min(MAX_COLS).saturating_sub(4)
    }
}

impl Frame {
    /// The rows of the whole window from the top. None is wider than the window.
    pub fn rows(&self, size: Size) -> Vec<Line> {
        if !size.is_enough() {
            let now = format!("This window is {}×{}.", size.cols, size.rows);
            let need = format!("{BRAND_TITLE} needs {MIN_COLS}×{ROWS}. Make it larger.");
            let brand = format!("{BRAND_MARK} {BRAND_SLUG}");
            let rows = [
                Line::new().accent(brand),
                Line::new().plain(now),
                Line::new().plain(need),
            ];
            let rows = rows.into_iter().chain([Line::new().dim("Ctrl+C quit")]);
            return rows
                .take(size.rows)
                .map(|row| row.clip(size.cols))
                .collect();
        }
        debug_assert!(
            self.body.len() <= BODY,
            "{} rows: {:?}",
            self.body.len(),
            self.body
        );
        let cols = size.cols.min(MAX_COLS);
        let edge = || Line::new().dim("─".repeat(cols));
        let head = Line::new()
            .accent(format!("  {BRAND_MARK} {BRAND_SLUG}"))
            .dim(concat!(" ", env!("CARGO_PKG_VERSION")));
        let badge = match self.badge {
            "" => head.clone(),
            badge => head.clone().add(Ink::Good, "   ✓ ").dim(badge),
        };
        let head = if badge.width() + width(self.place) + 4 <= cols {
            badge
        } else {
            head
        };
        let gap = cols.saturating_sub(head.width() + width(self.place) + 2);
        let mut rows = vec![head.plain(" ".repeat(gap)).dim(self.place), edge()];
        rows.extend(self.body.iter().take(BODY).cloned());
        rows.resize(ROWS - 2, Line::new());
        rows.extend([edge(), Line::new().dim(format!("  {}", self.footer))]);
        rows.into_iter().map(|row| row.clip(cols)).collect()
    }

    /// Everything the terminal needs to show this frame, whatever it showed before.
    fn paint(&self, size: Size, has_colour: bool) -> String {
        let mut out = String::from("\x1b[?2026h\x1b[?25l\x1b[H\x1b[2J");
        for (n, row) in (1..).zip(self.rows(size)) {
            out += &format!("\x1b[{n};1H{}", row.paint(has_colour));
        }
        if let Some((row, col)) = self.cursor.filter(|_| size.is_enough()) {
            out += &format!("\x1b[{};{}H\x1b[?25h", row + 3, col.min(size.cols - 1) + 1);
        }
        out + "\x1b[?2026l"
    }
}

// Keys ------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    not(unix),
    expect(dead_code, reason = "no key is read where the screens cannot be shown")
)]
pub enum Key {
    Char(char),
    Enter,
    Esc,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    Backspace,
    Delete,
    ClearLine,
    /// Ctrl+C, Ctrl+D, or a terminal that went away.
    Quit,
}

/// Turns bytes into keys. An Esc counts as a key of its own only once nothing follows it.
#[cfg(unix)]
#[derive(Default)]
struct Keys {
    waiting: Vec<u8>,
}

#[cfg(unix)]
impl Keys {
    fn feed(&mut self, bytes: &[u8]) -> Vec<Key> {
        self.waiting.extend(bytes);
        let mut keys = Vec::new();
        while let Some((used, key)) = Self::first(&self.waiting) {
            self.waiting.drain(..used);
            keys.extend(key);
        }
        keys
    }

    /// Nothing came for a while.
    fn rest(&mut self) -> Option<Key> {
        let is_esc = self.waiting.first() == Some(&0x1b);
        self.waiting.clear();
        is_esc.then_some(Key::Esc)
    }

    /// The first key and its length, or `None` while bytes are missing.
    fn first(bytes: &[u8]) -> Option<(usize, Option<Key>)> {
        let first = *bytes.first()?;
        let one = |key| Some((1, Some(key)));
        match first {
            3 | 4 => one(Key::Quit),
            b'\r' | b'\n' => one(Key::Enter),
            127 | 8 => one(Key::Backspace),
            21 => one(Key::ClearLine),
            1 => one(Key::Home),
            5 => one(Key::End),
            0x1b => match *bytes.get(1)? {
                b'[' | b'O' => {
                    let end = 2 + bytes[2..].iter().position(|b| (0x40..=0x7e).contains(b))?;
                    let key = match (&bytes[2..end], bytes[end]) {
                        (_, b'A') => Some(Key::Up),
                        (_, b'B') => Some(Key::Down),
                        (_, b'C') => Some(Key::Right),
                        (_, b'D') => Some(Key::Left),
                        (_, b'H') | (b"1" | b"7", b'~') => Some(Key::Home),
                        (_, b'F') | (b"4" | b"8", b'~') => Some(Key::End),
                        (b"3", b'~') => Some(Key::Delete),
                        _ => None,
                    };
                    Some((end + 1, key))
                }
                0x1b => one(Key::Esc),
                // Alt with a letter.
                _ => Some((2, None)),
            },
            0..0x20 => Some((1, None)),
            _ => {
                let long = match first {
                    0..0x80 => 1,
                    0xc0..0xe0 => 2,
                    0xe0..0xf0 => 3,
                    0xf0..0xf8 => 4,
                    _ => return Some((1, None)),
                };
                let raw = bytes.get(..long)?;
                match std::str::from_utf8(raw).ok().and_then(|s| s.chars().next()) {
                    Some(c) if !c.is_control() => Some((long, Some(Key::Char(c)))),
                    Some(_) => Some((long, None)),
                    None => Some((1, None)),
                }
            }
        }
    }
}

// Text input ------------------------------------------------------------------

/// One line of text with a cursor that counts characters.
#[derive(Debug, Clone, Default)]
pub struct Editor {
    text: Vec<char>,
    at: usize,
}

impl Editor {
    pub fn new(text: &str) -> Self {
        let text: Vec<char> = text.chars().filter(|c| !c.is_control()).collect();
        Self {
            at: text.len(),
            text,
        }
    }

    pub fn value(&self) -> String {
        self.text.iter().collect()
    }

    /// Returns whether the key belongs to the editor.
    pub fn press(&mut self, key: Key) -> bool {
        match key {
            Key::Char(c) => {
                self.text.insert(self.at, c);
                self.at += 1;
            }
            Key::Left => self.at = self.at.saturating_sub(1),
            Key::Right => self.at = (self.at + 1).min(self.text.len()),
            Key::Home => self.at = 0,
            Key::End => self.at = self.text.len(),
            Key::Backspace if self.at > 0 => {
                self.at -= 1;
                self.text.remove(self.at);
            }
            Key::Delete if self.at < self.text.len() => {
                self.text.remove(self.at);
            }
            Key::Backspace | Key::Delete => {}
            Key::ClearLine => *self = Self::default(),
            _ => return false,
        }
        true
    }

    /// What to show in `cols` columns, and the column of the cursor in it. Long text scrolls sideways.
    pub fn view(
        &self,
        cols: usize,
        is_secret: impl Fn(&[char]) -> std::ops::Range<usize>,
    ) -> (String, usize) {
        let secret = is_secret(&self.text);
        let shown: Vec<char> = self
            .text
            .iter()
            .enumerate()
            .map(|(n, c)| if secret.contains(&n) { '•' } else { *c })
            .collect();
        let wide = |chars: &[char]| chars.iter().map(|c| char_width(*c)).sum::<usize>();
        // The cursor needs a column behind the last character.
        let mut from = 0;
        while wide(&shown[from..self.at]) >= cols && from < self.at {
            from += 1;
        }
        let mut used = 0;
        let visible = shown[from..].iter().take_while(|c| {
            used += char_width(**c);
            used <= cols
        });
        (visible.collect(), wide(&shown[from..self.at]))
    }
}

/// Masks a password inside a URL while it is being typed (both `user:pass@` and `?password=`).
pub fn password_in(url: &[char]) -> std::ops::Range<usize> {
    let find = |from: usize, what: &str| {
        let what: Vec<char> = what.chars().collect();
        url[from..]
            .windows(what.len())
            .position(|w| w.iter().zip(&what).all(|(a, b)| a.eq_ignore_ascii_case(b)))
    };
    let start = find(0, "://").map_or(0, |at| at + 3);
    let query = url[start..]
        .iter()
        .position(|c| *c == '?')
        .map_or(url.len(), |at| start + at);
    let host = url[start..]
        .iter()
        .rposition(|c| *c == '@')
        .map(|at| start + at);
    if let Some(colon) = url[start..]
        .iter()
        .position(|c| *c == ':')
        .map(|at| start + at + 1)
    {
        match host {
            Some(host) if colon <= host => return colon..host,
            Some(_) => {}
            // `host:5432/name` is a port, not a password; `user:secret` may become a password.
            None => {
                let digits = url[colon..]
                    .iter()
                    .take_while(|c| c.is_ascii_digit())
                    .count();
                let is_port = url.get(colon + digits).is_some_and(|c| *c == '/');
                if !is_port {
                    return colon..url.len();
                }
            }
        }
    }
    match find(query, "password=") {
        Some(at) => {
            let from = query + at + "password=".len();
            let long = url[from..]
                .iter()
                .position(|c| *c == '&')
                .unwrap_or(url.len() - from);
            from..from + long
        }
        None => 0..0,
    }
}

// Screen ----------------------------------------------------------------------

pub enum Waited<T> {
    Done(T),
    Back,
    Quit,
}

/// The alternate screen. Dropping it restores the normal screen and termios, also after a panic.
pub struct Screen {
    keys: UnboundedReceiver<Key>,
    has_colour: bool,
    _terminal: sys::Terminal,
}

impl Screen {
    pub fn enter() -> io::Result<Self> {
        let (send, keys) = tokio::sync::mpsc::unbounded_channel();
        let has_colour = std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty());
        Ok(Self {
            _terminal: sys::Terminal::enter(send)?,
            keys,
            has_colour,
        })
    }

    pub fn has_colour(&self) -> bool {
        self.has_colour
    }

    fn size() -> Size {
        sys::size()
    }

    fn draw(&self, frame: &Frame, size: Size) {
        let mut out = io::stdout().lock();
        let _ = out
            .write_all(frame.paint(size, self.has_colour).as_bytes())
            .and_then(|()| out.flush());
    }

    /// Shows a frame until a key arrives, and redraws cleanly on live terminal resize.
    pub async fn key(&mut self, view: impl Fn(Size) -> Frame) -> Key {
        let mut size = Self::size();
        self.draw(&view(size), size);
        loop {
            match tokio::time::timeout(TICK, self.keys.recv()).await {
                Ok(key) => return key.unwrap_or(Key::Quit),
                Err(_) if Self::size() != size => {
                    size = Self::size();
                    self.draw(&view(size), size);
                }
                Err(_) => {}
            }
        }
    }

    /// Animates a frame until `work` finishes or the user presses Esc/Ctrl+C.
    pub async fn wait<T>(
        &mut self,
        view: impl Fn(Size, char) -> Frame,
        work: impl Future<Output = T>,
    ) -> Waited<T> {
        let mut every = tokio::time::interval(TICK);
        let mut signs = SPINNER.into_iter().cycle();
        tokio::pin!(work);
        loop {
            tokio::select! {
                done = &mut work => return Waited::Done(done),
                key = self.keys.recv() => match key {
                    Some(Key::Quit) | None => return Waited::Quit,
                    Some(Key::Esc) => return Waited::Back,
                    Some(_) => {}
                },
                _ = every.tick() => {
                    let size = Self::size();
                    self.draw(&view(size, signs.next().unwrap_or('·')), size);
                }
            }
        }
    }
}

#[cfg(unix)]
mod sys {
    use std::{
        io::{self, Write as _},
        sync::{
            Arc, Mutex, Once, PoisonError,
            atomic::{AtomicBool, Ordering},
        },
        thread::JoinHandle,
        time::{Duration, Instant},
    };

    use rustix::termios::{
        InputModes, LocalModes, OptionalActions, SpecialCodeIndex, Termios, tcgetattr,
        tcgetwinsize, tcsetattr,
    };
    use tokio::{
        signal::unix::{SignalKind, signal},
        sync::mpsc::UnboundedSender,
    };

    use super::{Key, Keys, Size};

    static BEFORE: Mutex<Option<Termios>> = Mutex::new(None);
    static HOOKS: Once = Once::new();

    /// Idempotent terminal restoration safe for Drop, panic hooks, SIGTERM, and SIGHUP.
    fn restore() {
        let Some(before) = BEFORE.lock().unwrap_or_else(PoisonError::into_inner).take() else {
            return;
        };
        let mut out = io::stdout();
        let _ = out
            .write_all(b"\x1b[?2026l\x1b[0m\x1b[?7h\x1b[?25h\x1b[?1049l")
            .and_then(|()| out.flush());
        let _ = tcsetattr(rustix::stdio::stdin(), OptionalActions::Flush, &before);
    }

    fn hook() {
        let then = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore();
            then(info);
        }));
        for (kind, code) in [(SignalKind::terminate(), 143), (SignalKind::hangup(), 129)] {
            if let Ok(mut signal) = signal(kind) {
                tokio::spawn(async move {
                    signal.recv().await;
                    restore();
                    // why: the caller waits for a key and would never return on its own
                    #[expect(
                        clippy::exit,
                        reason = "the signal asked for it, and the terminal is restored"
                    )]
                    std::process::exit(code);
                });
            }
        }
    }

    pub fn size() -> Size {
        match tcgetwinsize(rustix::stdio::stdout()) {
            Ok(s) if s.ws_col > 0 && s.ws_row > 0 => Size {
                cols: s.ws_col.into(),
                rows: s.ws_row.into(),
            },
            _ => Size { cols: 80, rows: 24 },
        }
    }

    pub struct Terminal {
        is_over: Arc<AtomicBool>,
        reader: Option<JoinHandle<()>>,
    }

    impl Terminal {
        pub fn enter(send: UnboundedSender<Key>) -> io::Result<Self> {
            let stdin = rustix::stdio::stdin();
            let before = tcgetattr(stdin)?;
            let mut raw = before.clone();
            raw.local_modes.remove(
                LocalModes::ICANON | LocalModes::ECHO | LocalModes::ISIG | LocalModes::IEXTEN,
            );
            raw.input_modes.remove(InputModes::IXON);
            // VMIN=0, VTIME=1 (100ms timeout): works identically on Linux and macOS (poll on /dev/tty fails on macOS).
            raw.special_codes[SpecialCodeIndex::VMIN] = 0;
            raw.special_codes[SpecialCodeIndex::VTIME] = 1;
            HOOKS.call_once(hook);
            *BEFORE.lock().unwrap_or_else(PoisonError::into_inner) = Some(before);
            let is_over = Arc::new(AtomicBool::new(false));
            let mut this = Self {
                is_over: Arc::clone(&is_over),
                reader: None,
            };
            tcsetattr(stdin, OptionalActions::Now, &raw)?;
            let mut out = io::stdout();
            out.write_all(b"\x1b[?1049h\x1b[?7l\x1b[?25l")?;
            out.flush()?;
            this.reader = Some(std::thread::spawn(move || read(&is_over, &send)));
            Ok(this)
        }
    }

    impl Drop for Terminal {
        fn drop(&mut self) {
            self.is_over.store(true, Ordering::Relaxed);
            if let Some(reader) = self.reader.take() {
                let _ = reader.join();
            }
            restore();
        }
    }

    fn read(is_over: &AtomicBool, send: &UnboundedSender<Key>) {
        let mut keys = Keys::default();
        let mut bytes = [0; 256];
        let mut empty = 0;
        while !is_over.load(Ordering::Relaxed) {
            let began = Instant::now();
            let found = match rustix::io::read(rustix::stdio::stdin(), &mut bytes) {
                Ok(0) => {
                    // Instant EOF (vs 100ms VTIME timeout) detects a closed PTY.
                    empty = if began.elapsed() < Duration::from_millis(20) {
                        empty + 1
                    } else {
                        0
                    };
                    if empty > 20 {
                        return;
                    }
                    keys.rest().into_iter().collect()
                }
                Ok(n) => {
                    empty = 0;
                    keys.feed(&bytes[..n])
                }
                Err(rustix::io::Errno::INTR | rustix::io::Errno::AGAIN) => continue,
                Err(_) => return,
            };
            for key in found {
                if send.send(key).is_err() {
                    return;
                }
            }
        }
    }
}

#[cfg(not(unix))]
mod sys {
    use std::io;

    use super::{BRAND_SLUG, Key, Size};

    pub struct Terminal;

    impl Terminal {
        pub fn enter(_: tokio::sync::mpsc::UnboundedSender<Key>) -> io::Result<Self> {
            Err(io::Error::other(format!(
                "the interactive setup screen needs Linux or macOS; pass flags to `{BRAND_SLUG} setup` instead"
            )))
        }
    }

    pub fn size() -> Size {
        Size { cols: 80, rows: 24 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(editor: &mut Editor, keys: &[Key]) {
        for key in keys {
            assert!(editor.press(*key));
        }
    }

    fn nothing(_: &[char]) -> std::ops::Range<usize> {
        0..0
    }

    #[test]
    fn the_editor_counts_wide_characters_as_two_columns() {
        let mut editor = Editor::new("a李b");
        assert_eq!(editor.view(20, nothing), ("a李b".into(), 4));
        typed(&mut editor, &[Key::Left]);
        assert_eq!(editor.view(20, nothing).1, 3);
        typed(&mut editor, &[Key::Backspace]);
        assert_eq!(editor.view(20, nothing), ("ab".into(), 1));
        typed(
            &mut editor,
            &[
                Key::Char('é'),
                Key::Char('李'),
                Key::Home,
                Key::Delete,
                Key::End,
                Key::Char('Z'),
            ],
        );
        assert_eq!(
            (editor.value().as_str(), editor.view(20, nothing).1),
            ("é李bZ", 5)
        );
        typed(&mut editor, &[Key::ClearLine]);
        assert_eq!(
            (editor.value().as_str(), editor.view(20, nothing)),
            ("", (String::new(), 0))
        );
    }

    #[test]
    fn a_password_is_never_shown_while_it_is_typed() {
        let url = "postgres://me:hunter2@db:5432/x";
        let mut editor = Editor::default();
        for c in url.chars() {
            editor.press(Key::Char(c));
            let (shown, _) = editor.view(80, password_in);
            assert!(!shown.contains(":h"), "{shown}");
        }
        assert_eq!(
            editor.view(80, password_in).0,
            "postgres://me:•••••••@db:5432/x"
        );
    }

    #[cfg(unix)]
    #[test]
    fn keys_survive_any_split() {
        let raw = b"\x1b[A\x1b[1;5B\x1bOC\x1b[3~\x1b[H\xe6\x9d\x8e\r\x03\x15";
        let wanted = [
            Key::Up,
            Key::Down,
            Key::Right,
            Key::Delete,
            Key::Home,
            Key::Char('李'),
            Key::Enter,
            Key::Quit,
            Key::ClearLine,
        ];
        let mut keys = Keys::default();
        let found: Vec<Key> = raw.iter().flat_map(|b| keys.feed(&[*b])).collect();
        assert_eq!(found, wanted);
    }

    #[test]
    fn a_frame_has_the_same_rows_at_any_size() {
        let frame = Frame {
            badge: "installed, signature verified",
            place: "Set up · 1 of 2",
            body: vec![Line::new().plain("李".repeat(200)); BODY],
            footer: "↑↓ move",
            cursor: Some((3, 500)),
        };
        for (cols, rows) in [(160, 19), (90, 28), (80, 24), (80, 18), (78, 16), (60, 16)] {
            let shown = frame.rows(Size { cols, rows });
            assert_eq!(shown.len(), ROWS);
            assert!(shown.iter().all(|row| row.width() <= cols.min(MAX_COLS)));
        }
        assert!(
            !frame
                .paint(Size { cols: 80, rows: 18 }, true)
                .contains('\n')
        );
    }
}
