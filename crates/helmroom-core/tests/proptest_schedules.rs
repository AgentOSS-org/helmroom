//! Made-up cron expressions, time zones and instants for the schedule calculator.
//!
//! A failing case is saved beside this file as `proptest_schedules.proptest-regressions` and tried first on later runs.

use std::collections::BTreeSet;

use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, NaiveDateTime, TimeZone, Timelike, Utc};
use helmroom_core::schedules::{CronSchedule, next_cron_fire_after};
use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::select;
use proptest::test_runner::FileFailurePersistence;

fn config(cases: u32) -> ProptestConfig {
    let mut config = ProptestConfig::default();
    // why: PROPTEST_CASES=<n> must still raise the count for a deeper run
    if std::env::var_os("PROPTEST_CASES").is_none() {
        config.cases = cases;
    }
    config.failure_persistence = Some(Box::new(FileFailurePersistence::WithSource(
        "proptest-regressions",
    )));
    config
}

#[derive(Debug, Clone, Copy)]
struct Bounds {
    min: u32,
    max: u32,
    day_of_week: bool,
}

const MINUTE: Bounds = Bounds {
    min: 0,
    max: 59,
    day_of_week: false,
};
const HOUR: Bounds = Bounds {
    min: 0,
    max: 23,
    day_of_week: false,
};
const DAY_OF_MONTH: Bounds = Bounds {
    min: 1,
    max: 31,
    day_of_week: false,
};
const MONTH: Bounds = Bounds {
    min: 1,
    max: 12,
    day_of_week: false,
};
const DAY_OF_WEEK: Bounds = Bounds {
    min: 0,
    max: 7,
    day_of_week: true,
};

/// One comma-separated part of a cron field.
#[derive(Debug, Clone, Copy)]
enum Item {
    Star,
    StarStep(u32),
    Single(u32),
    Range(u32, u32),
    RangeStep(u32, u32, u32),
    SingleStep(u32, u32),
}

impl Item {
    fn text(self) -> String {
        match self {
            Self::Star => "*".to_string(),
            Self::StarStep(step) => format!("*/{step}"),
            Self::Single(value) => value.to_string(),
            Self::Range(start, end) => format!("{start}-{end}"),
            Self::RangeStep(start, end, step) => format!("{start}-{end}/{step}"),
            Self::SingleStep(start, step) => format!("{start}/{step}"),
        }
    }
}

fn item(bounds: Bounds) -> impl Strategy<Value = Item> {
    let value = bounds.min..=bounds.max;
    let step = 1..=(bounds.max - bounds.min + 1);
    let range = (value.clone(), value.clone()).prop_map(|(a, b)| (a.min(b), a.max(b)));
    prop_oneof![
        1 => Just(Item::Star),
        2 => step.clone().prop_map(Item::StarStep),
        4 => value.clone().prop_map(Item::Single),
        2 => range.clone().prop_map(|(start, end)| Item::Range(start, end)),
        1 => (range, step.clone()).prop_map(|((start, end), step)| Item::RangeStep(start, end, step)),
        1 => (value, step).prop_map(|(start, step)| Item::SingleStep(start, step)),
    ]
}

fn field(bounds: Bounds) -> impl Strategy<Value = Vec<Item>> {
    prop_oneof![
        2 => Just(vec![Item::Star]),
        3 => vec(item(bounds), 1..=3),
    ]
}

fn field_text(items: &[Item]) -> String {
    items
        .iter()
        .map(|item| item.text())
        .collect::<Vec<_>>()
        .join(",")
}

/// The values a field selects, worked out from the items and not from the parser.
fn field_values(items: &[Item], bounds: Bounds) -> BTreeSet<u32> {
    // why: `*` in day-of-week is Sunday to Saturday as 0-6, and 7 is a second name for Sunday
    let star_end = if bounds.day_of_week { 6 } else { bounds.max };
    let mut values = BTreeSet::new();
    for item in items {
        let (start, end, step) = match *item {
            Item::Star => (bounds.min, star_end, 1),
            Item::StarStep(step) => (bounds.min, star_end, step),
            Item::Single(value) => (value, value, 1),
            Item::Range(start, end) => (start, end, 1),
            Item::RangeStep(start, end, step) => (start, end, step),
            Item::SingleStep(start, step) if start == 7 && bounds.day_of_week => (7, 7, step),
            Item::SingleStep(start, step) => (start, star_end, step),
        };
        let mut value = start;
        while value <= end {
            values.insert(if bounds.day_of_week && value == 7 {
                0
            } else {
                value
            });
            value += step;
        }
    }
    values
}

#[derive(Debug, Clone)]
struct Spec {
    minute: Vec<Item>,
    hour: Vec<Item>,
    day_of_month: Vec<Item>,
    month: Vec<Item>,
    day_of_week: Vec<Item>,
    gap: &'static str,
}

fn spec() -> impl Strategy<Value = Spec> {
    static GAPS: [&str; 4] = [" ", " ", "  ", "\t"];
    // why: the last days of the short months are where a date can fail to exist
    let day_of_month = prop_oneof![
        3 => field(DAY_OF_MONTH),
        1 => (28u32..=31).prop_map(|day| vec![Item::Single(day)]),
    ];
    let month = prop_oneof![
        3 => field(MONTH),
        1 => select(vec![2u32, 4, 6, 9, 11]).prop_map(|month| vec![Item::Single(month)]),
    ];
    let any_day = (
        field(MINUTE),
        field(HOUR),
        day_of_month,
        month,
        field(DAY_OF_WEEK),
        select(&GAPS[..]),
    )
        .prop_map(
            |(minute, hour, day_of_month, month, day_of_week, gap)| Spec {
                minute,
                hour,
                day_of_month,
                month,
                day_of_week,
                gap,
            },
        );
    // why: 29 February is the rarest date an expression can name, up to eight years away
    let leap_day = (field(MINUTE), field(HOUR)).prop_map(|(minute, hour)| Spec {
        minute,
        hour,
        day_of_month: vec![Item::Single(29)],
        month: vec![Item::Single(2)],
        day_of_week: vec![Item::Star],
        gap: " ",
    });
    prop_oneof![
        9 => any_day,
        1 => leap_day,
    ]
}

impl Spec {
    fn expr(&self) -> String {
        [
            &self.minute,
            &self.hour,
            &self.day_of_month,
            &self.month,
            &self.day_of_week,
        ]
        .map(|items| field_text(items))
        .join(self.gap)
    }

    fn model(&self) -> Model {
        Model {
            minutes: field_values(&self.minute, MINUTE),
            hours: field_values(&self.hour, HOUR),
            days_of_month: field_values(&self.day_of_month, DAY_OF_MONTH),
            months: field_values(&self.month, MONTH),
            days_of_week: field_values(&self.day_of_week, DAY_OF_WEEK),
            // why: only a bare `*` leaves a day field open; `*/1` or `*,5` counts as a restriction
            any_day_of_month: field_text(&self.day_of_month) == "*",
            any_day_of_week: field_text(&self.day_of_week) == "*",
        }
    }
}

#[derive(Debug)]
struct Model {
    minutes: BTreeSet<u32>,
    hours: BTreeSet<u32>,
    days_of_month: BTreeSet<u32>,
    months: BTreeSet<u32>,
    days_of_week: BTreeSet<u32>,
    any_day_of_month: bool,
    any_day_of_week: bool,
}

impl Model {
    fn day_matches(&self, date: NaiveDate) -> bool {
        let by_date = self.days_of_month.contains(&date.day());
        let by_weekday = self
            .days_of_week
            .contains(&date.weekday().num_days_from_sunday());
        let day = match (self.any_day_of_month, self.any_day_of_week) {
            (true, true) => true,
            (false, true) => by_date,
            (true, false) => by_weekday,
            // why: with both day fields restricted, cron fires when either one matches
            (false, false) => by_date || by_weekday,
        };
        day && self.months.contains(&date.month())
    }

    fn matches(&self, local: NaiveDateTime) -> bool {
        local.second() == 0
            && self.minutes.contains(&local.minute())
            && self.hours.contains(&local.hour())
            && self.day_matches(local.date())
    }

    /// False for a date that no calendar has, such as 31 April with any weekday.
    fn can_fire(&self) -> bool {
        let longest = |month: u32| match month {
            2 => 29,
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        };
        !self.any_day_of_week
            || self
                .months
                .iter()
                .any(|month| self.days_of_month.iter().any(|day| *day <= longest(*month)))
    }

    /// The first matching minute in `[from, until)`, found by walking the calendar one day at a time.
    fn first_match_between(&self, from: NaiveDateTime, until: NaiveDateTime) -> Option<String> {
        let mut day = from.date();
        while day <= until.date() {
            if self.day_matches(day) {
                let low = if day == from.date() {
                    (from.hour(), from.minute())
                } else {
                    (0, 0)
                };
                let high = if day == until.date() {
                    (until.hour(), until.minute())
                } else {
                    (24, 0)
                };
                let hit = self
                    .hours
                    .iter()
                    .flat_map(|hour| self.minutes.iter().map(move |minute| (*hour, *minute)))
                    .find(|at| *at >= low && *at < high);
                if let Some((hour, minute)) = hit {
                    return Some(format!("{day} {hour:02}:{minute:02}"));
                }
            }
            day = day.succ_opt()?;
        }
        None
    }
}

fn local_time(tz_offset_mins: i32, unix: i64) -> Result<NaiveDateTime, TestCaseError> {
    FixedOffset::east_opt(tz_offset_mins * 60)
        .and_then(|offset| offset.timestamp_opt(unix, 0).single())
        .map(|at| at.naive_local())
        .ok_or_else(|| TestCaseError::fail(format!("{unix} has no local time at {tz_offset_mins}")))
}

/// Checks one answer of the calculator against the model: later than `after`, on a matching minute, and the first such minute.
fn check_fire(
    model: &Model,
    tz_offset_mins: i32,
    after: i64,
    next: i64,
) -> Result<(), TestCaseError> {
    prop_assert!(next > after, "{next} is not after {after}");
    let fire = local_time(tz_offset_mins, next)?;
    prop_assert!(model.matches(fire), "{fire} does not match the expression");
    let first_candidate = local_time(tz_offset_mins, (after.div_euclid(60) + 1) * 60)?;
    let earlier = model.first_match_between(first_candidate, fire);
    prop_assert!(earlier.is_none(), "{earlier:?} matches before {fire}");
    Ok(())
}

fn tz_offset() -> impl Strategy<Value = i32> {
    static NAMED: [i32; 7] = [0, -720, 840, 330, 345, -210, 765];
    prop_oneof![
        2 => select(&NAMED[..]),
        3 => -720..=840,
    ]
}

/// An instant between 1896 and 2300, which takes in the century years that are not leap years.
fn calendar_instant() -> impl Strategy<Value = i64> {
    let month_end = (
        1896i32..2300,
        1u32..=12,
        27u32..=31,
        select(vec![0u32, 23]),
        select(vec![0u32, 59]),
        0u32..60,
    )
        .prop_map(|(year, month, day, hour, minute, second)| {
            NaiveDate::from_ymd_opt(year, month, day)
                .or_else(|| NaiveDate::from_ymd_opt(year, month, 28))
                .and_then(|date| date.and_hms_opt(hour, minute, second))
                .map_or(0, |at| at.and_utc().timestamp())
        });
    // why: 1900, 2100 and 2200 are not leap years, so these are the eight-year waits for a 29 February
    let long_wait =
        (select(vec![1896i32, 2096, 2196]), 0i64..8 * 366 * 86_400).prop_map(|(year, seconds)| {
            NaiveDate::from_ymd_opt(year, 1, 1)
                .and_then(|date| date.and_hms_opt(0, 0, 0))
                .map_or(0, |at| at.and_utc().timestamp() + seconds)
        });
    prop_oneof![
        3 => -2_335_219_200i64..10_413_792_000,
        2 => month_end,
        1 => long_wait,
    ]
}

fn any_instant() -> impl Strategy<Value = i64> {
    let edges = vec![
        i64::MIN,
        i64::MAX,
        0,
        DateTime::<Utc>::MIN_UTC.timestamp(),
        DateTime::<Utc>::MAX_UTC.timestamp(),
    ];
    prop_oneof![
        2 => any::<i64>(),
        // why: the day or two next to each limit is where a time zone offset can push local time out of range
        3 => (select(edges), -200_000i64..=200_000).prop_map(|(edge, by)| edge.saturating_add(by)),
        1 => calendar_instant(),
    ]
}

fn any_offset() -> impl Strategy<Value = i32> {
    prop_oneof![
        1 => any::<i32>(),
        1 => -800..=900,
        2 => tz_offset(),
    ]
}

/// Text from the cron alphabet, most of it not a valid expression.
fn cron_like() -> impl Strategy<Value = String> {
    prop_oneof![
        2 => vec("[0-9*/,-]{1,6}", 5).prop_map(|fields| fields.join(" ")),
        1 => "[0-9*/, \t-]{0,24}",
        2 => spec().prop_map(|spec| spec.expr()),
        2 => (spec(), any::<proptest::sample::Index>(), "[0-9*/,a-z -]").prop_map(|(spec, at, text)| {
            let mut expr = spec.expr();
            let at = at.index(expr.len());
            expr.replace_range(at..=at, &text);
            expr
        }),
    ]
}

proptest! {
    #![proptest_config(config(256))]

    #[test]
    fn any_text_instant_and_offset_is_answered_without_a_panic(
        expr in prop_oneof![
            1 => vec(any::<char>(), 0..40).prop_map(String::from_iter),
            3 => cron_like(),
        ],
        tz_offset_mins in any_offset(),
        after in any_instant(),
    ) {
        let parsed = CronSchedule::parse(&expr);
        let next = next_cron_fire_after(&expr, tz_offset_mins, after);
        if let Ok(next) = next {
            prop_assert!(parsed.is_ok());
            prop_assert!((-720..=840).contains(&tz_offset_mins));
            prop_assert!(next > after, "{next} is not after {after}");
        }
    }

    #[test]
    fn the_parser_accepts_exactly_the_expressions_that_can_fire(spec in spec()) {
        let expr = spec.expr();
        prop_assert_eq!(
            CronSchedule::parse(&expr).is_ok(),
            spec.model().can_fire(),
            "{}", expr
        );
    }

    #[test]
    fn every_accepted_expression_has_a_next_fire(
        expr in cron_like(),
        tz_offset_mins in tz_offset(),
        after in calendar_instant(),
    ) {
        if CronSchedule::parse(&expr).is_ok() {
            let next = next_cron_fire_after(&expr, tz_offset_mins, after);
            prop_assert!(next.is_ok(), "{expr:?} was accepted but never fires: {next:?}");
        }
    }

    #[test]
    fn the_next_fire_is_the_first_matching_minute_after_the_instant(
        spec in spec().prop_filter("the expression names a date that exists", |spec| spec.model().can_fire()),
        tz_offset_mins in tz_offset(),
        after in calendar_instant(),
        part in 0i64..8,
    ) {
        let model = spec.model();
        let expr = spec.expr();

        let next = next_cron_fire_after(&expr, tz_offset_mins, after);
        prop_assert!(next.is_ok(), "{expr:?} did not fire: {next:?}");
        let next = next.unwrap();
        check_fire(&model, tz_offset_mins, after, next)?;

        // why: asking again from a fire time must move on, never repeat that minute
        let again = next_cron_fire_after(&expr, tz_offset_mins, next);
        prop_assert!(again.is_ok(), "{expr:?} did not fire again: {again:?}");
        check_fire(&model, tz_offset_mins, next, again.unwrap())?;

        let between = after + (next - after) * part / 8;
        prop_assert_eq!(next_cron_fire_after(&expr, tz_offset_mins, between).ok(), Some(next));
    }
}

#[test]
fn a_leap_day_is_found_across_a_century_year_that_is_not_a_leap_year() {
    let at = |year, month, day| {
        NaiveDate::from_ymd_opt(year, month, day)
            .and_then(|date| date.and_hms_opt(0, 0, 0))
            .map(|at| at.and_utc().timestamp())
    };
    let after = at(2096, 3, 1).expect("date");
    assert_eq!(
        next_cron_fire_after("0 0 29 2 *", 0, after).ok(),
        at(2104, 2, 29)
    );
}

// why: the shrunk input of a bug the properties found stays as a plain test, so it still runs if the generators change
#[test]
fn an_instant_at_the_edge_of_the_calendar_is_refused_without_a_panic() {
    assert!(next_cron_fire_after("* * * * *", 53, 8_210_266_876_739).is_err());
    let first = DateTime::<Utc>::MIN_UTC.timestamp();
    assert!(next_cron_fire_after("* * * * *", -720, first).is_err());
}
