//! Arithmetic copied from code that Kani cannot reach: private functions, and one that runs inside a
//! database transaction. Each copy names its source, and a test in `tests/` runs it beside that source.

/// The five fields of a cron line: name, lowest value, highest value, and whether 7 also means Sunday.
// source: `CronSchedule::parse` in crates/helmroom-core/src/schedules.rs
pub const CRON_FIELDS: [(&str, u32, u32, bool); 5] = [
    ("minute", 0, 59, false),
    ("hour", 0, 23, false),
    ("day of month", 1, 31, false),
    ("month", 1, 12, false),
    ("day of week", 0, 7, true),
];

/// One item of a cron field, after its numbers were read and found to be in the range of the field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CronItem {
    /// `*` or `*/step`
    Every,
    /// `a-b` or `a-b/step`
    Range(u32, u32),
    /// `a/step`
    From(u32),
    /// `a`
    One(u32),
}

/// The first and the last value that an item stands for.
// source: `parse_cron_field` in crates/helmroom-core/src/schedules.rs, `let (start, end) = ...`
#[must_use]
pub const fn cron_bounds(item: CronItem, min: u32, max: u32, is_dow: bool) -> (u32, u32) {
    match item {
        CronItem::Every => (min, if is_dow { 6 } else { max }),
        CronItem::Range(a, b) => (a, b),
        CronItem::From(a) => (a, if is_dow && a <= 6 { 6 } else { max }),
        CronItem::One(a) => (a, a),
    }
}

/// The largest step a field takes.
// source: `parse_cron_field`, `let step_max = ...`
#[must_use]
pub const fn cron_step_max(min: u32, max: u32) -> u32 {
    max.saturating_sub(min).saturating_add(1)
}

/// One bit per value from `start` to `end` in steps of `step`.
// source: `parse_cron_field`, `let mut v = start; while v <= end { ... }`
#[must_use]
pub const fn cron_mask(start: u32, end: u32, step: u32, is_dow: bool) -> u64 {
    let mut mask = 0u64;
    let mut v = start;
    while v <= end {
        let bit = if is_dow && v == 7 { 0 } else { v };
        mask |= 1u64 << bit;
        match v.checked_add(step) {
            Some(next) => v = next,
            None => break,
        }
    }
    mask
}

/// Whether a field holds a value.
// source: `CronField::contains`
#[must_use]
pub const fn cron_contains(mask: u64, val: u32) -> bool {
    val < 64 && (mask & (1u64 << val)) != 0
}

/// The bits a field may set: one for each of its values, and for the day of the week 0 to 6, as 7 is Sunday again.
#[must_use]
pub const fn cron_allowed(min: u32, max: u32, is_dow: bool) -> u64 {
    let max = if is_dow { 6 } else { max };
    let up_to_max = (1u64 << (max + 1)) - 1;
    let below_min = (1u64 << min) - 1;
    up_to_max & !below_min
}

// source: crates/helmroom-store/src/auth.rs; the test `the_numbers_of_the_lockout_are_the_ones_of_the_store` compares them
pub const RATE_WINDOW_SECS: i64 = 300;
pub const RATE_MAX_FAILURES: i64 = 5;
pub const RATE_BASE_LOCKOUT_SECS: i64 = 60;
pub const RATE_MAX_LOCKOUT_SECS: i64 = 3600;

/// What the table `login_rate_limits` keeps for one address or one handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bucket {
    pub failures: i64,
    pub window_start: i64,
    pub locked_until: i64,
}

/// The row after one more failed sign-in at `now`.
// source: `record_rate_failure_tx` in crates/helmroom-store/src/db.rs
#[must_use]
pub fn after_a_failed_sign_in(existing: Option<Bucket>, now: i64) -> Bucket {
    let (failures, window_start) = match existing {
        Some(b) if now.saturating_sub(b.window_start) <= RATE_WINDOW_SECS => {
            (b.failures.saturating_add(1), b.window_start)
        }
        _ => (1, now),
    };
    let locked_until = if failures >= RATE_MAX_FAILURES {
        let shift = u32::try_from(failures.saturating_sub(RATE_MAX_FAILURES).min(6)).unwrap_or(6);
        let backoff = RATE_BASE_LOCKOUT_SECS
            .saturating_mul(1i64 << shift)
            .min(RATE_MAX_LOCKOUT_SECS);
        now.saturating_add(backoff)
    } else {
        0
    };
    Bucket {
        failures,
        window_start,
        locked_until,
    }
}

/// Whether a sign-in is refused at `now` without looking at the password.
// source: `check_login_rate_limit` in crates/helmroom-store/src/db.rs, `until > now`
#[must_use]
pub const fn is_locked(bucket: Option<Bucket>, now: i64) -> bool {
    match bucket {
        Some(b) => b.locked_until > now,
        None => false,
    }
}

/// The limit that the daemon passes for the pinned notes of an agent.
pub const PINS_LIMIT_BYTES: usize = helmroom_core::pins::AGENT_CONTEXT_PINS_MAX_BYTES;
pub const PINS_HEADING_BYTES: usize = "Pinned notes:\n".len();
pub const PINS_CUT_MARK_BYTES: usize = "...\n".len();

/// How a note is added to the pinned notes of an agent, with lengths in place of text.
///
/// `out_len` is what is written so far and `entry_len` the note with its line ends. `in_a_character` is how
/// far the cut has to move back to stand between two characters, and `blank_end` how much of the cut note
/// is blank at its end. The answer is the new length, or `None` when the note is left out.
// source: `format_context_pins_section` in crates/helmroom-core/src/pins.rs, the body of `for pin in pins`
#[must_use]
pub const fn pins_len_after_a_note(
    out_len: usize,
    entry_len: usize,
    max_bytes: usize,
    in_a_character: usize,
    blank_end: usize,
) -> Option<usize> {
    if out_len + entry_len <= max_bytes {
        return Some(out_len + entry_len);
    }
    let remaining = max_bytes.saturating_sub(out_len);
    if remaining > PINS_CUT_MARK_BYTES + 8 {
        let budget = remaining - PINS_CUT_MARK_BYTES - in_a_character;
        if budget > 0 {
            return Some(out_len + (budget - blank_end) + PINS_CUT_MARK_BYTES);
        }
    }
    None
}
