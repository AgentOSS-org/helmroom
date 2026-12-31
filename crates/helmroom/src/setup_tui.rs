//! The views of `helmroom setup` for a person at a Unix terminal: single keys, and a frame that is redrawn in place. Enter goes on with the first choice, Esc goes one view back, and `q` leaves.
//!
//! The terminal is asked for single keys through `rustix`, which needs no unsafe code. Windows has no such call without it, so there `setup_cmd` asks a numbered question instead.

use std::fmt::Write as _;
use std::io::{self, Write};
use std::time::{Duration, Instant};

use rustix::termios::{
    LocalModes, OptionalActions, SpecialCodeIndex, Termios, tcgetattr, tcgetwinsize, tcsetattr,
};

use crate::setup_cmd::{
    Action, BODY, ENTRIES, Ink, Line, Report, WIDE, launch_lines, ready_lines, sheet_lines,
};

/// Rows of a view on screen: its heading, a rule, the body, a rule, and the keys.
pub(crate) const HIGH: usize = BODY + 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum View {
    #[default]
    Ready,
    Launch,
    Sheet,
}

impl View {
    const ALL: [Self; 3] = [Self::Ready, Self::Launch, Self::Sheet];

    const fn title(self) -> &'static str {
        match self {
            Self::Ready => "Ready check",
            Self::Launch => "Launch",
            Self::Sheet => "Cheat sheet",
        }
    }

    /// The view `by` places to the right, or this one at either end.
    fn moved(self, by: isize) -> Self {
        let at = Self::ALL.iter().position(|view| *view == self);
        at.and_then(|at| at.checked_add_signed(by))
            .and_then(|at| Self::ALL.get(at).copied())
            .unwrap_or(self)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Key {
    Up,
    Down,
    Left,
    Right,
    Enter,
    Tab,
    Esc,
    Stop,
    Char(char),
}

/// What a key asks for that the screen cannot do itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    Stay,
    Run(Action),
    Quit,
}

/// Where the person is: the view they look at, and the entry of the launcher the arrow keys are on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Screen {
    pub view: View,
    pub chosen: usize,
}

impl Screen {
    pub fn press(&mut self, key: Key) -> Step {
        let last = ENTRIES.len() - 1;
        match key {
            Key::Stop | Key::Char('q' | 'Q') => return Step::Quit,
            // why: Esc goes one view back. The first view has none before it, so there Esc leaves, and pressing it again and again always ends the setup
            Key::Esc if self.view == View::Ready => return Step::Quit,
            Key::Esc => self.view = self.view.moved(-1),
            Key::Right | Key::Char('l') => self.view = self.view.moved(1),
            Key::Left | Key::Char('h') => self.view = self.view.moved(-1),
            // why: Tab goes round, so one key reaches every view from anywhere
            Key::Tab => {
                self.view = match self.view {
                    View::Sheet => View::Ready,
                    view => view.moved(1),
                };
            }
            Key::Up | Key::Char('k') if self.view == View::Launch => {
                self.chosen = self.chosen.checked_sub(1).unwrap_or(last);
            }
            Key::Down | Key::Char('j') if self.view == View::Launch => {
                self.chosen = if self.chosen >= last {
                    0
                } else {
                    self.chosen + 1
                };
            }
            Key::Char(digit @ '1'..='4') => {
                let entry = "1234".find(digit).unwrap_or(0);
                // why: a number starts what it names only while the list is on screen. Anywhere else it shows the list first, so nothing starts that the person did not see
                let is_listed = self.view == View::Launch;
                self.view = View::Launch;
                self.chosen = entry;
                if is_listed {
                    return self.start();
                }
            }
            Key::Enter => match self.view {
                View::Ready | View::Sheet => self.view = View::Launch,
                View::Launch => return self.start(),
            },
            _ => {}
        }
        Step::Stay
    }

    fn start(&mut self) -> Step {
        match ENTRIES.get(self.chosen).map(|entry| entry.action) {
            Some(Action::Sheet) => {
                self.view = View::Sheet;
                Step::Stay
            }
            Some(action) => Step::Run(action),
            None => Step::Stay,
        }
    }
}

/// The first key in `typed`, and how many of its bytes that took. No key and no bytes means that the bytes can still become a key, so more have to arrive first; `is_all` says that no more are coming.
fn key_of(typed: &[u8], is_all: bool) -> (Option<Key>, usize) {
    match typed {
        [] => (None, 0),
        [0x1b] if is_all => (Some(Key::Esc), 1),
        [0x1b] => (None, 0),
        // why: an arrow is `ESC [ A` or `ESC O A`, and `ESC [ 1 ; 5 A` with Ctrl held. The first letter ends it
        [0x1b, b'[' | b'O', rest @ ..] => {
            let end = rest.iter().position(|byte| matches!(byte, 0x40..=0x7e));
            match end.and_then(|end| rest.get(end).map(|byte| (end, *byte))) {
                Some((end, byte)) => {
                    let key = match byte {
                        b'A' => Some(Key::Up),
                        b'B' => Some(Key::Down),
                        b'C' => Some(Key::Right),
                        b'D' => Some(Key::Left),
                        _ => None,
                    };
                    (key, end + 3)
                }
                None if is_all => (None, typed.len()),
                None => (None, 0),
            }
        }
        [0x1b, 0x1b, ..] => (Some(Key::Esc), 1),
        // why: Esc and then a letter is what the Alt key sends. Only Esc alone leaves, so a slip of Alt does not end the setup
        [0x1b, _, ..] => (None, 2),
        [3 | 4, ..] => (Some(Key::Stop), 1),
        [b'\r' | b'\n', ..] => (Some(Key::Enter), 1),
        [b'\t', ..] => (Some(Key::Tab), 1),
        [byte @ 0x20..=0x7e, ..] => (Some(Key::Char(char::from(*byte))), 1),
        _ => (None, 1),
    }
}

fn heading(view: View) -> Line {
    const NAME: &str = "☸ helmroom setup";
    let mut tabs = Line::new();
    for (i, tab) in View::ALL.into_iter().enumerate() {
        if i > 0 {
            tabs = tabs.add(Ink::Dim, "  ·  ");
        }
        tabs = tabs.add(if tab == view { Ink::Wheel } else { Ink::Dim }, tab.title());
    }
    let gap = WIDE.saturating_sub(NAME.chars().count() + tabs.wide());
    Line::of(Ink::Wheel, NAME)
        .add(Ink::Plain, " ".repeat(gap))
        .then(tabs)
}

fn keys(view: View) -> Line {
    let hints: &[(&str, &str)] = match view {
        View::Ready => &[("↵", "next"), ("←/→", "views"), ("q", "quit")],
        View::Launch => &[
            ("↑/↓", "choose"),
            ("↵", "run"),
            ("1–4", "run directly"),
            ("←/→", "views"),
            ("esc", "back"),
            ("q", "quit"),
        ],
        View::Sheet => &[
            ("↵", "to launch"),
            ("←/→", "views"),
            ("esc", "back"),
            ("q", "quit"),
        ],
    };
    let mut line = Line::new();
    for (i, (key, does)) in hints.iter().enumerate() {
        if i > 0 {
            line = line.add(Ink::Dim, "   ");
        }
        line = line.add(Ink::Bold, *key).add(Ink::Dim, format!(" {does}"));
    }
    line
}

/// Every row of the screen, top to bottom.
pub(crate) fn frame(screen: Screen, report: &Report, is_from_install: bool) -> Vec<Line> {
    let rule = || Line::of(Ink::Dim, "─".repeat(WIDE));
    let mut body = match screen.view {
        View::Ready => ready_lines(report, is_from_install),
        View::Launch => launch_lines(Some(screen.chosen)),
        View::Sheet => sheet_lines(),
    };
    body.resize(BODY, Line::new());
    let mut rows = vec![heading(screen.view), rule()];
    rows.append(&mut body);
    rows.push(rule());
    rows.push(keys(screen.view));
    rows
}

/// The bytes that put `rows` over the frame that is on screen. The cursor rests on the line below the frame before and after.
fn paint(rows: &[Line]) -> String {
    let mut out = format!("\x1b[?2026h\x1b[{}A", rows.len());
    for row in rows {
        let _ = write!(out, "\r\x1b[2K {}\r\n", row.render(true, WIDE));
    }
    out.push_str("\x1b[?2026l");
    out
}

fn window() -> Option<(usize, usize)> {
    let size = tcgetwinsize(io::stdout()).ok()?;
    Some((usize::from(size.ws_col), usize::from(size.ws_row)))
}

/// Whether a window of this size has room for a view. It is the room the first-install card needs, so `moment::can_play` answers for both.
const fn fits((cols, rows): (usize, usize)) -> bool {
    cols > WIDE + 3 && rows > HIGH
}

/// The terminal while single keys are read from it. However the setup ends, an error too, dropping this gives the person their cursor and their typed letters back.
struct Stage {
    before: Termios,
    typed: Vec<u8>,
    empty_reads: u32,
}

impl Drop for Stage {
    fn drop(&mut self) {
        let mut out = io::stdout();
        let _ = out.write_all(b"\x1b[0m\x1b[?7h\x1b[?25h");
        let _ = out.flush();
        // why: `Flush` also drops what was typed and not read, so no stray key lands in the person's shell
        let _ = tcsetattr(io::stdin(), OptionalActions::Flush, &self.before);
    }
}

impl Stage {
    fn open() -> io::Result<Self> {
        let before = tcgetattr(io::stdin())?;
        let mut raw = before.clone();
        raw.local_modes
            .remove(LocalModes::ECHO | LocalModes::ICANON | LocalModes::ISIG | LocalModes::IEXTEN);
        // why: a read gives up after a tenth of a second. That tells Esc alone from the start of an arrow key, and lets the loop notice a window that changed its size
        raw.special_codes[SpecialCodeIndex::VMIN] = 0;
        raw.special_codes[SpecialCodeIndex::VTIME] = 1;
        tcsetattr(io::stdin(), OptionalActions::Now, &raw)?;
        let stage = Self {
            before,
            typed: Vec::new(),
            empty_reads: 0,
        };
        let mut out = io::stdout();
        out.write_all(b"\x1b[?25l\x1b[?7l")?;
        out.flush()?;
        Ok(stage)
    }

    /// The next key, or `None` after a tenth of a second without one.
    fn key(&mut self) -> io::Result<Option<Key>> {
        // why: a terminal that is gone answers every read at once with nothing. A read that waited its tenth of a second and one that came back empty at once are told apart by the clock
        const GONE_AFTER: u32 = 50;
        loop {
            let (key, used) = key_of(&self.typed, false);
            if used > 0 {
                self.typed.drain(..used);
                if key.is_some() {
                    return Ok(key);
                }
                continue;
            }
            let mut bytes = [0_u8; 64];
            let asked = Instant::now();
            let count = match rustix::io::read(io::stdin(), &mut bytes) {
                Ok(count) => count,
                Err(rustix::io::Errno::INTR) => continue,
                Err(err) => return Err(err.into()),
            };
            if count > 0 {
                self.empty_reads = 0;
                self.typed.extend(bytes.iter().take(count));
                continue;
            }
            if asked.elapsed() < Duration::from_millis(20) {
                self.empty_reads += 1;
                if self.empty_reads > GONE_AFTER {
                    return Ok(Some(Key::Stop));
                }
            } else {
                self.empty_reads = 0;
            }
            let (key, used) = key_of(&self.typed, true);
            self.typed.drain(..used);
            return Ok(key);
        }
    }
}

/// Shows the views until a key asks for more than a view: to run a command, or to leave.
pub(crate) fn watch(
    screen: &mut Screen,
    report: &Report,
    is_from_install: bool,
) -> io::Result<Step> {
    let mut stage = Stage::open()?;
    let mut out = io::stdout();
    out.write_all("\r\n".repeat(HIGH).as_bytes())?;
    let mut size = window();
    let mut shown = None;
    let step = loop {
        if shown != Some(*screen) {
            out.write_all(paint(&frame(*screen, report, is_from_install)).as_bytes())?;
            out.flush()?;
            shown = Some(*screen);
        }
        match stage.key()? {
            Some(key) => match screen.press(key) {
                Step::Stay => {}
                step => break step,
            },
            None if window() != size => {
                size = window();
                // why: a window too small for a view would tear it apart, and the plain farewell still fits
                if !size.is_some_and(fits) {
                    break Step::Quit;
                }
                shown = None;
            }
            None => {}
        }
    };
    // why: the views make room for what comes next. That is what a command prints, with the launcher back below it, or the few lines the setup ends on, which say what a view said and stay readable in a small window
    out.write_all(format!("\x1b[{HIGH}A\r\x1b[J").as_bytes())?;
    out.flush()?;
    Ok(step)
}

/// Waits for one key after a command has printed what it had to say. `false` if the person wants to leave. Esc goes back to the views, like any other key.
pub(crate) fn wait_for_key() -> io::Result<bool> {
    let ask = Line::of(
        Ink::Dim,
        "Press a key to go back to the setup, or q to leave.",
    );
    let mut stage = Stage::open()?;
    let mut out = io::stdout();
    out.write_all(format!("\r\n {}", ask.render(true, WIDE)).as_bytes())?;
    out.flush()?;
    let key = loop {
        if let Some(key) = stage.key()? {
            break key;
        }
    };
    out.write_all(b"\r\x1b[2K")?;
    out.flush()?;
    Ok(!matches!(key, Key::Stop | Key::Char('q' | 'Q')))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::setup_cmd::Daemon;
    use crate::setup_cmd::tests::report;

    fn after(keys: &[Key]) -> (Screen, Step) {
        let mut screen = Screen::default();
        let mut step = Step::Stay;
        for key in keys {
            step = screen.press(*key);
        }
        (screen, step)
    }

    #[test]
    fn enter_walks_from_the_ready_check_to_the_launcher_and_starts_what_is_chosen() {
        let (screen, step) = after(&[Key::Enter]);
        assert_eq!(
            (screen.view, screen.chosen, step),
            (View::Launch, 0, Step::Stay)
        );
        assert_eq!(after(&[Key::Enter, Key::Enter]).1, Step::Run(Action::Open));
        assert_eq!(
            after(&[Key::Enter, Key::Down, Key::Enter]).1,
            Step::Run(Action::Demo)
        );
        assert_eq!(
            after(&[Key::Enter, Key::Up, Key::Up, Key::Enter]).1,
            Step::Run(Action::Doctor)
        );
        let (screen, step) = after(&[Key::Enter, Key::Up, Key::Enter]);
        assert_eq!((screen.view, step), (View::Sheet, Step::Stay));
        let (screen, step) = after(&[Key::Enter, Key::Up, Key::Enter, Key::Enter]);
        assert_eq!(
            (screen.view, screen.chosen, step),
            (View::Launch, 3, Step::Stay)
        );
    }

    #[test]
    fn a_number_starts_its_entry_only_while_the_list_is_on_screen() {
        let (screen, step) = after(&[Key::Char('2')]);
        assert_eq!(
            (screen.view, screen.chosen, step),
            (View::Launch, 1, Step::Stay)
        );
        assert_eq!(
            after(&[Key::Char('2'), Key::Char('2')]).1,
            Step::Run(Action::Demo)
        );
        assert_eq!(
            after(&[Key::Enter, Key::Char('1')]).1,
            Step::Run(Action::Open)
        );
        assert_eq!(
            after(&[Key::Enter, Key::Char('3')]).1,
            Step::Run(Action::Doctor)
        );
        let (screen, step) = after(&[Key::Enter, Key::Char('4')]);
        assert_eq!((screen.view, step), (View::Sheet, Step::Stay));
        let (screen, step) = after(&[Key::Enter, Key::Char('4'), Key::Char('1')]);
        assert_eq!(
            (screen.view, screen.chosen, step),
            (View::Launch, 0, Step::Stay)
        );
        assert_eq!(after(&[Key::Enter, Key::Char('5')]).1, Step::Stay);
    }

    #[test]
    fn arrows_move_between_the_views_and_stop_at_the_ends_and_tab_goes_round() {
        let view = |keys: &[Key]| after(keys).0.view;
        assert_eq!(view(&[Key::Left]), View::Ready);
        assert_eq!(view(&[Key::Right]), View::Launch);
        assert_eq!(view(&[Key::Right, Key::Right, Key::Right]), View::Sheet);
        assert_eq!(view(&[Key::Right, Key::Right, Key::Left]), View::Launch);
        assert_eq!(view(&[Key::Char('l'), Key::Char('h')]), View::Ready);
        assert_eq!(view(&[Key::Tab, Key::Tab]), View::Sheet);
        assert_eq!(view(&[Key::Tab, Key::Tab, Key::Tab]), View::Ready);
        // why: the arrows choose in the launcher only, so they cannot move a choice nobody sees
        assert_eq!(after(&[Key::Down, Key::Down]).0.chosen, 0);
        assert_eq!(
            after(&[Key::Enter, Key::Char('j'), Key::Char('j')])
                .0
                .chosen,
            2
        );
        assert_eq!(after(&[Key::Enter, Key::Char('k')]).0.chosen, 3);
    }

    #[test]
    fn every_way_out_leaves_from_every_view() {
        for way in [Key::Char('q'), Key::Char('Q'), Key::Stop] {
            for before in [&[][..], &[Key::Enter], &[Key::Tab, Key::Tab]] {
                assert_eq!(after(&[before, &[way]].concat()).1, Step::Quit, "{way:?}");
            }
        }
    }

    #[test]
    fn esc_goes_one_view_back_and_leaves_from_the_first() {
        assert_eq!(after(&[Key::Esc]).1, Step::Quit);
        let (screen, step) = after(&[Key::Enter, Key::Esc]);
        assert_eq!((screen.view, step), (View::Ready, Step::Stay));
        let (screen, step) = after(&[Key::Enter, Key::Char('4'), Key::Esc]);
        assert_eq!(
            (screen.view, screen.chosen, step),
            (View::Launch, 3, Step::Stay),
            "back from the cheat sheet to the entry that opened it"
        );
        // why: Esc must never start anything, and pressing it at every step must end the setup
        let mut screen = Screen {
            view: View::Sheet,
            chosen: 0,
        };
        let steps = [Key::Esc; 3].map(|key| screen.press(key));
        assert_eq!(steps, [Step::Stay, Step::Stay, Step::Quit]);
        assert_eq!(screen.view, View::Ready);
    }

    #[test]
    fn enter_alone_goes_from_the_first_view_to_an_open_helmroom() {
        let mut screen = Screen::default();
        let steps = [Key::Enter; 2].map(|key| screen.press(key));
        assert_eq!(steps, [Step::Stay, Step::Run(Action::Open)]);
    }

    #[test]
    fn keys_are_read_from_the_bytes_a_terminal_sends() {
        for (bytes, is_all, key, used) in [
            (&b"\x1b[A"[..], false, Some(Key::Up), 3),
            (b"\x1b[Bq", false, Some(Key::Down), 3),
            (b"\x1bOC", false, Some(Key::Right), 3),
            (b"\x1b[1;5D", false, Some(Key::Left), 6),
            (b"\x1b[3~q", false, None, 4),
            (b"\x1b", false, None, 0),
            (b"\x1b", true, Some(Key::Esc), 1),
            (b"\x1b[", false, None, 0),
            (b"\x1b[", true, None, 2),
            (b"\x1b[1;", true, None, 4),
            (b"\x1b\x1b", false, Some(Key::Esc), 1),
            (b"\x1bx", false, None, 2),
            (b"\x03", false, Some(Key::Stop), 1),
            (b"\x04", false, Some(Key::Stop), 1),
            (b"\r", false, Some(Key::Enter), 1),
            (b"\n", false, Some(Key::Enter), 1),
            (b"\t", false, Some(Key::Tab), 1),
            (b"4q", false, Some(Key::Char('4')), 1),
            (b"\xc3\xb6", false, None, 1),
            (b"", true, None, 0),
        ] {
            assert_eq!(key_of(bytes, is_all), (key, used), "{bytes:?} {is_all}");
        }
    }

    #[test]
    fn every_frame_has_the_same_rows_and_no_row_is_wider_than_the_view() {
        let reports = [
            report(Daemon::Running("1.3.0".into()), 6, 0),
            report(Daemon::Missing, 0, 0),
        ];
        for report in &reports {
            for view in View::ALL {
                let screen = Screen { view, chosen: 3 };
                let rows = frame(screen, report, true);
                assert_eq!(rows.len(), HIGH, "{view:?}");
                for row in &rows {
                    assert!(row.wide() <= WIDE, "{view:?}: {row:?}");
                }
            }
        }
        let keys = |view| {
            let screen = Screen { view, chosen: 0 };
            frame(screen, &reports[0], false)[HIGH - 1].render(false, WIDE)
        };
        let first = frame(Screen::default(), &reports[0], false);
        assert_eq!(
            first[0].render(false, WIDE),
            "☸ helmroom setup                    Ready check  ·  Launch  ·  Cheat sheet"
        );
        assert_eq!(keys(View::Ready), "↵ next   ←/→ views   q quit");
        assert_eq!(
            keys(View::Launch),
            "↑/↓ choose   ↵ run   1–4 run directly   ←/→ views   esc back   q quit"
        );
        assert_eq!(
            keys(View::Sheet),
            "↵ to launch   ←/→ views   esc back   q quit"
        );
    }

    #[test]
    fn a_frame_is_painted_over_the_one_before_it_row_by_row() {
        let rows = [Line::of(Ink::Good, "✓"), Line::new()];
        assert_eq!(
            paint(&rows),
            "\x1b[?2026h\x1b[2A\r\x1b[2K \x1b[32m✓\x1b[0m\r\n\r\x1b[2K \r\n\x1b[?2026l"
        );
        assert!(fits((78, 22)));
        assert!(!fits((77, 22)));
        assert!(!fits((78, 21)));
    }
}
