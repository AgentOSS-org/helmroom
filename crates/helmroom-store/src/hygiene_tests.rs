use std::collections::BTreeSet;
use std::fs;
use std::sync::Mutex as StdMutex;

use helmroom_core::auth::Principal;
use helmroom_core::pins::PinFilter;
use helmroom_core::provider::ProviderPlan;
use helmroom_core::types::{ChatRelation, Mission, Worker};
use rusqlite::trace::{TraceEvent, TraceEventCodes};

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn operator() -> Principal {
    Principal::operator(WorkspaceId::default_workspace(), "operator")
}

fn add_mission(store: &CaptainStore, name: &str) -> Result<Mission, CaptainError> {
    store.create_mission_named(
        &operator(),
        Some(name),
        Some("nova"),
        name,
        "",
        "",
        "",
        ProviderPlan::Claude,
    )
}

fn add_worker(store: &CaptainStore, mission: &Mission, name: &str) -> Result<Worker, CaptainError> {
    store.spawn_worker_nested(
        &operator(),
        &mission.id,
        None,
        Some(name),
        Some("orb"),
        "Task",
        "Prompt",
        ProviderPlan::Claude,
    )
}

fn write_shared(store: &CaptainStore, mission: &Mission, rel: &str) -> std::io::Result<()> {
    let path = store.shared_workspace_dir(&mission.id).join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, "body")
}

fn changed(path: &str, mtime: i64) -> ChangedSharedFile<'_> {
    ChangedSharedFile {
        path,
        size_bytes: 4,
        mtime,
    }
}

fn authors(
    store: &CaptainStore,
    mission: &Mission,
) -> Result<Vec<(String, String)>, rusqlite::Error> {
    let conn = store.conn.lock();
    let mut stmt = conn
        .prepare("SELECT path, updated_by FROM shared_files WHERE mission_id = ?1 ORDER BY path")?;
    stmt.query_map(params![mission.id.as_str()], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect()
}

fn receipts(
    store: &CaptainStore,
    mission: &Mission,
) -> Result<Vec<(String, String)>, rusqlite::Error> {
    let conn = store.conn.lock();
    let mut stmt = conn.prepare(
        "SELECT path, reader_name FROM shared_file_reads WHERE mission_id = ?1 ORDER BY path, reader_name",
    )?;
    stmt.query_map(params![mission.id.as_str()], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect()
}

fn pair(path: &str, name: &str) -> (String, String) {
    (path.to_string(), name.to_string())
}

#[test]
fn a_run_records_authors_readers_and_deleted_files_together() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let store = CaptainStore::open(tmp.path().join("captain.db"))?;
    let mission = add_mission(&store, "Alpha")?;
    let ws = &mission.workspace_id;
    for rel in ["notes.md", "docs/plan.md", "docs/old.md"] {
        write_shared(&store, &mission, rel)?;
    }

    let first = store.record_run_disk_activity(
        ws,
        &mission.id,
        " Scout ",
        &[
            changed("notes.md", 100),
            changed("docs/plan.md", 100),
            changed("docs/old.md", 100),
            changed("../outside.md", 100),
        ],
        &[],
        &[],
    )?;
    assert_eq!(first.authored, 3);
    assert_eq!(
        authors(&store, &mission)?,
        vec![
            pair("docs/old.md", "Scout"),
            pair("docs/plan.md", "Scout"),
            pair("notes.md", "Scout"),
        ]
    );

    let second = store.record_run_disk_activity(
        ws,
        &mission.id,
        "Quill",
        &[],
        &[],
        &["notes.md", "/etc/passwd"],
    )?;
    assert_eq!(second.reads, 1);
    let (files, _) = store.list_shared_workspace(&operator(), &mission.id)?;
    let notes = files
        .iter()
        .find(|f| f.path == "notes.md")
        .ok_or("notes.md is listed")?;
    assert_eq!(notes.updated_by, "Scout");
    assert_eq!(notes.read_by, vec!["Quill".to_string()]);

    // why: docs/plan.md is still on disk, so a scan that wrongly reports it deleted must not cost it its author
    fs::remove_file(store.shared_workspace_dir(&mission.id).join("docs/old.md"))?;
    let third = store.record_run_disk_activity(
        ws,
        &mission.id,
        "Quill",
        &[],
        &["docs/old.md", "docs/plan.md", "/etc/passwd"],
        &[],
    )?;
    assert_eq!(third.forgotten, 1);
    assert_eq!(
        authors(&store, &mission)?,
        vec![pair("docs/plan.md", "Scout"), pair("notes.md", "Scout")]
    );

    let nobody =
        store.record_run_disk_activity(ws, &mission.id, "  ", &[changed("x.md", 1)], &[], &[])?;
    assert_eq!(nobody, RunDiskActivitySummary::default());
    assert_eq!(authors(&store, &mission)?.len(), 2);
    Ok(())
}

#[test]
fn a_run_that_floods_the_workspace_adds_a_bounded_number_of_rows() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let store = CaptainStore::open(tmp.path().join("captain.db"))?;
    let mission = add_mission(&store, "Alpha")?;
    let ws = &mission.workspace_id;
    let earlier = "vendor/a/b/c/earlier.md";
    store.record_run_disk_activity(ws, &mission.id, "Alice", &[changed(earlier, 50)], &[], &[])?;

    let extra = 300;
    let flood: Vec<String> = (0..MAX_NEW_AUTHOR_ROWS_PER_RUN + extra)
        .map(|i| format!("vendor/a/b/c/file-{i:05}.md"))
        .collect();
    let mut files: Vec<ChangedSharedFile<'_>> = flood.iter().map(|p| changed(p, 1_000)).collect();
    // why: the oldest deep file sorts last, far past the cap, and a top-level file must still make it in
    files.push(changed(earlier, 60));
    files.push(changed("README.md", 10));
    let summary = store.record_run_disk_activity(ws, &mission.id, "Bob", &files, &[], &[])?;

    assert_eq!(summary.authored, MAX_NEW_AUTHOR_ROWS_PER_RUN + 1);
    assert_eq!(summary.not_authored, extra + 1);
    let rows = authors(&store, &mission)?;
    assert_eq!(rows.len(), MAX_NEW_AUTHOR_ROWS_PER_RUN + 1);
    assert!(rows.contains(&pair("README.md", "Bob")));
    assert!(rows.contains(&pair(earlier, "Bob")));
    Ok(())
}

#[test]
fn pruning_forgets_missing_files_and_nothing_else() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let store = CaptainStore::open(tmp.path().join("captain.db"))?;
    let alpha = add_mission(&store, "Alpha")?;
    let beta = add_mission(&store, "Beta")?;
    let ws = &alpha.workspace_id;
    write_shared(&store, &alpha, "kept.md")?;
    write_shared(&store, &alpha, "docs/kept.md")?;
    let gamma = add_mission(&store, "Gamma")?;
    let beta_dir = store.shared_workspace_dir(&beta.id);
    if beta_dir.exists() {
        fs::remove_dir_all(&beta_dir)?;
    }
    // why: an empty folder is what a disk that did not mount looks like, so its rows must survive too
    fs::create_dir_all(store.shared_workspace_dir(&gamma.id))?;

    store.record_run_disk_activity(
        ws,
        &alpha.id,
        "Scout",
        &[
            changed("kept.md", 100),
            changed("docs/kept.md", 100),
            changed("gone.md", 100),
            changed("docs/gone/deep.md", 100),
        ],
        &[],
        &[],
    )?;
    store.record_run_disk_activity(
        ws,
        &alpha.id,
        "Quill",
        &[],
        &[],
        &["kept.md", "gone.md", "stored.md", "never-recorded.md"],
    )?;
    store.conn.lock().execute(
        "INSERT INTO shared_files (workspace_id, mission_id, path, content, size_bytes, updated_by, updated_at) VALUES (?1, ?2, 'stored.md', 'kept in the database', 20, 'Scout', 100)",
        params![ws.as_str(), alpha.id.as_str()],
    )?;
    store.record_run_disk_activity(ws, &beta.id, "Scout", &[changed("beta.md", 100)], &[], &[])?;
    store.record_run_disk_activity(
        ws,
        &gamma.id,
        "Scout",
        &[changed("gamma.md", 100)],
        &[],
        &[],
    )?;

    let summary = store.prune_missing_shared_file_rows()?;
    assert_eq!(summary.missions_skipped, 2);
    assert_eq!(summary.removed, 3);
    assert_eq!(
        authors(&store, &alpha)?,
        vec![
            pair("docs/kept.md", "Scout"),
            pair("kept.md", "Scout"),
            pair("stored.md", "Scout"),
        ]
    );
    assert_eq!(
        receipts(&store, &alpha)?,
        vec![pair("kept.md", "Quill"), pair("stored.md", "Quill")]
    );
    assert_eq!(authors(&store, &beta)?, vec![pair("beta.md", "Scout")]);
    assert_eq!(authors(&store, &gamma)?, vec![pair("gamma.md", "Scout")]);

    let again = store.prune_missing_shared_file_rows()?;
    assert_eq!(again.removed, 0);
    Ok(())
}

#[test]
fn pruning_walks_every_page_of_a_large_mission() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let store = CaptainStore::open(tmp.path().join("captain.db"))?;
    let mission = add_mission(&store, "Alpha")?;
    let total = usize::from(PRUNE_PAGE_ROWS) * 2 + 7;
    let paths: Vec<String> = (0..total)
        .map(|i| format!("batch/file-{i:05}.md"))
        .collect();
    // why: every third file exists, so each page holds both rows to keep and rows to remove
    for path in paths.iter().step_by(3) {
        write_shared(&store, &mission, path)?;
    }
    let files: Vec<ChangedSharedFile<'_>> = paths.iter().map(|p| changed(p, 100)).collect();
    let recorded = store.record_run_disk_activity(
        &mission.workspace_id,
        &mission.id,
        "Scout",
        &files[..MAX_NEW_AUTHOR_ROWS_PER_RUN],
        &[],
        &[],
    )?;
    assert_eq!(recorded.authored, MAX_NEW_AUTHOR_ROWS_PER_RUN);
    store.record_run_disk_activity(
        &mission.workspace_id,
        &mission.id,
        "Scout",
        &files[MAX_NEW_AUTHOR_ROWS_PER_RUN..],
        &[],
        &[],
    )?;

    let summary = store.prune_missing_shared_file_rows()?;
    let on_disk = paths.iter().step_by(3).count();
    assert_eq!(summary.checked, total);
    assert_eq!(summary.removed, total - on_disk);
    let left: Vec<String> = authors(&store, &mission)?
        .into_iter()
        .map(|(path, _)| path)
        .collect();
    let expected: Vec<String> = paths.iter().step_by(3).cloned().collect();
    assert_eq!(left, expected);
    Ok(())
}

/// Adds author rows straight into the table, the way a database from before the per-run limit holds them.
fn seed_author_rows(
    store: &CaptainStore,
    mission: &Mission,
    prefix: &str,
    count: usize,
    first_updated_at: i64,
) -> Result<(), rusqlite::Error> {
    let mut conn = store.conn.lock();
    let tx = conn.transaction()?;
    {
        let mut insert = tx.prepare(
            "INSERT INTO shared_files (workspace_id, mission_id, path, content, size_bytes, updated_by, updated_at) VALUES (?1, ?2, ?3, '', 7, 'Scout', ?4)",
        )?;
        for i in 0..count {
            insert.execute(params![
                mission.workspace_id.as_str(),
                mission.id.as_str(),
                format!("{prefix}/file-{i:06}.md"),
                first_updated_at + i64::try_from(i).unwrap_or(0),
            ])?;
        }
    }
    tx.commit()
}

static WRITE_TRANSACTIONS: StdMutex<Vec<usize>> = StdMutex::new(Vec::new());

fn count_rows_per_transaction(event: TraceEvent<'_>) {
    if let TraceEvent::Stmt(stmt, _) = event
        && let Ok(mut sizes) = WRITE_TRANSACTIONS.lock()
    {
        let sql = stmt.sql();
        if sql.starts_with("BEGIN") {
            sizes.push(0);
        } else if (sql.starts_with("INSERT")
            || sql.starts_with("UPDATE")
            || sql.starts_with("DELETE"))
            && let Some(rows) = sizes.last_mut()
        {
            *rows += 1;
        }
    }
}

#[test]
fn run_bookkeeping_and_upkeep_write_in_small_transactions() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let store = CaptainStore::open(tmp.path().join("captain.db"))?;
    let mission = add_mission(&store, "Alpha")?;
    let ws = &mission.workspace_id;
    write_shared(&store, &mission, "kept.md")?;
    let paths: Vec<String> = (0..1_150)
        .map(|i| format!("batch/file-{i:05}.md"))
        .collect();
    let files: Vec<ChangedSharedFile<'_>> = paths.iter().map(|p| changed(p, 100)).collect();
    let reads: Vec<&str> = paths.iter().take(450).map(String::as_str).collect();

    store.conn.lock().trace_v2(
        TraceEventCodes::SQLITE_TRACE_STMT,
        Some(count_rows_per_transaction),
    )?;
    let recorded = store.record_run_disk_activity(ws, &mission.id, "Scout", &files, &[], &reads)?;
    let pruned = store.prune_missing_shared_file_rows()?;
    seed_author_rows(&store, &mission, "legacy", 900, 1_000)?;
    WRITE_TRANSACTIONS.lock().map_err(|_| "trace lock")?.pop();
    let trimmed = store.trim_shared_file_rows(300)?;
    store
        .conn
        .lock()
        .trace_v2(TraceEventCodes::empty(), None::<fn(TraceEvent<'_>)>)?;

    assert_eq!(recorded.authored, 1_150);
    assert_eq!(recorded.reads, 450);
    assert_eq!(pruned.removed, 1_150);
    assert_eq!(trimmed.removed, 600);
    let sizes = WRITE_TRANSACTIONS.lock().map_err(|_| "trace lock")?.clone();
    let largest = sizes.iter().copied().max().unwrap_or(0);
    // why: a pruned author row also removes its receipts, so one row is at most two statements
    assert!(
        largest <= WRITE_CHUNK_ROWS * 2,
        "largest transaction wrote {largest} rows: {sizes:?}"
    );
    // why: 1,150 author rows and 450 receipts are 6 + 3 transactions, and removing them again is at least as many
    assert!(sizes.len() >= 9 + 6 + 3, "{} transactions", sizes.len());
    Ok(())
}

#[test]
fn trimming_keeps_the_newest_rows_and_everything_with_content() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let store = CaptainStore::open(tmp.path().join("captain.db"))?;
    let legacy = add_mission(&store, "Legacy")?;
    let small = add_mission(&store, "Small")?;
    let ws = &legacy.workspace_id;
    let extra = 650;
    seed_author_rows(
        &store,
        &legacy,
        "old",
        MAX_AUTHOR_ROWS_PER_MISSION + extra,
        1_000,
    )?;
    seed_author_rows(&store, &small, "docs", 40, 1_000)?;
    // why: a file kept in the database is the oldest row here, and it is the only copy of its content
    store.conn.lock().execute(
        "INSERT INTO shared_files (workspace_id, mission_id, path, content, size_bytes, updated_by, updated_at) VALUES (?1, ?2, 'stored.md', 'kept in the database', 20, 'Scout', 1)",
        params![ws.as_str(), legacy.id.as_str()],
    )?;
    store.record_run_disk_activity(ws, &legacy.id, "Quill", &[], &[], &["old/file-000000.md"])?;

    let summary = store.trim_shared_file_rows_to_cap()?;
    assert_eq!(summary.missions_trimmed, 1);
    assert_eq!(summary.removed, extra);

    let rows = authors(&store, &legacy)?;
    assert_eq!(rows.len(), MAX_AUTHOR_ROWS_PER_MISSION + 1);
    assert!(rows.contains(&pair("stored.md", "Scout")));
    let kept: Vec<&str> = rows.iter().map(|(path, _)| path.as_str()).collect();
    // why: rows were written in path order, so the oldest `extra` are exactly the first ones
    assert!(!kept.contains(&"old/file-000000.md"));
    assert!(!kept.contains(&format!("old/file-{:06}.md", extra - 1).as_str()));
    assert!(kept.contains(&format!("old/file-{extra:06}.md").as_str()));
    assert!(
        kept.contains(
            &format!("old/file-{:06}.md", MAX_AUTHOR_ROWS_PER_MISSION + extra - 1).as_str()
        )
    );
    assert_eq!(authors(&store, &small)?.len(), 40);
    // why: a receipt says who read a file, and the file is still on disk for all this pass knows
    assert_eq!(
        receipts(&store, &legacy)?,
        vec![pair("old/file-000000.md", "Quill")]
    );

    assert_eq!(
        store.trim_shared_file_rows_to_cap()?,
        SharedFileTrimSummary::default()
    );
    Ok(())
}

#[test]
fn a_run_forgets_recorded_files_that_are_gone() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let store = CaptainStore::open(tmp.path().join("captain.db"))?;
    let alpha = add_mission(&store, "Alpha")?;
    let empty = add_mission(&store, "Empty")?;
    let crowded = add_mission(&store, "Crowded")?;
    let ws = &alpha.workspace_id;
    for rel in ["kept.md", "docs/gone.md"] {
        write_shared(&store, &alpha, rel)?;
    }
    store.record_run_disk_activity(
        ws,
        &alpha.id,
        "Scout",
        &[changed("kept.md", 100), changed("docs/gone.md", 100)],
        &[],
        &[],
    )?;
    store.record_run_disk_activity(
        ws,
        &alpha.id,
        "Quill",
        &[],
        &[],
        &["kept.md", "docs/gone.md"],
    )?;
    assert_eq!(store.forget_missing_shared_files(ws, &alpha.id)?, 0);

    fs::remove_file(store.shared_workspace_dir(&alpha.id).join("docs/gone.md"))?;
    assert_eq!(store.forget_missing_shared_files(ws, &alpha.id)?, 1);
    assert_eq!(authors(&store, &alpha)?, vec![pair("kept.md", "Scout")]);
    assert_eq!(receipts(&store, &alpha)?, vec![pair("kept.md", "Quill")]);

    // why: an empty folder is what a disk that did not mount looks like, so nothing in it counts as gone
    fs::create_dir_all(store.shared_workspace_dir(&empty.id))?;
    store.record_run_disk_activity(ws, &empty.id, "Scout", &[changed("a.md", 100)], &[], &[])?;
    assert_eq!(store.forget_missing_shared_files(ws, &empty.id)?, 0);
    assert_eq!(authors(&store, &empty)?.len(), 1);

    // why: checking every row of a mission that still carries a huge table belongs to the upkeep pass, not to the end of each run
    write_shared(&store, &crowded, "kept.md")?;
    seed_author_rows(
        &store,
        &crowded,
        "old",
        MAX_FORGOTTEN_FILES_PER_RUN + 1,
        1_000,
    )?;
    assert_eq!(store.forget_missing_shared_files(ws, &crowded.id)?, 0);
    assert_eq!(
        authors(&store, &crowded)?.len(),
        MAX_FORGOTTEN_FILES_PER_RUN + 1
    );
    Ok(())
}

#[test]
fn a_full_listing_of_a_huge_workspace_stops_at_its_limit_and_says_so() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let store = CaptainStore::open(tmp.path().join("captain.db"))?;
    let mission = add_mission(&store, "Alpha")?;
    write_shared(&store, &mission, "README.md")?;
    for i in 0..40 {
        write_shared(
            &store,
            &mission,
            &format!("src/dir-{}/file-{i:03}.md", i % 4),
        )?;
    }

    let (files, _, total, truncated) =
        store.list_shared_workspace_capped(&operator(), &mission.id, 25, 100)?;
    assert_eq!((files.len(), total, truncated), (25, 25, true));
    assert!(
        files.iter().any(|file| file.path == "README.md"),
        "the files nearest the top are the ones kept"
    );
    let (_, folders, _, truncated) =
        store.list_shared_workspace_capped(&operator(), &mission.id, 100, 3)?;
    assert_eq!((folders.len(), truncated), (3, true));

    let (files, folders, total, truncated) =
        store.list_shared_workspace_with_stats(&operator(), &mission.id)?;
    assert_eq!((files.len(), total, truncated), (41, 41, false));
    assert_eq!(folders.len(), 5);
    Ok(())
}

#[test]
fn a_passive_checkpoint_empties_the_log_beside_the_writer() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let db_path = tmp.path().join("captain.db");
    let store = CaptainStore::open(&db_path)?;
    let mission = add_mission(&store, "Alpha")?;
    seed_author_rows(&store, &mission, "old", 3_000, 1_000)?;

    // why: holding the writer shows the checkpoint runs on its own connection and never waits for it
    let writer = store.conn.lock();
    let done = store.checkpoint_wal_passive()?;
    drop(writer);
    assert!(done.log_pages > 0);
    assert_eq!(done.checkpointed_pages, done.log_pages);

    seed_author_rows(&store, &mission, "new", 10, 9_000)?;
    assert_eq!(authors(&store, &mission)?.len(), 3_010);
    let again = store.checkpoint_wal_passive()?;
    assert_eq!(again.checkpointed_pages, again.log_pages);

    let in_memory = CaptainStore::open(":memory:")?;
    assert_eq!(
        in_memory.checkpoint_wal_passive()?,
        WalCheckpointSummary::default()
    );
    Ok(())
}

static TRACED_SQL: StdMutex<BTreeSet<String>> = StdMutex::new(BTreeSet::new());

fn remember_statement(event: TraceEvent<'_>) {
    if let TraceEvent::Stmt(stmt, _) = event
        && let Ok(mut seen) = TRACED_SQL.lock()
    {
        seen.insert(stmt.sql().split_whitespace().collect::<Vec<_>>().join(" "));
    }
}

/// The tables that grow without bound on a busy install.
const LARGE_TABLES: [&str; 7] = [
    "shared_files",
    "shared_file_reads",
    "chat_messages",
    "events",
    "audit_log",
    "agent_runs",
    "auth_tokens",
];
/// The tables read newest-first or oldest-first, where sorting means reading every row.
const FEED_TABLES: [&str; 3] = ["chat_messages", "events", "audit_log"];

fn query_plan(conn: &Connection, sql: &str) -> Result<Vec<String>, rusqlite::Error> {
    let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
    let mut rows = stmt.raw_query();
    let mut plan = Vec::new();
    while let Some(row) = rows.next()? {
        plan.push(row.get::<_, String>(3)?);
    }
    Ok(plan)
}

fn plan_problems(sql: &str, plan: &[String]) -> Vec<String> {
    let mut problems = Vec::new();
    for step in plan {
        if LARGE_TABLES
            .iter()
            .any(|table| step.starts_with(&format!("SCAN {table}")))
        {
            problems.push(format!("reads a whole large table: {step}"));
        }
    }
    let reads_a_feed = FEED_TABLES
        .iter()
        .any(|table| sql.contains(&format!("FROM {table} ")));
    if reads_a_feed
        && plan
            .iter()
            .any(|step| step.contains("TEMP B-TREE FOR ORDER BY"))
    {
        problems.push("sorts a feed table instead of reading it in index order".to_string());
    }
    problems
}

fn run_the_hot_reads(store: &CaptainStore, crews: &[(Mission, Vec<Worker>)]) -> TestResult {
    let op = operator();
    let (mission, workers) = crews.first().ok_or("a seeded mission")?;
    let worker = workers.first().ok_or("a seeded worker")?;
    store.list_projects(&op)?;
    store.list_missions(&op)?;
    store.get_mission(&op, &mission.id)?;
    store.list_workers_lite(&op, None)?;
    store.list_workers_lite(&op, Some(&mission.id))?;
    store.list_workers(&op, Some(&mission.id))?;
    store.list_recent_workspace_signals(&op, 48)?;
    for room in [None, Some(&worker.id)] {
        let (page, _) = store.list_chat_messages_page(&op, &mission.id, room, Some(20), None)?;
        let oldest = page.first().ok_or("a seeded chat page")?;
        store.list_chat_messages_page(&op, &mission.id, room, Some(20), Some(&oldest.id))?;
        store.list_chat_messages_after(&op, &mission.id, room, Some(5), &oldest.id)?;
    }
    store.list_mission_messages(&op, &mission.id)?;
    store.list_pins(&op, &PinFilter::default())?;
    store.list_skills(&op, None, None, None, None)?;
    store.list_schedules(&op, None, None)?;
    store.list_inbox(&op, None, true)?;
    store.list_inbox(&op, Some(&mission.id), false)?;
    store.list_events_since(&op, 0, 200)?;
    store.list_audit(&op, 50)?;
    store.list_unfinished_agent_runs()?;
    store.list_shared_workspace_preview(&op, &mission.id, 24)?;
    store.list_shared_dir_entries(&op, &mission.id, "")?;
    store.list_shared_dir_entries(&op, &mission.id, "docs")?;
    store.list_shared_workspace_adaptive(&op, &mission.id, 600)?;
    store.list_shared_workspace_with_stats(&op, &mission.id)?;
    store.read_shared_file(&op, &mission.id, "docs/file-000.md")?;
    store.prune_missing_shared_file_rows()?;
    Ok(())
}

#[test]
fn hot_reads_use_an_index_and_never_sort_a_feed() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let store = CaptainStore::open(tmp.path().join("captain.db"))?;
    let ws = WorkspaceId::default_workspace();
    let mut crews = Vec::new();
    for c in 0..3 {
        let mission = add_mission(&store, &format!("Captain {c}"))?;
        let mut workers = Vec::new();
        for w in 0..4 {
            workers.push(add_worker(&store, &mission, &format!("Crew {c}-{w}"))?);
        }
        let paths: Vec<String> = (0..120).map(|i| format!("docs/file-{i:03}.md")).collect();
        for path in paths.iter().take(40) {
            write_shared(&store, &mission, path)?;
        }
        let files: Vec<ChangedSharedFile<'_>> = paths.iter().map(|p| changed(p, 100)).collect();
        store.record_run_disk_activity(
            &ws,
            &mission.id,
            "Scout",
            &files,
            &[],
            &["docs/file-000.md"],
        )?;
        for i in 0..60 {
            let worker = &workers[i % workers.len()];
            store.send_chat_message(&operator(), &mission.id, None, None, None, "hello")?;
            store.append_chat_reply(
                &ws,
                &mission.id,
                Some(&worker.id),
                &worker.name,
                "worker",
                "done",
            )?;
            store.append_captain_routed_reply(
                &ws,
                &mission.id,
                &mission.captain_name,
                &mission.id,
                Some(&worker.id),
                &worker.name,
                ChatRelation::ParentChild,
                "please look",
            )?;
        }
        crews.push((mission, workers));
    }

    // why: the planner chooses differently once it has statistics, so both states are checked
    for with_statistics in [false, true] {
        if with_statistics {
            store.refresh_planner_statistics()?;
            let analyzed: i64 =
                store
                    .read_conn()
                    .query_row("SELECT COUNT(*) FROM sqlite_stat1", [], |r| r.get(0))?;
            assert!(analyzed > 0, "statistics were gathered");
        }
        // why: refreshing the statistics reopens the readers, so the hooks are set again on every round
        store
            .conn
            .lock()
            .trace_v2(TraceEventCodes::SQLITE_TRACE_STMT, Some(remember_statement))?;
        for reader in &store.read_pool {
            reader
                .lock()
                .trace_v2(TraceEventCodes::SQLITE_TRACE_STMT, Some(remember_statement))?;
        }
        run_the_hot_reads(&store, &crews)?;
        let statements: Vec<String> = TRACED_SQL
            .lock()
            .map_err(|_| "trace lock")?
            .iter()
            .filter(|sql| sql.starts_with("SELECT") || sql.starts_with("DELETE"))
            .cloned()
            .collect();
        assert!(
            statements.len() > 20,
            "the reads were traced: {}",
            statements.len()
        );

        let conn = store.read_conn();
        let mut problems = Vec::new();
        for sql in &statements {
            let plan = query_plan(&conn, sql)?;
            for problem in plan_problems(sql, &plan) {
                problems.push(format!(
                    "{problem}\n  statistics: {with_statistics}\n  {sql}\n  {plan:?}"
                ));
            }
        }
        assert!(problems.is_empty(), "{}", problems.join("\n\n"));

        // why: with statistics the planner could prefer the workspace-wide index for one room and read every message
        // Captain and worker rooms now share the same nullable parameter.
        // Check both directions, including their body-free lookahead probes.
        for (comparison, order) in [("<", "DESC"), (">", "ASC")] {
            let range = format!("(created_at,rowid) {comparison} ");
            let pages: Vec<_> = statements
                .iter()
                .filter(|sql| {
                    sql.contains("FROM chat_messages ")
                        && sql.contains("room_worker_id IS ?3")
                        && sql.contains(&range)
                })
                .collect();
            assert!(
                pages
                    .iter()
                    .any(|sql| sql.contains(&format!("ORDER BY created_at {order}"))),
                "missing {order} room page"
            );
            assert!(
                pages.iter().any(|sql| sql.starts_with("SELECT EXISTS(")),
                "missing {order} lookahead"
            );
            for sql in pages {
                let plan = query_plan(&conn, sql)?;
                let index = if sql.starts_with("SELECT EXISTS(") {
                    "COVERING INDEX idx_chat_room"
                } else {
                    "idx_chat_room"
                };
                assert!(
                    plan.iter().any(|step| step.contains(index)),
                    "statistics: {with_statistics}\n  {sql}\n  {plan:?}"
                );
            }
        }

        let signals = statements
            .iter()
            .find(|sql| sql.contains("relation IN ('parent_child'"))
            .ok_or("the fleet map signal query was traced")?;
        let plan = query_plan(&conn, signals)?;
        assert!(
            plan.iter()
                .any(|step| step.contains("idx_chat_workspace_recent")),
            "statistics: {with_statistics}, plan: {plan:?}"
        );
    }
    Ok(())
}

#[test]
fn the_plan_check_catches_a_scan_and_a_sort() {
    let scan = plan_problems(
        "SELECT path FROM shared_files WHERE updated_by = ?1",
        &["SCAN shared_files".to_string()],
    );
    assert_eq!(scan.len(), 1);
    let sort = plan_problems(
        "SELECT id FROM chat_messages WHERE workspace_id = ?1 ORDER BY created_at DESC",
        &[
            "SEARCH chat_messages USING INDEX idx_chat_room (workspace_id=?)".to_string(),
            "USE TEMP B-TREE FOR ORDER BY".to_string(),
        ],
    );
    assert_eq!(sort.len(), 1);
    let fine = plan_problems(
        "SELECT reader_name FROM shared_file_reads WHERE workspace_id = ?1 AND mission_id = ?2 AND path = ?3 ORDER BY read_at ASC",
        &[
            "SEARCH shared_file_reads USING INDEX sqlite_autoindex_shared_file_reads_1 (workspace_id=? AND mission_id=? AND path=?)".to_string(),
            "USE TEMP B-TREE FOR ORDER BY".to_string(),
        ],
    );
    assert!(fine.is_empty());
}
