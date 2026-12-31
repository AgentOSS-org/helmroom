//! The first-install card: the AI coding tools found on this computer as a crew around Helmroom's wheel, under a Captain the person names.

use helmroom_core::provider::ProviderPlan;

use crate::moment::{Key, Kit, Next, Rgb, Scene, Sheet, ease, installed_in, mix, whole};
use crate::scan;

/// What the card leaves with when the person presses Enter on it: go on to the guided setup.
// why: the installer reads this number, and 10 is the one every AgentOSS installer knows as "start the product"
pub(crate) const SETUP: u8 = 10;
pub(crate) const KIT: Kit = Kit {
    product: "helmroom",
    font: include_bytes!("../assets/card-font.bin"),
};

const PAPER: Rgb = [20, 24, 31];
const INK: Rgb = [245, 241, 234];
const QUIET: Rgb = [138, 147, 160];
const ORANGE: Rgb = [232, 84, 34];
const HELM: (f32, f32) = (37.0, 16.0);
const LONGEST_NAME: usize = 14;
const NAMES_ITSELF_AFTER: f32 = 6.0;
const JOINS_EVERY: f32 = 0.32;
/// The keys of the finished card, each with what it does.
const KEYS: [(&str, &str); 4] = [
    ("↵", "setup"),
    ("←→", "steer"),
    ("s", "save image"),
    ("c", "copy"),
];
/// Empty columns between two keys.
// why: the keys stand closer to each other than to "Powered by AgentOSS" on the same row, so the eye does not read that as one more key
const BETWEEN_KEYS: usize = 2;
/// The column where "Powered by AgentOSS" begins on the last row of the card.
const POWERED_BY_AT: usize = 46;
/// The longest note that still ends two columns before "Powered by AgentOSS".
const LONGEST_NOTE: usize = POWERED_BY_AT - 4;

struct Mate {
    name: &'static str,
    ink: Rgb,
    square: &'static str,
}

fn mate(plan: ProviderPlan) -> Mate {
    let (ink, square) = match plan {
        ProviderPlan::Claude => ([232, 132, 92], "🟧"),
        ProviderPlan::Codex => ([72, 199, 142], "🟩"),
        ProviderPlan::Gemini => ([92, 148, 255], "🟦"),
        ProviderPlan::Grok => ([214, 218, 224], "⬜"),
        ProviderPlan::OpenCode | ProviderPlan::OpenCodeGo => ([244, 200, 84], "🟨"),
        ProviderPlan::OpenRouter => ([168, 132, 255], "🟪"),
    };
    Mate {
        name: plan.display_name(),
        ink,
        square,
    }
}

fn orbit(angle: f32, far: f32) -> (f32, f32) {
    (
        HELM.0 + angle.cos() * 23.0 * far,
        HELM.1 + angle.sin() * 10.5 * far,
    )
}

fn name_column(x: f32, name: &str) -> i32 {
    let (x, long) = (whole(x), i32::try_from(name.len()).unwrap_or(0));
    let before = x - 3 - long;
    if x < whole(HELM.0) && before > 0 {
        before
    } else {
        x + 4
    }
}

pub(crate) struct Hello {
    captain: String,
    is_named: bool,
    crew: Vec<Mate>,
    is_example: bool,
    installed: String,
    now: f32,
    typed_at: f32,
    joined_at: f32,
    turned: f32,
    speed: f32,
    note: String,
    is_picture: bool,
}

impl Hello {
    pub fn new(installed_at: Option<u64>) -> Self {
        let crew = scan::installed(&scan::search_folders());
        Self::with(
            crew.into_iter().map(mate).collect(),
            installed_in(installed_at),
        )
    }

    fn with(mut crew: Vec<Mate>, installed: String) -> Self {
        let is_example = crew.is_empty();
        if is_example {
            crew = [
                ProviderPlan::Claude,
                ProviderPlan::Codex,
                ProviderPlan::Gemini,
            ]
            .map(mate)
            .into();
        }
        Self {
            captain: String::new(),
            is_named: false,
            crew,
            is_example,
            installed,
            now: 0.0,
            typed_at: 0.0,
            joined_at: 0.0,
            turned: 0.0,
            speed: 0.0,
            note: String::new(),
            is_picture: false,
        }
    }

    fn captain(&self) -> &str {
        match self.captain.trim() {
            "" => "Nova",
            name => name,
        }
    }

    fn set_sail(&mut self) {
        self.is_named = true;
        self.joined_at = self.now;
        self.speed = 4.0;
    }

    #[expect(clippy::cast_precision_loss, reason = "a crew has at most six")]
    fn place(&self, mate: usize, back: f32, far: f32) -> (f32, f32) {
        let share = std::f32::consts::TAU / self.crew.len() as f32;
        orbit(self.turned * 0.35 + share * mate as f32 - 2.2 - back, far)
    }

    #[expect(clippy::cast_precision_loss, reason = "a crew has at most six")]
    fn draw_crew(&self, sheet: &mut Sheet) {
        let since = self.now - self.joined_at;
        let way = ease(since, 0.0, 0.6);
        let mut last = (0, 0);
        for step in 0..360 {
            let (x, y) = orbit(step as f32 * std::f32::consts::TAU / 360.0, 1.0);
            let dot = (whole(x), whole(y));
            if dot != last {
                sheet.dot(dot.0, dot.1, QUIET, 0.28 * way);
            }
            last = dot;
        }
        for (i, mate) in self.crew.iter().enumerate() {
            let out = ease(since, 0.3 + i as f32 * JOINS_EVERY, 0.7);
            if out <= 0.0 {
                continue;
            }
            let (x, y) = self.place(i, 0.0, out);
            sheet.line(HELM, (x, y), 0.8, mate.ink, 0.35);
            for tail in 1..9 {
                let back = tail as f32 * 0.045 * self.speed.clamp(-3.0, 3.0);
                let (x, y) = self.place(i, back, out);
                sheet.disc(x, y, 1.2, mate.ink, 0.3 - tail as f32 * 0.03);
            }
            sheet.disc(x, y, 2.4, mate.ink, 1.0);
        }
    }

    // why: the names come last, so neither the helm nor a passing crewmate covers them
    #[expect(clippy::cast_precision_loss, reason = "a crew has at most six")]
    fn draw_names(&self, sheet: &mut Sheet) {
        let since = self.now - self.joined_at;
        for (i, mate) in self.crew.iter().enumerate() {
            if since < 0.8 + i as f32 * JOINS_EVERY {
                continue;
            }
            let (x, y) = self.place(i, 0.0, 1.0);
            let row = whole(y).div_euclid(2);
            sheet.bold(name_column(x, mate.name), row, mate.name, INK);
        }
    }

    fn draw_helm(&self, sheet: &mut Sheet) {
        let r = 7.6 * ease(self.now, 0.0, 0.7);
        let (x, y) = HELM;
        sheet.disc(x, y, r + 2.0, PAPER, 1.0);
        for spoke in 0..6_u8 {
            let angle = self.turned + f32::from(spoke) * std::f32::consts::FRAC_PI_3;
            let far = r + 2.2;
            let end = (x + angle.cos() * far, y + angle.sin() * far);
            sheet.line((x, y), end, 1.3, ORANGE, 1.0);
        }
        sheet.ring(x, y, r * 0.78, 1.7, INK);
        sheet.disc(x, y, r * 0.3, ORANGE, 1.0);
        sheet.disc(x, y, r * 0.12, PAPER, 1.0);
    }

    fn list(&self) -> String {
        let names: Vec<_> = self.crew.iter().map(|m| m.name).collect();
        match names.split_last() {
            Some((last, [])) => (*last).into(),
            Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
            None => String::new(),
        }
    }

    fn headline(&self) -> String {
        match (self.is_example, self.crew.len()) {
            (true, _) => format!("Captain {} is ready for a crew.", self.captain()),
            (false, 1) => format!("Captain {} has a first crewmate.", self.captain()),
            (false, n) => format!("Captain {} has a crew of {n}.", self.captain()),
        }
    }
}

impl Scene for Hello {
    fn draw(&mut self, seconds: f32) -> Sheet {
        let passed = (seconds - self.now).clamp(0.0, 0.2);
        self.now = seconds;
        let rest = if self.is_named { 0.5 } else { 0.8 };
        self.speed += (rest - self.speed) * (passed * 1.1).min(1.0);
        self.turned += self.speed * passed;
        if !self.is_named && self.captain.is_empty() && seconds > NAMES_ITSELF_AFTER {
            self.set_sail();
        }

        let mut sheet = Sheet::new(PAPER);
        if self.is_named {
            self.draw_crew(&mut sheet);
        }
        self.draw_helm(&mut sheet);
        if self.is_named {
            self.draw_names(&mut sheet);
        }
        sheet.bold(2, 1, "helmroom", ORANGE);
        sheet.text(11, 1, env!("CARGO_PKG_VERSION"), QUIET);
        sheet.right(74, 1, &self.installed, QUIET);
        sheet.agentoss(INK, QUIET, PAPER);
        if !self.is_named {
            sheet.bold(2, 16, "Name your Captain", INK);
            sheet.text(2, 17, "▸", ORANGE);
            if self.captain.is_empty() {
                sheet.text(4, 17, "Nova", mix(PAPER, QUIET, 0.8));
            } else {
                sheet.bold(4, 17, &self.captain, INK);
            }
            if (seconds - self.typed_at) % 1.0 < 0.6 {
                let at = i32::try_from(self.captain.len()).unwrap_or(0);
                sheet.block(4 + at, 35, 1, 1, ORANGE);
            }
            sheet.text(2, 19, "One Captain runs all your AI coding tools.", QUIET);
            return sheet;
        }
        if !self.is_finished() {
            sheet.bold(2, 16, &format!("Captain {}", self.captain()), INK);
            sheet.text(2, 17, "is looking for a crew on this computer", QUIET);
            return sheet;
        }
        sheet.bold(2, 16, &self.headline(), INK);
        let list = self.list();
        let (first, second) = if self.is_example {
            (
                "No AI coding tool found here yet. Shown: an",
                "example. Add Claude Code, Codex or Gemini.",
            )
        } else if list.len() <= 46 {
            (list.as_str(), "All on this computer, all in one chat.")
        } else {
            let cut = list[..46].rfind(' ').unwrap_or(0);
            (&list[..cut], list[cut..].trim_start())
        };
        sheet.text(2, 17, first, QUIET);
        sheet.text(2, 18, second, QUIET);
        if !self.note.is_empty() {
            sheet.text(2, 19, &self.note, ORANGE);
            return sheet;
        }
        if self.is_picture {
            sheet.bold(2, 19, "helmroom.dev", ORANGE);
            return sheet;
        }
        let mut at = 2;
        for (key, what) in KEYS {
            sheet.bold(at, 19, key, ORANGE);
            at += i32::try_from(key.chars().count()).unwrap_or(0) + 1;
            sheet.text(at, 19, what, INK);
            at += i32::try_from(what.len() + BETWEEN_KEYS).unwrap_or(0);
        }
        sheet
    }

    fn press(&mut self, key: Key) -> Next {
        if !self.is_named {
            self.typed_at = self.now;
            match key {
                Key::Enter => self.set_sail(),
                Key::Back => {
                    self.captain.pop();
                }
                Key::Char(ch) if self.captain.len() < LONGEST_NAME => self.captain.push(ch),
                _ => {}
            }
            return Next::Stay;
        }
        self.note.clear();
        match key {
            Key::Left => self.speed = (self.speed - 3.0).max(-9.0),
            Key::Right => self.speed = (self.speed + 3.0).min(9.0),
            Key::Enter => return Next::Leave(SETUP),
            Key::Char('q') => return Next::Leave(0),
            _ => {}
        }
        Next::Stay
    }

    fn is_typing(&self) -> bool {
        !self.is_named
    }

    fn finish(&mut self) {
        self.is_named = true;
        self.joined_at = f32::MIN / 2.0;
    }

    #[expect(clippy::cast_precision_loss, reason = "a crew has at most six")]
    fn is_finished(&self) -> bool {
        self.is_named && self.now - self.joined_at > 0.9 + self.crew.len() as f32 * JOINS_EVERY
    }

    fn note(&mut self, text: String) {
        // why: a note shares its row with "Powered by AgentOSS", and what the system says about a file that could not be written can be longer than the room before it
        self.note = if text.chars().count() > LONGEST_NOTE {
            text.chars().take(LONGEST_NOTE - 1).chain(['…']).collect()
        } else {
            text
        };
    }

    fn picture(&mut self) -> Sheet {
        self.is_picture = true;
        self.note.clear();
        let sheet = self.draw(self.now);
        self.is_picture = false;
        sheet
    }

    fn words(&self) -> String {
        let took = match self.installed.as_str() {
            "" => String::new(),
            took => format!(" {}{}.", took[..1].to_uppercase(), &took[1..]),
        };
        let crew: Vec<_> = self
            .crew
            .iter()
            .map(|m| format!("{} {}", m.square, m.name))
            .collect();
        let crew = if self.is_example {
            "An example crew:\n".to_string() + &crew.join("  ")
        } else {
            crew.join("  ")
        };
        format!(
            "☸ {}\n{crew}\nAll in one chat with Helmroom.{took}\nhelmroom.dev · Powered by AgentOSS",
            self.headline()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sailing(crew: Vec<Mate>) -> Hello {
        let mut hello = Hello::with(crew, "installed in 2 seconds".into());
        for ch in "Ada".chars() {
            hello.press(Key::Char(ch));
        }
        hello.press(Key::Enter);
        hello
    }

    #[test]
    fn the_captain_gets_the_typed_name_and_the_tools_that_are_here() {
        let mut hello = sailing(vec![mate(ProviderPlan::Claude), mate(ProviderPlan::Codex)]);
        assert!(!hello.is_finished());
        hello.draw(3.0);
        assert!(hello.is_finished());
        let words = hello.words();
        assert!(words.contains("Captain Ada has a crew of 2."), "{words}");
        assert!(words.contains("Claude  🟩 Codex"), "{words}");
        assert!(words.contains("Installed in 2 seconds."), "{words}");
        assert!(words.ends_with("Powered by AgentOSS"), "{words}");
    }

    #[test]
    fn without_a_tool_the_crew_is_called_an_example() {
        let words = sailing(Vec::new()).words();
        assert!(words.contains("ready for a crew"), "{words}");
        assert!(words.contains("An example crew:"), "{words}");
    }

    #[test]
    fn the_longest_name_stays_inside_the_card_all_the_way_round() {
        for step in 0..360_u16 {
            let (x, _) = orbit(f32::from(step).to_radians(), 1.0);
            let at = name_column(x, "OpenRouter");
            assert!(at >= 1 && at + 10 <= 75, "{at} at {step} degrees");
        }
    }

    #[test]
    fn neither_the_keys_nor_a_note_reach_powered_by_agentoss() {
        let keys: usize = KEYS
            .iter()
            .map(|(key, what)| key.chars().count() + 1 + what.len())
            .sum();
        let end = 2 + keys + BETWEEN_KEYS * (KEYS.len() - 1);
        assert!(
            end + BETWEEN_KEYS < POWERED_BY_AT,
            "the keys end at column {end}"
        );

        let mut hello = sailing(Vec::new());
        hello.note("Saved ~/Pictures/helmroom-card.png".into());
        assert_eq!(hello.note, "Saved ~/Pictures/helmroom-card.png");
        hello.note("Could not save it: Permission denied (os error 13)".into());
        assert_eq!(hello.note, "Could not save it: Permission denied (os …");
        assert_eq!(hello.note.chars().count(), LONGEST_NOTE);
    }

    #[test]
    fn a_captain_nobody_names_is_nova() {
        let mut hello = Hello::with(Vec::new(), String::new());
        hello.draw(NAMES_ITSELF_AFTER + 0.1);
        assert!(hello.is_named);
        assert_eq!(hello.captain(), "Nova");
    }
}
