use std::hint::black_box;
use std::thread;

use criterion::{Criterion, criterion_group, criterion_main};
use helmroom_benches::{filled_store, measuring, operator};

fn hot_reads(c: &mut Criterion) {
    // why: 500 crewmates and 50,000 shared files is a large installation; a test run only needs a small one
    let (missions, workers_each, files_each, messages) = if measuring() {
        (5, 100, 10_000, 2_000)
    } else {
        (2, 20, 150, 50)
    };
    let dir = tempfile::tempdir().expect("a folder for the database");
    let filled = filled_store(dir.path(), missions, workers_each, files_each, messages)
        .expect("a filled store");
    let (store, op) = (&filled.store, operator());
    let first = &filled.missions[0].id;

    assert_eq!(store.list_missions(&op).expect("missions").len(), missions);
    let all_workers = store.list_workers_lite(&op, None).expect("workers");
    assert_eq!(all_workers.len(), missions * workers_each);
    assert_eq!(
        store.list_workers(&op, Some(first)).expect("workers").len(),
        workers_each
    );
    let chat = store.list_chat_messages(&op, first, None).expect("chat");
    assert_eq!(chat.len(), messages.min(300));
    let (files, folders) = store
        .list_shared_workspace_preview(&op, first, 24)
        .expect("preview");
    assert!(!files.is_empty() && files.len() <= 24 && !folders.is_empty());

    let mut group = c.benchmark_group("store");
    group.bench_function("list_missions", |b| {
        b.iter(|| store.list_missions(black_box(&op)));
    });
    group.bench_function("list_workers_lite/all crews", |b| {
        b.iter(|| store.list_workers_lite(black_box(&op), None));
    });
    group.bench_function("list_workers_lite/one crew", |b| {
        b.iter(|| store.list_workers_lite(black_box(&op), Some(first)));
    });
    group.bench_function("list_workers/all crews", |b| {
        b.iter(|| store.list_workers(black_box(&op), None));
    });
    group.bench_function("list_chat_messages/newest 300", |b| {
        b.iter(|| store.list_chat_messages(black_box(&op), first, None));
    });
    group.bench_function("list_shared_workspace_preview/24 files", |b| {
        b.iter(|| store.list_shared_workspace_preview(black_box(&op), first, 24));
    });
    group.sample_size(20);
    group.bench_function("list_shared_files/one crew, every file", |b| {
        b.iter(|| store.list_shared_files(black_box(&op), first));
    });
    // why: the console asks from several tabs at once, and the four pooled readers are there for that
    for readers in [4, 8] {
        group.bench_function(
            format!("list_workers_lite/all crews, {readers} threads"),
            |b| {
                b.iter(|| {
                    thread::scope(|scope| {
                        for _ in 0..readers {
                            scope.spawn(|| store.list_workers_lite(black_box(&op), None));
                        }
                    });
                });
            },
        );
    }
    group.finish();
}

criterion_group!(benches, hot_reads);
criterion_main!(benches);
