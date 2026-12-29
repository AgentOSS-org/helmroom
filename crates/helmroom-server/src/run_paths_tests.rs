use std::path::Path;

use super::*;

const ROOT: &str = "/data/helmroom/shared/m-0123456789";

fn observed(lines: &[&str]) -> Vec<String> {
    let mut paths = ObservedPaths::new(Path::new(ROOT));
    for line in lines {
        paths.observe_line(line);
    }
    paths.candidates().map(str::to_string).collect()
}

#[test]
fn tool_calls_of_every_provider_name_their_files() {
    let cases = [
        (
            "claude read with an absolute path",
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Read","input":{"file_path":"/data/helmroom/shared/m-0123456789/docs/plan.md"}}]}}"#,
            "docs/plan.md",
        ),
        (
            "claude shell command with a relative path",
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Bash","input":{"command":"cat ./notes.md | head -n 20","description":"Show notes"}}]}}"#,
            "notes.md",
        ),
        (
            "claude grep in a folder",
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Grep","input":{"pattern":"TODO","path":"reports/week-1.md"}}]}}"#,
            "reports/week-1.md",
        ),
        (
            "claude notebook",
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"NotebookEdit","input":{"notebook_path":"analysis/run.ipynb"}}]}}"#,
            "analysis/run.ipynb",
        ),
        (
            "codex command execution",
            r#"{"type":"item.started","item":{"id":"item_1","type":"command_execution","command":"bash -lc 'sed -n 1,40p specs/auth-contract.md'","aggregated_output":"","status":"in_progress"}}"#,
            "specs/auth-contract.md",
        ),
        (
            "codex file change",
            r#"{"type":"item.completed","item":{"id":"item_2","type":"file_change","changes":[{"path":"/data/helmroom/shared/m-0123456789/src/lib.rs","kind":"update"}]}}"#,
            "src/lib.rs",
        ),
        (
            "codex argument list with a working folder",
            r#"{"type":"response_item","payload":{"type":"function_call","name":"shell","arguments":"{\"command\":[\"bash\",\"-lc\",\"cat design/brief.md\"],\"workdir\":\"/data/helmroom/shared/m-0123456789\"}"}}"#,
            "design/brief.md",
        ),
        (
            "gemini tool use",
            r#"{"type":"tool_use","tool_name":"read_file","tool_id":"t1","parameters":{"file_path":"research/findings.md"}}"#,
            "research/findings.md",
        ),
        (
            "opencode tool part",
            r#"{"type":"tool_use","part":{"tool":"read","state":{"status":"running","input":{"filePath":"/data/helmroom/shared/m-0123456789/web/index.html"}}}}"#,
            "web/index.html",
        ),
        (
            "pi tool execution",
            r#"{"type":"tool_execution_start","toolName":"read","args":{"path":"Makefile"}}"#,
            "Makefile",
        ),
        (
            "a list of paths",
            r#"{"type":"tool_use","name":"read_many","input":{"paths":["a/one.md","a/two.md"]}}"#,
            "a/two.md",
        ),
        (
            "the folder spelled with its environment variable",
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Bash","input":{"command":"cat \"$HELMROOM_SHARED_DIR/handoff/status.md\" && cat ${HELMROOM_SHARED_DIR}/handoff/next.md"}}]}}"#,
            "handoff/status.md",
        ),
        (
            "a Windows path",
            r#"{"type":"tool_use","name":"Read","input":{"file_path":"\\data\\helmroom\\shared\\m-0123456789\\docs\\win.md"}}"#,
            "docs/win.md",
        ),
    ];
    for (what, line, expected) in cases {
        let found = observed(&[line]);
        assert!(found.iter().any(|rel| rel == expected), "{what}: {found:?}");
    }
    let both = observed(&[cases[11].1]);
    assert!(both.contains(&"handoff/next.md".to_string()), "{both:?}");
}

#[test]
fn text_results_and_paths_outside_the_workspace_are_not_reads() {
    let found = observed(&[
        // why: prose about a file is not a tool call on it
        r#"{"type":"assistant","message":{"content":[{"type":"text","text":"I will read docs/plan.md and notes.md next."}]}}"#,
        // why: a tool result lists files the agent did not open
        r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"docs/plan.md\nnotes.md\nsecret/keys.md"}]}}"#,
        r#"{"type":"item.completed","item":{"type":"command_execution","command":"ls","aggregated_output":"docs/plan.md\nnotes.md\n"}}"#,
        r#"{"type":"tool_use","name":"Read","input":{"file_path":"/etc/passwd"}}"#,
        r#"{"type":"tool_use","name":"Read","input":{"file_path":"/data/helmroom/shared/m-other/docs/plan.md"}}"#,
        r#"{"type":"tool_use","name":"Read","input":{"file_path":"../../outside.md"}}"#,
        r#"{"type":"tool_use","name":"Bash","input":{"command":"grep -rn --color=never needle . | sort -u"}}"#,
        "plain progress output mentioning docs/plan.md",
        r#"{"type":"stream_event","event":{"delta":{"text":"docs/plan.md"}}}"#,
        "{ not json with a path docs/plan.md",
    ]);
    assert_eq!(found, Vec::<String>::new());
}

#[test]
fn a_flood_of_paths_stays_within_the_per_line_and_per_run_limits() {
    let mut paths = ObservedPaths::new(Path::new(ROOT));
    let many: Vec<String> = (0..5_000).map(|i| format!("gen/file-{i}.md")).collect();
    let line = serde_json::json!({
        "type": "tool_use",
        "name": "Bash",
        "input": { "command": format!("cat {}", many.join(" ")) },
    })
    .to_string();
    paths.observe_line(&line);
    assert_eq!(paths.len(), MAX_NEW_PATHS_PER_LINE);

    for round in 0..200 {
        let batch: Vec<String> = (0..40).map(|i| format!("r{round}/f{i}.md")).collect();
        let line = serde_json::json!({ "type": "tool_use", "input": { "paths": batch } });
        paths.observe_line(&line.to_string());
    }
    assert_eq!(paths.len(), MAX_PATHS_PER_RUN);

    let huge = serde_json::json!({
        "type": "tool_use",
        "input": { "file_path": "late.md", "content": "x".repeat(MAX_LINE_BYTES) },
    });
    let mut fresh = ObservedPaths::new(Path::new(ROOT));
    fresh.observe_line(&huge.to_string());
    assert_eq!(
        fresh.len(),
        0,
        "an oversized line is skipped without parsing"
    );
}

fn read_of(file_path: &str) -> String {
    serde_json::json!({ "type": "tool_use", "name": "Read", "input": { "file_path": file_path } })
        .to_string()
}

fn command_of(command: &str) -> String {
    serde_json::json!({ "type": "tool_use", "name": "Bash", "input": { "command": command } })
        .to_string()
}

fn observed_in(workdir: &str, line: &str) -> Vec<String> {
    let mut paths = ObservedPaths::new(Path::new(workdir));
    paths.observe_line(line);
    paths.candidates().map(str::to_string).collect()
}

#[test]
fn a_windows_workspace_path_names_one_file_however_it_is_spelled() {
    // why: the folder is spelled as Windows gives it, short `RUNNER~1` name included, so this runs the same on every system
    let ws = r"C:\Users\RUNNER~1\AppData\Local\Temp\ws";
    let cases = [
        (
            "backslashes",
            read_of(r"C:\Users\RUNNER~1\AppData\Local\Temp\ws\src\file_7.rs"),
            vec!["src/file_7.rs"],
        ),
        (
            "forward slashes",
            read_of("C:/Users/RUNNER~1/AppData/Local/Temp/ws/src/file_7.rs"),
            vec!["src/file_7.rs"],
        ),
        (
            "a lowercase drive letter",
            read_of(r"c:\Users\RUNNER~1\AppData\Local\Temp\ws\docs\plan.md"),
            vec!["docs/plan.md"],
        ),
        (
            "the Git Bash spelling in a command",
            command_of("cat /c/Users/RUNNER~1/AppData/Local/Temp/ws/notes.md | head -n 5"),
            vec!["notes.md"],
        ),
        (
            "a file URI",
            read_of("file:///C:/Users/RUNNER~1/AppData/Local/Temp/ws/docs/a.md"),
            vec!["docs/a.md"],
        ),
        (
            "an absolute and a relative path in one command",
            command_of(r"type C:\Users\RUNNER~1\AppData\Local\Temp\ws\a.md && type src\b.rs"),
            vec!["a.md", "src/b.rs"],
        ),
        (
            "a file with a line number after it",
            command_of(r"code C:\Users\RUNNER~1\AppData\Local\Temp\ws\src\lib.rs:42"),
            vec!["src/lib.rs"],
        ),
        (
            "the workspace folder itself",
            read_of(r"C:\Users\RUNNER~1\AppData\Local\Temp\ws"),
            vec![],
        ),
        (
            "a file elsewhere under a short name",
            read_of(r"C:\Users\RUNNER~1\Documents\secret.txt"),
            vec![],
        ),
        (
            "a file elsewhere on another drive",
            read_of(r"D:\work\other\a.rs"),
            vec![],
        ),
        (
            "a sibling folder whose name starts the same",
            read_of(r"C:\Users\RUNNER~1\AppData\Local\Temp\ws-old\docs\plan.md"),
            vec![],
        ),
        (
            "a name no workspace file can have",
            read_of(r"C:\Users\RUNNER~1\AppData\Local\Temp\ws\docs\my~draft.md"),
            vec![],
        ),
    ];
    for (what, line, expected) in cases {
        assert_eq!(observed_in(ws, &line), expected, "{what}");
    }

    let plain = r"C:\work\ws";
    assert_eq!(
        observed_in(plain, &read_of(r"C:\work\ws\src\main.rs")),
        ["src/main.rs"]
    );
    assert_eq!(
        observed_in(
            plain,
            &command_of("cat /c/work/ws/src/main.rs c:/work/ws/b.md")
        ),
        ["b.md", "src/main.rs"]
    );
    assert_eq!(
        observed_in(plain, &read_of(r"C:\work\other\src\main.rs")),
        Vec::<String>::new()
    );
}

#[test]
fn an_absolute_path_is_never_also_read_as_a_relative_one() {
    // why: macOS keeps the data folder under "Application Support", so every absolute path there has a space in it
    let mac = "/Users/dev/Library/Application Support/org.agentoss.helmroom/shared/m-1";
    let cases = [
        (
            mac,
            read_of(
                "/Users/dev/Library/Application Support/org.agentoss.helmroom/shared/m-1/docs/plan.md",
            ),
            vec!["docs/plan.md"],
        ),
        (
            mac,
            command_of(
                "cat '/Users/dev/Library/Application Support/org.agentoss.helmroom/shared/m-1/a.md' b.md",
            ),
            vec!["a.md", "b.md"],
        ),
        (
            ROOT,
            command_of(
                "cat \"$HELMROOM_SHARED_DIR/handoff/status.md\" ${CAPTAIN_SHARED_DIR}/next.md",
            ),
            vec!["handoff/status.md", "next.md"],
        ),
        (
            ROOT,
            command_of("cat /data/helmroom/shared/m-0123456789/docs/plan.md:12"),
            vec!["docs/plan.md"],
        ),
        // why: each of these is cut by a character no workspace path has, and its tail is not a file of its own
        (ROOT, read_of("/home/dev/My~Backups/notes/plan.md"), vec![]),
        (
            ROOT,
            read_of("/data/helmroom/shared/m-0123456789/docs/my+draft.md"),
            vec![],
        ),
        (
            ROOT,
            command_of("cat ~/notes/plan.md $HOME/notes/todo.md"),
            vec![],
        ),
        (
            ROOT,
            command_of("curl https://example.com/docs/plan.md"),
            vec![],
        ),
    ];
    for (workdir, line, expected) in cases {
        assert_eq!(observed_in(workdir, &line), expected, "{line}");
    }
}

#[test]
fn the_work_for_a_line_does_not_depend_on_the_workspace() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let big = tmp.path().join("big");
    std::fs::create_dir_all(big.join("src")).expect("mkdir");
    for i in 0..3_000 {
        std::fs::write(big.join(format!("src/file_{i}.rs")), "x").expect("write");
    }
    let line = format!(
        r#"{{"type":"tool_use","name":"Read","input":{{"file_path":"{}/src/file_7.rs"}}}}"#,
        big.display().to_string().replace('\\', "/")
    );
    // why: the folder is never listed, so one that does not exist gives the same answer as one with thousands of files
    let mut in_big = ObservedPaths::new(&big);
    let mut in_missing = ObservedPaths::new(&tmp.path().join("missing"));
    in_big.observe_line(&line);
    in_missing
        .observe_line(r#"{"type":"tool_use","name":"Read","input":{"file_path":"src/file_7.rs"}}"#);
    assert!(in_big.contains("src/file_7.rs"));
    assert!(in_missing.contains("src/file_7.rs"));
    assert_eq!(in_big.len(), 1);
    assert_eq!(in_missing.len(), 1);
}

fn env_size(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|raw| raw.parse().ok())
        .unwrap_or(default)
}

/// Resident memory of this process in KiB, where the OS reports it.
fn resident_kib() -> Option<u64> {
    let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
    let pages: u64 = statm.split_whitespace().nth(1)?.parse().ok()?;
    Some(pages * 4)
}

/// One second of a busy agent's output: mostly reply text, some tool calls, some tool results.
fn synthetic_output(root: &Path, files: usize, lines: usize) -> Vec<String> {
    let prose = "Working through the next step and checking the result before moving on. ";
    (0..lines)
        .map(|i| match i % 20 {
            0..=2 => serde_json::json!({
                "type": "assistant",
                "message": { "content": [{
                    "type": "tool_use",
                    "name": if i % 2 == 0 { "Read" } else { "Bash" },
                    "input": if i % 2 == 0 {
                        serde_json::json!({ "file_path": format!("{}/{}", root.display(), bench_path((i * 37) % files)) })
                    } else {
                        serde_json::json!({ "command": format!("sed -n 1,80p {}", bench_path((i * 53) % files)) })
                    },
                }] },
            })
            .to_string(),
            3..=7 => serde_json::json!({
                "type": "user",
                "message": { "content": [{
                    "type": "tool_result",
                    "content": "fn synthetic() -> usize { 42 } // a line of file content\n".repeat(40),
                }] },
            })
            .to_string(),
            // why: one reply line in four says "file", "path", "tool" or "command", as agent prose about code does
            8..=10 => serde_json::json!({
                "type": "stream_event",
                "event": { "delta": { "type": "text_delta", "text": format!("{prose}The file is updated.") } },
            })
            .to_string(),
            _ => serde_json::json!({
                "type": "stream_event",
                "event": { "delta": { "type": "text_delta", "text": prose.repeat(2) } },
            })
            .to_string(),
        })
        .collect()
}

fn bench_path(i: usize) -> String {
    format!(
        "worktrees/wt-{}/crates/pkg-{}/src/dir_{}/module_{i}.rs",
        i % 8,
        i % 61,
        i % 13
    )
}

/// Run it with `cargo test -p helmroom-server --release --lib -- --ignored --nocapture run_tracking_cost`.
/// `RUN_BENCH_FILES`, `RUN_BENCH_TURNS` and `RUN_BENCH_LINES` change the sizes.
#[test]
#[ignore = "writes a large workspace; run on demand with --release -- --ignored --nocapture"]
fn run_tracking_cost_on_a_large_workspace() {
    use std::collections::{BTreeMap, BTreeSet};
    use std::time::Instant;

    use helmroom_store::{RunDiskSnapshot, existing_run_files, scan_shared_workspace_disk};

    let files = env_size("RUN_BENCH_FILES", 50_000);
    let turns = env_size("RUN_BENCH_TURNS", 20);
    let line_count = env_size("RUN_BENCH_LINES", 1_000);
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().join("shared");
    for i in 0..files {
        let path = root.join(bench_path(i));
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, "// synthetic\n").expect("write");
    }
    let lines = synthetic_output(&root, files, line_count);
    println!(
        "workspace of {files} files, {turns} agent runs in flight, {line_count} lines of output each"
    );

    // why: the small records are measured first, so memory the allocator keeps from the large ones cannot hide them
    let base = resident_kib();
    let started = Instant::now();
    let snapshots: Vec<RunDiskSnapshot> = (0..turns)
        .map(|_| RunDiskSnapshot::capture(&root))
        .collect();
    let new_capture_ms = started.elapsed().as_secs_f64() * 1000.0 / turns as f64;
    let after_new = resident_kib();
    let new_bytes = snapshots[0].heap_bytes();

    let started = Instant::now();
    let old_records: Vec<(BTreeMap<String, (u64, i64)>, _)> = (0..turns)
        .map(|_| {
            let (pre_files, _) = scan_shared_workspace_disk(&root);
            let pre_paths: Vec<String> = pre_files.keys().cloned().collect();
            (pre_files, pre_paths)
        })
        .collect();
    let old_capture_ms = started.elapsed().as_secs_f64() * 1000.0 / turns as f64;
    let after_old = resident_kib();
    let old_bytes: usize = old_records[0]
        .0
        .keys()
        .map(|path| 2 * (24 + path.capacity()) + 16)
        .sum();

    println!("\n| record held for a whole run | before | after |");
    println!("|---|---:|---:|");
    println!(
        "| bytes for one run (paths and marks, without allocator overhead) | {:.1} MiB | {:.2} MiB |",
        old_bytes as f64 / 1_048_576.0,
        new_bytes as f64 / 1_048_576.0
    );
    if let (Some(base), Some(after_new), Some(after_old)) = (base, after_new, after_old) {
        println!(
            "| resident memory added by {turns} runs in flight | {:.0} MiB | {:.1} MiB |",
            after_old.saturating_sub(after_new) as f64 / 1024.0,
            after_new.saturating_sub(base) as f64 / 1024.0
        );
    }
    println!("| time to take one record | {old_capture_ms:.0} ms | {new_capture_ms:.0} ms |");

    let (pre_files, pre_paths) = &old_records[0];
    let started = Instant::now();
    let mut old_reads: BTreeSet<String> = BTreeSet::new();
    for line in &lines {
        // why: this is the loop that ran on every line of output before, copied as it was
        if !pre_paths.is_empty()
            && (line.contains("tool")
                || line.contains("file")
                || line.contains("path")
                || line.contains("command"))
        {
            for rel in pre_paths {
                if line.contains(rel.as_str()) {
                    old_reads.insert(rel.clone());
                }
            }
        }
    }
    let old_line_us = started.elapsed().as_secs_f64() * 1_000_000.0 / lines.len() as f64;

    let started = Instant::now();
    let mut observed = ObservedPaths::new(&root);
    for line in &lines {
        observed.observe_line(line);
    }
    let new_line_us = started.elapsed().as_secs_f64() * 1_000_000.0 / lines.len() as f64;
    let started = Instant::now();
    let new_reads = existing_run_files(&root, observed.candidates());
    let resolve_ms = started.elapsed().as_secs_f64() * 1000.0;

    println!("\n| path tracking | before | after |");
    println!("|---|---:|---:|");
    println!("| per line of output | {old_line_us:.0} µs | {new_line_us:.2} µs |");
    println!(
        "| CPU for {turns} runs at 20 lines a second each | {:.0} % of a core | {:.2} % of a core |",
        old_line_us * 20.0 * turns as f64 / 10_000.0,
        new_line_us * 20.0 * turns as f64 / 10_000.0
    );
    println!(
        "| files found read | {} | {} (checked once at the end of the run in {resolve_ms:.1} ms) |",
        old_reads.len(),
        new_reads.len()
    );
    assert_eq!(pre_files.len(), files);
    let new_set: BTreeSet<String> = new_reads.into_iter().collect();
    assert_eq!(new_set, old_reads, "both ways find the same files read");

    let started = Instant::now();
    let changes = snapshots[0].changes_since(&root);
    println!(
        "\nend of run: comparing the workspace with its record took {:.0} ms ({} changed, {} removed)",
        started.elapsed().as_secs_f64() * 1000.0,
        changes.changed.len(),
        changes.removed
    );
}
