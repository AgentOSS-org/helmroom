use std::hint::black_box;

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use helmroom_benches::{KIB, attached_skills, text_frame, tool_frames, write_frame};
use helmroom_core::skills::detect_pulled_skill_slugs_from_tool_frame as detect;

const SKILLS_DIR: &str = "/data/skills";

fn tool_calls_of_every_plan(c: &mut Criterion) {
    let attached = attached_skills(8);
    let mut group = c.benchmark_group("skill_pull_detect/tool call");
    for (plan, frame) in tool_frames() {
        let found = detect(&frame, SKILLS_DIR, &attached);
        assert!(found.contains(&"skill-05".to_string()), "{plan}: {found:?}");
        group.throughput(Throughput::Elements(1));
        group.bench_with_input(BenchmarkId::from_parameter(plan), &frame, |b, frame| {
            b.iter(|| detect(black_box(frame), SKILLS_DIR, &attached));
        });
    }
    group.finish();
}

fn lines_that_read_no_skill(c: &mut Criterion) {
    let attached = attached_skills(8);
    let mut group = c.benchmark_group("skill_pull_detect/no skill");
    let lines = [
        ("a piece of the answer", text_frame()),
        (
            "not JSON",
            "plain output of a tool, 64 bytes of it, as most lines are..".to_string(),
        ),
    ];
    for (name, line) in lines {
        assert!(detect(&line, SKILLS_DIR, &attached).is_empty());
        group.throughput(Throughput::Elements(1));
        group.bench_with_input(BenchmarkId::from_parameter(name), &line, |b, line| {
            b.iter(|| detect(black_box(line), SKILLS_DIR, &attached));
        });
    }
    group.finish();
}

// why: a file that an agent writes is one long string in the tool call, and every attached skill is looked for in all of it
fn large_write(c: &mut Criterion) {
    let mut group = c.benchmark_group("skill_pull_detect/large write");
    group.sample_size(20);
    for bytes in [16 * KIB, 500 * KIB] {
        let frame = write_frame(bytes);
        for skills in [1, 8, 32] {
            let attached = attached_skills(skills);
            assert!(detect(&frame, SKILLS_DIR, &attached).is_empty());
            group.throughput(Throughput::Bytes(frame.len() as u64));
            let id = BenchmarkId::new(format!("{skills} skills"), format!("{} KiB", bytes / KIB));
            group.bench_with_input(id, &frame, |b, frame| {
                b.iter(|| detect(black_box(frame), SKILLS_DIR, &attached));
            });
        }
    }
    group.finish();
}

criterion_group!(
    benches,
    tool_calls_of_every_plan,
    lines_that_read_no_skill,
    large_write
);
criterion_main!(benches);
