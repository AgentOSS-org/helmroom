use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use super::*;
use crate::db::scan_shared_workspace_disk;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn write(root: &Path, rel: &str, body: &str) -> std::io::Result<()> {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, body)
}

/// Sets a file's modification time to a fixed moment long ago, the way an untouched checkout looks.
fn age(root: &Path, rel: &str) -> std::io::Result<()> {
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    fs::File::options()
        .write(true)
        .open(root.join(rel))?
        .set_modified(old)
}

fn changed_paths(changes: &RunDiskChanges) -> Vec<&str> {
    let mut paths: Vec<&str> = changes.changed.iter().map(|f| f.path.as_str()).collect();
    paths.sort_unstable();
    paths
}

#[test]
fn a_complete_snapshot_reports_exactly_what_a_run_changed() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    for rel in ["notes.md", "docs/plan.md", "docs/old.md", "docs/same.md"] {
        write(root, rel, "before")?;
        age(root, rel)?;
    }
    write(root, ".helmroom/messages/prompt.md", "hidden")?;
    write(root, "node_modules/pkg/index.js", "generated")?;

    let before = RunDiskSnapshot::capture(root);
    assert!(before.is_complete());
    assert_eq!(before.len(), 4, "hidden and generated folders are skipped");
    assert!(!before.is_empty());

    let untouched = before.changes_since(root);
    assert!(untouched.complete);
    assert!(untouched.changed.is_empty());
    assert_eq!(untouched.removed, 0);
    assert!(!untouched.may_have_removed());

    write(root, "notes.md", "a longer body after the run")?;
    write(root, "reports/new.md", "new")?;
    age(root, "reports/new.md")?;
    fs::remove_file(root.join("docs/old.md"))?;

    let after = before.changes_since(root);
    assert!(after.complete);
    // why: the new file keeps an old modification time, and a complete snapshot still knows it was not there before
    assert_eq!(changed_paths(&after), vec!["notes.md", "reports/new.md"]);
    assert_eq!(after.removed, 1);
    assert!(after.may_have_removed());
    let notes = after
        .changed
        .iter()
        .find(|f| f.path == "notes.md")
        .ok_or("notes.md is reported")?;
    assert_eq!(notes.size_bytes, 27);
    Ok(())
}

#[test]
fn a_snapshot_of_a_large_workspace_stays_within_its_limits() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let total = 6_000;
    for i in 0..total {
        let rel = format!(
            "worktrees/wt-{}/crates/pkg-{}/src/module_{i}.rs",
            i % 4,
            i % 37
        );
        write(root, &rel, "// synthetic\n")?;
    }
    let limits = RunSnapshotLimits {
        max_files: 1_000,
        ..RunSnapshotLimits::DEFAULT
    };

    let (listing, _) = scan_shared_workspace_disk(root);
    assert_eq!(listing.len(), total);
    // why: the old record kept every path twice, as a map key with its size and time and again in a list
    let old_record_bytes: usize = listing.keys().map(|path| 2 * (24 + path.len()) + 16).sum();

    let bounded = RunDiskSnapshot::capture_with(root, limits);
    assert_eq!(bounded.len(), 1_000);
    assert!(!bounded.is_complete());
    assert_eq!(bounded.heap_bytes(), 1_000 * 24);

    let whole = RunDiskSnapshot::capture(root);
    assert!(whole.is_complete());
    assert_eq!(whole.len(), total);
    assert_eq!(whole.heap_bytes(), total * 24);
    assert!(
        whole.heap_bytes() * 5 < old_record_bytes,
        "{} bytes now against {old_record_bytes} bytes before",
        whole.heap_bytes()
    );

    // why: a walk that stopped early cannot tell a new file from one it never reached, so only fresh files count as changed
    for i in 0..total {
        age(
            root,
            &format!(
                "worktrees/wt-{}/crates/pkg-{}/src/module_{i}.rs",
                i % 4,
                i % 37
            ),
        )?;
    }
    let bounded = RunDiskSnapshot::capture_with(root, limits);
    write(root, "fresh.md", "written by the run")?;
    let changes = bounded.changes_since(root);
    assert!(!changes.complete);
    assert_eq!(changed_paths(&changes), vec!["fresh.md"]);
    assert_eq!(changes.removed, 0);
    assert!(changes.may_have_removed());
    Ok(())
}

#[test]
fn a_walk_stops_at_its_time_budget_and_at_its_folder_limits() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    for i in 0..3_000 {
        write(root, &format!("renders/frame_{i:05}.bin"), "x")?;
    }
    for i in 0..40 {
        write(root, &format!("src/dir_{i}/mod.rs"), "x")?;
    }

    let out_of_time = RunDiskSnapshot::capture_with(
        root,
        RunSnapshotLimits {
            time_budget: Duration::ZERO,
            ..RunSnapshotLimits::DEFAULT
        },
    );
    assert!(!out_of_time.is_complete());
    assert!(out_of_time.len() < 256, "{} files", out_of_time.len());

    let one_big_folder = RunDiskSnapshot::capture_with(
        root,
        RunSnapshotLimits {
            max_files_per_dir: 100,
            ..RunSnapshotLimits::DEFAULT
        },
    );
    assert!(!one_big_folder.is_complete());
    // why: the render folder gives up after its share, and every source folder behind it is still recorded
    assert_eq!(one_big_folder.len(), 100 + 40);

    let few_folders = RunDiskSnapshot::capture_with(
        root,
        RunSnapshotLimits {
            max_dirs: 10,
            ..RunSnapshotLimits::DEFAULT
        },
    );
    assert!(!few_folders.is_complete());
    assert!(few_folders.len() <= 2_000 + 10);
    Ok(())
}

#[test]
fn toolchains_and_caches_are_left_out_of_run_snapshots_but_stay_browsable() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let noise = [
        "tools/rustup/toolchains/stable/lib/libstd.rlib",
        "tools/cargo-home/registry/src/serde/lib.rs",
        "env/lib/python3.12/site-packages/numpy/core.py",
        "render/chunks/chunk_0001.bin",
        "render/ranges/range_0001.bin",
        "app/dist-server/entry.js",
        "fuzz/corpus/seed_0001",
        "work/tmp/scratch.txt",
        "work/cache/blob.bin",
        "tools/pyenv/versions/3.12/bin/python",
    ];
    for rel in noise {
        write(root, rel, "generated")?;
    }
    write(root, "src/main.rs", "fn main() {}")?;
    write(root, "tools/README.md", "kept")?;

    let before = RunDiskSnapshot::capture(root);
    assert!(before.is_complete());
    assert_eq!(before.len(), 2);

    // why: skipping a folder for authorship must not hide it from the workspace browser
    let (listing, folders) = scan_shared_workspace_disk(root);
    assert_eq!(listing.len(), noise.len() + 2);
    assert!(folders.contains(&"render/chunks".to_string()));

    write(root, "render/chunks/chunk_0002.bin", "generated")?;
    write(root, "src/lib.rs", "pub fn lib() {}")?;
    assert_eq!(
        changed_paths(&before.changes_since(root)),
        vec!["src/lib.rs"]
    );
    Ok(())
}

#[test]
fn only_real_files_inside_the_workspace_count_as_read() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("shared");
    write(&root, "notes.md", "x")?;
    write(&root, "docs/plan.md", "x")?;
    write(&root, ".hidden/secret.md", "x")?;
    write(&root, "node_modules/pkg/index.js", "x")?;
    write(&root, "work/tmp/scratch.md", "x")?;
    write(tmp.path(), "outside.md", "x")?;
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(tmp.path(), root.join("link"))?;
        std::os::unix::fs::symlink(root.join("notes.md"), root.join("alias.md"))?;
    }

    let found = existing_run_files(
        &root,
        [
            "notes.md",
            "docs/plan.md",
            "./docs/plan.md",
            "docs",
            "docs/missing.md",
            ".hidden/secret.md",
            "node_modules/pkg/index.js",
            "work/tmp/scratch.md",
            "link/outside.md",
            "alias.md",
            "../outside.md",
            "/etc/passwd",
            "cat",
        ],
    );
    assert_eq!(
        found,
        vec![
            "notes.md".to_string(),
            "docs/plan.md".to_string(),
            "docs/plan.md".to_string(),
            "work/tmp/scratch.md".to_string(),
        ]
    );
    assert!(existing_run_files(&tmp.path().join("absent"), ["notes.md"]).is_empty());
    Ok(())
}
