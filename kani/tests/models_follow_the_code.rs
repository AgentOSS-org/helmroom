//! Kani proves `model`, and these tests show that `model` is the real code: each one runs a copy beside
//! its source over every input the source can get, or over a long made-up run of them.

use std::sync::Arc;

use helmroom_core::pins::{PinId, PinItem, PinScope, format_context_pins_section};
use helmroom_core::schedules::CronSchedule;
use helmroom_core::types::WorkspaceId;
use helmroom_core::{ErrorCode, FixedClock};
use helmroom_kani_proofs::model::{
    Bucket, CRON_FIELDS, CronItem, PINS_CUT_MARK_BYTES, PINS_LIMIT_BYTES, RATE_BASE_LOCKOUT_SECS,
    RATE_MAX_FAILURES, RATE_MAX_LOCKOUT_SECS, RATE_WINDOW_SECS, after_a_failed_sign_in,
    cron_bounds, cron_mask, cron_step_max, is_locked, pins_len_after_a_note,
};
use helmroom_store::CaptainStore;

/// The five bit sets of a parsed cron line, read from its `Debug` text, as the fields are private.
fn real_masks(expr: &str) -> [u64; 5] {
    let schedule = CronSchedule::parse(expr).unwrap_or_else(|err| panic!("{expr}: {err:?}"));
    let text = format!("{schedule:?}");
    let masks: Vec<u64> = text
        .split("mask: ")
        .skip(1)
        .map(|rest| {
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            digits.parse().expect("a number after `mask: `")
        })
        .collect();
    masks
        .try_into()
        .unwrap_or_else(|_| panic!("five fields in {text}"))
}

#[test]
fn the_model_of_a_cron_field_sets_the_bits_the_real_parser_sets() {
    let mut compared = 0usize;
    for (field, (_, min, max, is_dow)) in CRON_FIELDS.into_iter().enumerate() {
        let mut items = vec![(CronItem::Every, "*".to_string())];
        for a in min..=max {
            items.push((CronItem::One(a), a.to_string()));
            for b in a..=max {
                items.push((CronItem::Range(a, b), format!("{a}-{b}")));
            }
        }
        for (item, text) in items {
            for step in 0..=cron_step_max(min, max) {
                // why: step 0 stands for an item without `/step`, and a single number with a step runs on to the end of the field
                let (item, text) = match (item, step) {
                    (_, 0) => (item, text.clone()),
                    (CronItem::One(a), _) => (CronItem::From(a), format!("{text}/{step}")),
                    _ => (item, format!("{text}/{step}")),
                };
                let mut fields = ["*"; 5];
                fields[field] = &text;
                let (start, end) = cron_bounds(item, min, max, is_dow);
                let expected = cron_mask(start, end, step.max(1), is_dow);
                let real = real_masks(&fields.join(" "))[field];
                assert_eq!(real, expected, "field {field}, item {text}");
                compared += 1;
            }
        }
    }
    // why: every item of every field with every step, so the proof of the model is a proof of the parser
    assert_eq!(compared, 141_960, "the fields or their ranges changed");
}

#[test]
fn a_list_in_a_cron_field_is_the_union_of_its_items() {
    let (start, end) = cron_bounds(CronItem::Range(10, 20), 0, 59, false);
    let expected =
        cron_mask(start, end, 5, false) | cron_mask(3, 3, 1, false) | cron_mask(58, 59, 1, false);
    assert_eq!(real_masks("10-20/5,3,58-59 * * * *")[0], expected);
    let sunday_twice = cron_mask(7, 7, 1, true) | cron_mask(0, 0, 1, true);
    assert_eq!(real_masks("* * * * 7,0")[4], sunday_twice);
    assert_eq!(sunday_twice, 1);
}

#[test]
fn the_numbers_of_the_lockout_are_the_ones_of_the_store() {
    assert_eq!(RATE_WINDOW_SECS, helmroom_store::RATE_WINDOW_SECS);
    assert_eq!(RATE_MAX_FAILURES, helmroom_store::RATE_MAX_FAILURES);
    assert_eq!(
        RATE_BASE_LOCKOUT_SECS,
        helmroom_store::RATE_BASE_LOCKOUT_SECS
    );
    assert_eq!(RATE_MAX_LOCKOUT_SECS, helmroom_store::RATE_MAX_LOCKOUT_SECS);
}

struct SignIn {
    _dir: tempfile::TempDir,
    clock: Arc<FixedClock>,
    store: CaptainStore,
    model: Option<Bucket>,
}

const START: i64 = 1_800_000_000;

impl SignIn {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("a folder for the database");
        let clock = Arc::new(FixedClock::new(START));
        let store = CaptainStore::open_with_clock(dir.path().join("helmroom.db"), clock.clone())
            .expect("a store");
        Self {
            _dir: dir,
            clock,
            store,
            model: None,
        }
    }

    /// The seconds the real store asks the caller to wait, after the model was found to say the same.
    fn wait(&self, now: i64) -> Option<i64> {
        let real = self
            .store
            .check_login_rate_limit("203.0.113.7", "ada")
            .err()
            .map(|(err, wait)| {
                assert_eq!(err.code, ErrorCode::RateLimited);
                wait
            });
        let model = self
            .model
            .filter(|_| is_locked(self.model, now))
            .map(|b| b.locked_until - now);
        assert_eq!(real, model, "at second {}", now - START);
        real
    }

    /// A sign-in with a wrong password, in the real store and in the model.
    fn fail(&mut self, now: i64) {
        let workspace = WorkspaceId::default_workspace();
        let err = self
            .store
            .complete_operator_login(&workspace, "203.0.113.7", "ada", None, false)
            .expect_err("a wrong password");
        assert_eq!(err.code, ErrorCode::Unauthorized);
        self.model = Some(after_a_failed_sign_in(self.model, now));
    }
}

#[test]
fn the_real_store_locks_out_as_the_model_says() {
    let mut sign_in = SignIn::new();
    let mut longest = 0;
    let mut failures = 0;
    // why: one caller who tries again in the second the lock is over, for three hours
    for second in 0..3 * 3600 {
        let now = START + second;
        sign_in.clock.set(now);
        if sign_in.wait(now).is_none() {
            sign_in.fail(now);
            failures += 1;
            longest = longest.max(sign_in.wait(now).unwrap_or(0));
        }
    }
    // why: this is the finding that Kani proves for every run and not only for this one (see docs/VERIFICATION.md).
    // When it fails the lockout was repaired: change `after_a_failed_sign_in` and its proofs with it.
    assert_eq!(
        longest,
        4 * RATE_BASE_LOCKOUT_SECS,
        "the longest lockout of one caller"
    );
    // why: lockouts that doubled up to one hour, as the numbers of the store intend, would let 12 through
    assert_eq!(failures, 182, "wrong passwords tried in three hours");
}

#[test]
fn failures_that_arrive_together_reach_the_lockout_of_one_hour() {
    // why: sign-ins that are checked together all pass the check, and then each of them counts as a failure
    let mut sign_in = SignIn::new();
    let mut waits = Vec::new();
    for _ in 0..13 {
        sign_in.fail(START);
        waits.extend(sign_in.wait(START));
    }
    assert_eq!(waits, [60, 120, 240, 480, 960, 1920, 3600, 3600, 3600]);
}

#[test]
fn a_clock_that_was_set_back_and_a_damaged_row_do_not_break_the_lockout() {
    let mut sign_in = SignIn::new();
    for _ in 0..6 {
        sign_in.fail(START);
    }
    assert_eq!(sign_in.wait(START), Some(120));
    sign_in.clock.set(START - 86_400);
    assert_eq!(sign_in.wait(START - 86_400), Some(86_400 + 120));
    sign_in.clock.set(i64::MAX - 5);
    sign_in.fail(i64::MAX - 5);
    assert_eq!(sign_in.wait(i64::MAX - 5), None);
}

fn note(scope: PinScope, title: &str, tags: &[&str], body: &str) -> PinItem {
    PinItem {
        id: PinId::parse("pin-1").expect("id"),
        workspace_id: WorkspaceId::default_workspace(),
        scope,
        project_id: None,
        mission_id: None,
        worker_id: None,
        source_message_id: None,
        title: title.to_string(),
        body: body.to_string(),
        tags: tags.iter().map(ToString::to_string).collect(),
        include_in_agent_context: true,
        visible_to_crewmates: true,
        pinned_by: "operator".to_string(),
        created_at: 0,
        updated_at: 0,
    }
}

/// A note as `format_context_pins_section` writes it, with its line ends.
fn written(pin: &PinItem) -> String {
    let mut entry = format!("- [{}] {}", pin.scope.as_str(), pin.title);
    if !pin.tags.is_empty() {
        entry.push_str(&format!(" ({})", pin.tags.join(", ")));
    }
    entry.push('\n');
    for line in pin.body.lines() {
        entry.push_str(&format!("  {line}\n"));
    }
    entry
}

/// The pinned notes as the model says they are put together.
fn by_the_model(pins: &[PinItem], max_bytes: usize) -> Option<String> {
    if pins.is_empty() || max_bytes < 32 {
        return None;
    }
    let mut out = String::from("Pinned notes:\n");
    let mut included = 0;
    for entry in pins.iter().map(written) {
        let whole = out.len() + entry.len() <= max_bytes;
        let remaining = max_bytes.saturating_sub(out.len());
        let (mut in_a_character, mut blank_end) = (0, 0);
        if !whole && remaining > PINS_CUT_MARK_BYTES + 8 {
            let cut = remaining - PINS_CUT_MARK_BYTES;
            in_a_character = (0..4)
                .find(|back| entry.is_char_boundary(cut - back))
                .expect("a character is at most four bytes");
            let kept = &entry[..cut - in_a_character];
            blank_end = kept.len() - kept.trim_end().len();
        }
        let Some(len) =
            pins_len_after_a_note(out.len(), entry.len(), max_bytes, in_a_character, blank_end)
        else {
            break;
        };
        included += 1;
        if whole {
            out.push_str(&entry);
            assert_eq!(out.len(), len);
        } else {
            let cut = remaining - PINS_CUT_MARK_BYTES - in_a_character;
            out.push_str(entry[..cut].trim_end());
            out.push_str("...\n");
            assert_eq!(out.len(), len);
            break;
        }
    }
    (included > 0).then(|| out.trim_end().to_string())
}

#[test]
fn the_model_of_the_pinned_notes_writes_what_the_real_code_writes() {
    let sets = [
        vec![note(PinScope::Global, "Rules", &[], "one line")],
        vec![note(PinScope::Project, "note 0", &[], "")],
        vec![
            note(
                PinScope::Mission,
                "Zażółć gęślą jaźń",
                &["ci", "release"],
                "日本語のメモ\n\n  indented\n",
            ),
            note(PinScope::Worker, "🚀 launch", &["x"], "a\r\nb\n   \n\n"),
            note(PinScope::Global, "last", &[], "the end ✅"),
        ],
        vec![
            note(
                PinScope::Global,
                "blank end",
                &[],
                "text\n \n \n \n \n \n \n",
            ),
            note(PinScope::Global, "after", &[], "more"),
        ],
        (0..40)
            .map(|n| {
                note(
                    PinScope::Mission,
                    &format!("note {n}"),
                    &["t"],
                    &"ü".repeat(n * 13),
                )
            })
            .collect(),
    ];
    let mut compared = 0;
    for pins in &sets {
        let all: usize = pins.iter().map(|pin| written(pin).len()).sum();
        let limits = (0..=all + 40).chain([PINS_LIMIT_BYTES, usize::MAX - 1, usize::MAX]);
        for max_bytes in limits {
            let real = format_context_pins_section(pins, max_bytes);
            assert_eq!(real, by_the_model(pins, max_bytes), "limit {max_bytes}");
            if let Some(text) = real {
                assert!(text.len() <= max_bytes);
            }
            compared += 1;
        }
    }
    assert!(compared > 10_000, "{compared}");
}
