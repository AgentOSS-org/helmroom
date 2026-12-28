//! What Kani proves. Run with `cargo kani` in this folder.

use helmroom_core::Timestamp;
use helmroom_core::pins::truncate_utf8_bytes;
use helmroom_core::security::has_leading_zero_bits;

use crate::model::{
    Bucket, CRON_FIELDS, CronItem, PINS_CUT_MARK_BYTES, PINS_HEADING_BYTES, RATE_BASE_LOCKOUT_SECS,
    RATE_MAX_FAILURES, RATE_MAX_LOCKOUT_SECS, RATE_WINDOW_SECS, after_a_failed_sign_in,
    cron_allowed, cron_bounds, cron_contains, cron_mask, cron_step_max, is_locked,
    pins_len_after_a_note,
};

/// Any text of up to `chars` characters, written into `buf`.
fn any_text(buf: &mut [u8; 8], chars: usize) -> &str {
    let mut len = 0;
    for _ in 0..chars {
        if kani::any() {
            let ch: char = kani::any();
            len += ch.encode_utf8(&mut buf[len..]).len();
        }
    }
    match core::str::from_utf8(&buf[..len]) {
        Ok(text) => text,
        Err(_) => unreachable!(),
    }
}

// The real `truncate_utf8_bytes`: any two characters of any width, cut at any number of bytes.
#[kani::proof]
#[kani::unwind(10)]
fn a_cut_text_is_a_whole_start_of_the_text_within_the_limit() {
    let mut buf = [0u8; 8];
    let raw = any_text(&mut buf, 2);
    let max_bytes: usize = kani::any();
    let out = truncate_utf8_bytes(raw, max_bytes);
    assert!(out.len() <= max_bytes);
    assert!(out.len() <= raw.len());
    assert!(raw.as_bytes()[..out.len()] == *out.as_bytes());
    if raw.len() <= max_bytes {
        assert!(out.len() == raw.len());
    } else {
        // why: a character is at most four bytes, so a cut never has to give up more than three
        assert!(max_bytes - out.len() <= 3);
        assert!(raw.is_char_boundary(out.len()));
    }
}

// The real `has_leading_zero_bits`: a digest of up to four bytes and any number of bits.
#[kani::proof]
#[kani::unwind(6)]
fn leading_zero_bits_are_counted_as_a_number_would_count_them() {
    let bytes: [u8; 4] = kani::any();
    let len: usize = kani::any_where(|n| *n <= 4);
    let bits: u8 = kani::any();
    let found = has_leading_zero_bits(&bytes[..len], bits);
    if len == 4 {
        assert!(found == (u32::from(bits) <= u32::from_be_bytes(bytes).leading_zeros()));
    }
    if usize::from(bits) > len * 8 {
        assert!(!found, "more zero bits than the digest has bits");
    }
    if found && bits > 0 {
        assert!(has_leading_zero_bits(&bytes[..len], bits - 1));
    }
}

// The real `Timestamp::checked_add_secs`.
#[kani::proof]
fn a_time_plus_seconds_is_exact_or_refused() {
    let (at, delta): (i64, i64) = kani::any();
    match Timestamp::from_unix_secs(at).checked_add_secs(delta) {
        Some(sum) => assert!(i128::from(sum.unix_secs()) == i128::from(at) + i128::from(delta)),
        None => {
            let exact = i128::from(at) + i128::from(delta);
            assert!(exact > i128::from(i64::MAX) || exact < i128::from(i64::MIN));
        }
    }
}

fn any_cron_item(min: u32, max: u32) -> CronItem {
    let in_range = |v: &u32| *v >= min && *v <= max;
    let a: u32 = kani::any_where(in_range);
    match kani::any::<u8>() % 4 {
        0 => CronItem::Every,
        1 => {
            let b: u32 = kani::any_where(in_range);
            kani::assume(a <= b);
            CronItem::Range(a, b)
        }
        2 => CronItem::From(a),
        _ => CronItem::One(a),
    }
}

// The model of `parse_cron_field`: every field, every kind of item, every value and every step.
#[kani::proof]
#[kani::unwind(62)]
fn a_cron_item_sets_bits_of_its_own_field_and_no_other() {
    let field: usize = kani::any_where(|n| *n < CRON_FIELDS.len());
    let (_, min, max, is_dow) = CRON_FIELDS[field];
    let item = any_cron_item(min, max);
    let step: u32 = kani::any_where(|s| *s >= 1 && *s <= cron_step_max(min, max));
    let (start, end) = cron_bounds(item, min, max, is_dow);
    assert!(start >= min && start <= end && end <= max);

    // why: Kani also fails this proof when `1u64 << bit` shifts by 64 or more, or when the loop runs longer than 61 times
    let mask = cron_mask(start, end, step, is_dow);
    let allowed = cron_allowed(min, max, is_dow);
    assert!(mask & !allowed == 0, "a bit outside the field");
    let first = if is_dow && start == 7 { 0 } else { start };
    assert!(cron_contains(mask, first), "the first value is missing");
    let asked: u32 = kani::any();
    if cron_contains(mask, asked) {
        assert!(asked <= if is_dow { 6 } else { max });
        assert!(asked >= if is_dow { 0 } else { min });
    }
}

// The model of `record_rate_failure_tx`: any stored row, even a damaged one, and any time.
#[kani::proof]
fn a_lockout_lasts_between_one_minute_and_one_hour() {
    let existing = if kani::any() {
        Some(Bucket {
            failures: kani::any(),
            window_start: kani::any(),
            locked_until: kani::any(),
        })
    } else {
        None
    };
    let now: i64 = kani::any();
    let next = after_a_failed_sign_in(existing, now);
    if next.failures >= RATE_MAX_FAILURES {
        assert!(next.locked_until >= now);
        if now <= i64::MAX - RATE_MAX_LOCKOUT_SECS {
            let wait = next.locked_until - now;
            assert!(wait >= RATE_BASE_LOCKOUT_SECS && wait <= RATE_MAX_LOCKOUT_SECS);
            assert!(is_locked(Some(next), now));
        }
    } else {
        assert!(next.locked_until == 0);
        assert!(!is_locked(Some(next), now) || now < 0);
    }
    if let Some(before) = existing
        && before.failures >= 0
    {
        assert!(next.failures >= 1);
        assert!(next.failures == 1 || next.failures >= before.failures);
    }
}

// The model of `record_rate_failure_tx`: one more failure in the same window never shortens the wait.
#[kani::proof]
fn one_more_failure_never_shortens_the_lockout() {
    let now: i64 = kani::any_where(|n| *n >= 0 && *n <= i64::MAX - RATE_MAX_LOCKOUT_SECS);
    let window_start: i64 =
        kani::any_where(|s| *s >= 0 && *s <= now && now - *s <= RATE_WINDOW_SECS);
    let failures: i64 = kani::any_where(|f| *f >= 0);
    let row = |failures| Bucket {
        failures,
        window_start,
        locked_until: 0,
    };
    let fewer = after_a_failed_sign_in(Some(row(failures)), now);
    let more = after_a_failed_sign_in(Some(row(failures.saturating_add(1))), now);
    assert!(more.locked_until >= fewer.locked_until);
}

// why: times up to the year 29349, so that no sum in the proof below saturates
const DAY_10_000: i64 = 864_000_000_000;

/// What holds for every row that one caller can reach by trying again whenever the lock is over.
fn reachable_one_after_another(b: Bucket) -> bool {
    let lockouts_so_far = match b.failures {
        5 => 60,
        6 => 60 + 120,
        7 => 60 + 120 + 240,
        _ => 0,
    };
    b.failures >= 1
        && b.failures <= 7
        && b.window_start >= 0
        && b.window_start <= DAY_10_000
        && b.locked_until >= 0
        && b.locked_until <= DAY_10_000 + RATE_MAX_LOCKOUT_SECS
        && (b.failures >= RATE_MAX_FAILURES || b.locked_until == 0)
        && (b.failures < RATE_MAX_FAILURES || b.locked_until - b.window_start >= lockouts_so_far)
}

// A finding, proved by induction over the model of `record_rate_failure_tx` and `check_login_rate_limit`:
// the window of five minutes starts at the first failure and is never moved, and the three lockouts of
// 1, 2 and 4 minutes are longer than it. So the eighth failure starts a new window, and the lockouts of
// 8, 16 and 32 minutes and of one hour (`RATE_MAX_LOCKOUT_SECS`) are never reached by one caller.
#[kani::proof]
fn one_caller_is_never_locked_out_for_more_than_four_minutes() {
    let before = if kani::any() {
        let b = Bucket {
            failures: kani::any(),
            window_start: kani::any(),
            locked_until: kani::any(),
        };
        kani::assume(reachable_one_after_another(b));
        Some(b)
    } else {
        None
    };
    let now: i64 = kani::any_where(|n| *n >= 0 && *n <= DAY_10_000);
    // why: the caller is let in to try again, and the clock did not go back
    kani::assume(!is_locked(before, now));
    if let Some(b) = before {
        kani::assume(now >= b.window_start);
    }

    let after = after_a_failed_sign_in(before, now);
    assert!(reachable_one_after_another(after));
    if after.failures >= RATE_MAX_FAILURES {
        assert!(after.locked_until - now <= 4 * RATE_BASE_LOCKOUT_SECS);
    }
}

// The model of `format_context_pins_section`: any lengths, any limit, any place of the cut.
#[kani::proof]
fn pinned_notes_never_take_more_bytes_than_the_limit() {
    let max_bytes: usize = kani::any_where(|m| *m >= 32);
    // why: no text is longer than `isize::MAX` bytes, which is why the real sum of two lengths cannot wrap
    let longest = isize::MAX.unsigned_abs();
    // why: what is written so far starts as the heading and only grows by a note that fits
    let out_len: usize =
        kani::any_where(|n| *n >= PINS_HEADING_BYTES && *n <= max_bytes && *n <= longest);
    let entry_len: usize = kani::any_where(|n| *n >= "- [x] \n".len() && *n <= longest);
    // why: a character is at most four bytes, so the cut moves back by at most three
    let in_a_character: usize = kani::any_where(|n| *n <= 3);
    let blank_end: usize = kani::any();

    let whole = out_len + entry_len <= max_bytes;
    let remaining = max_bytes - out_len;
    if !whole && remaining > PINS_CUT_MARK_BYTES + 8 {
        let cut_at = remaining - PINS_CUT_MARK_BYTES;
        // why: the real code slices the note at `cut_at`, which must be inside the note
        assert!(cut_at < entry_len);
        assert!(cut_at - in_a_character >= 6, "a cut note keeps some text");
        kani::assume(blank_end <= cut_at - in_a_character);
    } else {
        kani::assume(blank_end == 0);
    }

    match pins_len_after_a_note(out_len, entry_len, max_bytes, in_a_character, blank_end) {
        Some(len) => {
            assert!(len <= max_bytes);
            assert!(len >= out_len);
        }
        None => assert!(!whole && remaining <= PINS_CUT_MARK_BYTES + 8),
    }
}

// Two proofs that must fail, so that the proofs above are known to notice what they are there for.
// `should_panic` turns the verdict around: Kani accepts these only when it finds an input that breaks them.

// A cut at the byte limit without the step back to the start of a character.
#[kani::proof]
#[kani::should_panic]
#[kani::unwind(6)]
fn the_proof_notices_a_cut_inside_a_character() {
    let mut buf = [0u8; 8];
    let raw = any_text(&mut buf, 1);
    let max_bytes: usize = kani::any_where(|n| *n <= raw.len());
    assert!(raw.is_char_boundary(max_bytes));
}

// A day of the week that is given the bits of an ordinary field, so that 7 is not Sunday again.
#[kani::proof]
#[kani::should_panic]
#[kani::unwind(10)]
fn the_proof_notices_a_seventh_day_that_is_not_sunday() {
    let (_, min, max, is_dow) = CRON_FIELDS[4];
    let item = any_cron_item(min, max);
    let (start, end) = cron_bounds(item, min, max, is_dow);
    let mask = cron_mask(start, end, 1, false);
    assert!(mask & !cron_allowed(min, max, is_dow) == 0);
}
