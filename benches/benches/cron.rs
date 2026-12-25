use std::hint::black_box;

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use helmroom_core::schedules::{
    CronSchedule, ScheduleKind, next_cron_fire_after, preview_next_fires_from_spec,
};

// 2026-12-24 12:00:00 UTC
const NOW: i64 = 1_798_113_600;

const EXPRESSIONS: [(&str, &str); 8] = [
    ("every minute", "* * * * *"),
    ("every 5 minutes", "*/5 * * * *"),
    ("weekdays at 9", "0 9 * * 1-5"),
    ("first of the month", "0 0 1 * *"),
    ("steps, lists and ranges", "*/15 0,12 1-15/2 */3 1-5"),
    ("day 13 or a Friday", "30 6 13 * 5"),
    ("the 31st", "59 23 31 * *"),
    ("29 February", "0 0 29 2 *"),
];

fn next_fire(c: &mut Criterion) {
    let mut group = c.benchmark_group("next_cron_fire_after");
    for (name, expr) in EXPRESSIONS {
        let at = next_cron_fire_after(expr, -300, NOW).expect("a next time");
        assert!(at > NOW && at % 60 == 0, "{name}: {at}");
        group.bench_with_input(BenchmarkId::from_parameter(name), expr, |b, expr| {
            b.iter(|| next_cron_fire_after(black_box(expr), -300, black_box(NOW)));
        });
    }
    group.finish();
}

// why: the scheduler parses once and asks for the next time often, so the two are also measured apart
fn parse_and_search(c: &mut Criterion) {
    let mut group = c.benchmark_group("cron/parts");
    let (_, complex) = EXPRESSIONS[4];
    group.bench_function("parse", |b| {
        b.iter(|| CronSchedule::parse(black_box(complex)));
    });
    let parsed = CronSchedule::parse("0 0 29 2 *").expect("valid");
    group.bench_function("search for 29 February", |b| {
        b.iter(|| parsed.next_fire_after(0, black_box(NOW)));
    });
    group.bench_function("preview of 20 times", |b| {
        b.iter(|| {
            preview_next_fires_from_spec(
                ScheduleKind::Cron,
                None,
                Some(black_box(complex)),
                120,
                None,
                NOW,
                20,
                60,
            )
        });
    });
    group.finish();
}

criterion_group!(benches, next_fire, parse_and_search);
criterion_main!(benches);
