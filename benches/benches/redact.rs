use std::hint::black_box;

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use helmroom_benches::{KIB, MadeUp};
use helmroom_core::security::redact_secrets;

fn redact(c: &mut Criterion) {
    let mut made_up = MadeUp::default();
    let inputs = [
        ("clean text", "4 KiB", made_up.text(4 * KIB)),
        (
            "secret in every 2nd line",
            "4 KiB",
            made_up.text_with_secrets(4 * KIB, 2),
        ),
        ("clean text", "500 KiB", made_up.text(500 * KIB)),
        (
            "secret in every 20th line",
            "500 KiB",
            made_up.text_with_secrets(500 * KIB, 20),
        ),
        (
            "secret in every 2nd line",
            "500 KiB",
            made_up.text_with_secrets(500 * KIB, 2),
        ),
    ];
    let mut group = c.benchmark_group("redact_secrets");
    for (name, size, input) in inputs {
        let out = redact_secrets(&input);
        // why: a benchmark of text "with secrets" that redacts nothing would measure the wrong thing
        assert_eq!(
            out.contains("[REDACTED]"),
            name != "clean text",
            "{name}, {size}"
        );
        assert_eq!(out.lines().count(), input.lines().count());
        group.throughput(Throughput::Bytes(input.len() as u64));
        if input.len() > 64 * KIB {
            group.sample_size(30);
        }
        group.bench_with_input(BenchmarkId::new(name, size), &input, |b, input| {
            b.iter(|| redact_secrets(black_box(input)));
        });
    }
    group.finish();
}

criterion_group!(benches, redact);
criterion_main!(benches);
