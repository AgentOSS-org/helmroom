use helmroom_core::schedules::{
    CronSchedule, MAX_PREVIEW_COUNT, ScheduleKind, format_interval_human, next_cron_fire_after,
    parse_interval_duration, preview_next_fires_from_spec, validate_tz_offset,
};

use crate::Input;

// why: outside these years chrono has no calendar, and the scheduler answers with an error instead of a time
const EARLIEST: i64 = -62_000_000_000;
const LATEST: i64 = 250_000_000_000;
const DAY: i64 = 86_400;

/// A second reading of the cron rules, written without chrono and without the search of the real code.
mod second_opinion {
    #[derive(Clone, Copy)]
    pub struct Field {
        pub values: u64,
        pub restricted: bool,
    }

    impl Field {
        pub const fn has(self, value: i64) -> bool {
            value >= 0 && value < 64 && self.values & (1 << value) != 0
        }
    }

    fn number(raw: &str, min: u32, max: u32) -> Option<u32> {
        if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        raw.parse().ok().filter(|n| (min..=max).contains(n))
    }

    fn field(raw: &str, min: u32, max: u32, day_of_week: bool) -> Option<Field> {
        let mut values = 0u64;
        for item in raw.split(',') {
            let (range, step) = match item.split_once('/') {
                Some((range, step)) => (range, Some(number(step, 1, max - min + 1)?)),
                None => (item, None),
            };
            let last = |from: u32| if day_of_week && from <= 6 { 6 } else { max };
            let (from, to) = if range == "*" {
                (min, last(min))
            } else if let Some((from, to)) = range.split_once('-') {
                let (from, to) = (number(from, min, max)?, number(to, min, max)?);
                (from <= to).then_some((from, to))?
            } else {
                let one = number(range, min, max)?;
                (one, if step.is_some() { last(one) } else { one })
            };
            for value in (from..=to).step_by(step.unwrap_or(1) as usize) {
                values |= 1 << if day_of_week { value % 7 } else { value };
            }
        }
        Some(Field {
            values,
            restricted: raw != "*",
        })
    }

    pub fn parse(expr: &str) -> Option<[Field; 5]> {
        let parts: Vec<&str> = expr.split_whitespace().collect();
        let [minute, hour, day, month, weekday] = parts[..] else {
            return None;
        };
        let fields = [
            field(minute, 0, 59, false)?,
            field(hour, 0, 23, false)?,
            field(day, 1, 31, false)?,
            field(month, 1, 12, false)?,
            field(weekday, 0, 7, true)?,
        ];
        let longest = [31, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
        let a_real_day = (1..=12)
            .any(|m| fields[3].has(m) && (1..=longest[m as usize - 1]).any(|d| fields[2].has(d)));
        (fields[4].restricted || a_real_day).then_some(fields)
    }

    // why: the usual way to get year, month and day from a count of days, so that this check does not trust chrono either
    pub const fn date_of(days_since_1970: i64) -> (i64, i64, i64) {
        let z = days_since_1970 + 719_468;
        let era = z.div_euclid(146_097);
        let day_of_era = z.rem_euclid(146_097);
        let year_of_era =
            (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
        let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let mp = (5 * day_of_year + 2) / 153;
        let day = day_of_year - (153 * mp + 2) / 5 + 1;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = year_of_era + era * 400 + (month <= 2) as i64;
        (year, month, day)
    }

    /// The first minute after `after` that the fields allow, looked for day by day.
    pub fn next(fields: [Field; 5], tz_offset_mins: i64, after: i64) -> Option<i64> {
        let [minute, hour, day, month, weekday] = fields;
        let local = (after.div_euclid(60) + 1) * 60 + tz_offset_mins * 60;
        let first_day = local.div_euclid(super::DAY);
        let first_minute = local.rem_euclid(super::DAY) / 60;
        let last_year = date_of(first_day).0 + 8;
        for days in first_day.. {
            let (year, month_now, day_now) = date_of(days);
            if year > last_year {
                break;
            }
            // why: the first day of 1970 was a Thursday
            let weekday_now = (days + 4).rem_euclid(7);
            let day_ok = match (day.restricted, weekday.restricted) {
                (true, true) => day.has(day_now) || weekday.has(weekday_now),
                _ => day.has(day_now) && weekday.has(weekday_now),
            };
            if !month.has(month_now) || !day_ok {
                continue;
            }
            let from = if days == first_day { first_minute } else { 0 };
            let found = (from..24 * 60).find(|m| hour.has(m / 60) && minute.has(m % 60));
            if let Some(minute_of_day) = found {
                return Some(days * super::DAY + minute_of_day * 60 - tz_offset_mins * 60);
            }
        }
        None
    }
}

fn past_the_calendar(expr: &str, tz_offset_mins: i32, after: i64) -> bool {
    next_cron_fire_after(expr, tz_offset_mins, after).is_err()
}

fn check_durations(text: &str) {
    if let Ok(secs) = parse_interval_duration(text) {
        assert!(secs >= 0, "a duration below zero");
        assert!(!format_interval_human(secs).is_empty());
    }
}

pub fn cron_schedule(data: &[u8]) {
    let mut input = Input::new(data);
    let plan = input.byte();
    let tz_offset_mins = match plan % 4 {
        0 => 0,
        1 => i32::from(input.byte()) * 15 - 720,
        _ => i32::try_from(input.number(2)).unwrap_or(0) - 800,
    };
    let after = match (plan / 4) % 4 {
        0 => 1_800_000_000 + i64::try_from(input.number(4)).unwrap_or(0),
        1 => i64::try_from(input.number(5)).unwrap_or(0) - 20_000_000_000,
        2 => EARLIEST + i64::try_from(input.number(5)).unwrap_or(0) * 300,
        _ => i64::from_be_bytes(input.number(8).to_be_bytes()),
    };
    let expr = input.rest();
    check_durations(&expr);

    let parsed = CronSchedule::parse(&expr);
    let fields = second_opinion::parse(&expr);
    assert_eq!(
        parsed.is_ok(),
        fields.is_some(),
        "one of two readings refuses {expr:?}"
    );
    let next = next_cron_fire_after(&expr, tz_offset_mins, after);
    let Some(fields) = fields else {
        assert!(next.is_err(), "a time for an expression that was refused");
        return;
    };
    if validate_tz_offset(tz_offset_mins).is_err() {
        assert!(next.is_err(), "a time in a zone that does not exist");
        return;
    }
    if !(EARLIEST..=LATEST).contains(&after) {
        // why: an error is right this far out, but a time that does not move forward never is
        assert!(next.is_ok_and(|at| at > after) || past_the_calendar(&expr, tz_offset_mins, after));
        return;
    }

    let expected = second_opinion::next(fields, i64::from(tz_offset_mins), after);
    assert_eq!(
        next.as_ref().ok().copied(),
        expected,
        "{expr:?} {tz_offset_mins} {after}"
    );
    let Some(at) = expected else {
        return;
    };
    assert!(at > after && at % 60 == 0, "{at} is no later whole minute");
    assert!(at - after <= 9 * 366 * DAY);
    let between = after + (at - after) / 2;
    assert_eq!(
        next_cron_fire_after(&expr, tz_offset_mins, between).ok(),
        Some(at)
    );
    assert_eq!(
        next_cron_fire_after(&expr, tz_offset_mins, at - 1).ok(),
        Some(at)
    );

    let count = usize::from(plan / 16);
    let preview = preview_next_fires_from_spec(
        ScheduleKind::Cron,
        None,
        Some(&expr),
        tz_offset_mins,
        None,
        after,
        count,
        60,
    );
    // why: an expression that was accepted fires again within eight years, so every later time exists too
    let times = preview.unwrap_or_else(|e| panic!("no preview for {expr:?}: {e:?}"));
    assert_eq!(times.len(), count.min(MAX_PREVIEW_COUNT));
    assert_eq!(times.first().copied().unwrap_or(at), at);
    assert!(
        times
            .windows(2)
            .all(|pair| pair[0] < pair[1] && pair[1] % 60 == 0)
    );
}
