//! Keeps a long-lived database small and its query plans current.

use helmroom_core::error::CaptainError;
use helmroom_core::security::validate_shared_rel_path;
use helmroom_core::types::{MissionId, WorkspaceId};
use rusqlite::{Connection, TransactionBehavior, params};

use crate::db::{CaptainStore, map_sql_err};
use crate::scoped_fs::ScopedDir;

/// Most author rows one agent run may add. A run that checks out a repository creates tens of thousands
/// of files, and those are listed with the default author instead of each getting a row.
pub const MAX_NEW_AUTHOR_ROWS_PER_RUN: usize = 2_000;
const MAX_FORGOTTEN_FILES_PER_RUN: usize = 5_000;
const PRUNE_PAGE_ROWS: u16 = 1_000;
const PLANNER_SAMPLE_ROWS: u32 = 1_000;

/// A shared file an agent run created or changed.
#[derive(Debug, Clone, Copy)]
pub struct ChangedSharedFile<'a> {
    pub path: &'a str,
    pub size_bytes: u64,
    pub mtime: i64,
}

/// What recording one agent run's file activity wrote.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RunDiskActivitySummary {
    /// Changed files whose author row was added or refreshed.
    pub authored: usize,
    /// Changed files left without a row because the run was over `MAX_NEW_AUTHOR_ROWS_PER_RUN`.
    pub not_authored: usize,
    /// Deleted files whose rows were removed.
    pub forgotten: usize,
    /// Read receipts added or refreshed.
    pub reads: usize,
}

/// What one pass over the recorded shared files removed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SharedFilePruneSummary {
    pub checked: usize,
    pub removed: usize,
    /// Missions left alone because their shared folder is empty or could not be opened.
    pub missions_skipped: usize,
}

struct RecordedFile {
    path: String,
    updated_by: String,
    updated_at: i64,
}

impl CaptainStore {
    /// Records who changed and read which shared files during one agent run, and forgets the files it deleted,
    /// all in one transaction.
    ///
    /// A file is forgotten only when it is missing from the mission's shared folder right now, so a scan that
    /// could not read a folder never costs a file its author.
    pub fn record_run_disk_activity(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
        actor_name: &str,
        changed: &[ChangedSharedFile<'_>],
        removed: &[&str],
        read: &[&str],
    ) -> Result<RunDiskActivitySummary, CaptainError> {
        let actor = actor_name.trim();
        if actor.is_empty() {
            return Ok(RunDiskActivitySummary::default());
        }
        let now = self.clock_now().unix_secs();
        let mut files: Vec<(String, i64, i64)> = changed
            .iter()
            .filter_map(|file| {
                let rel = validate_shared_rel_path(file.path).ok()?;
                let size = i64::try_from(file.size_bytes).unwrap_or(i64::MAX);
                let ts = if file.mtime > 0 { file.mtime } else { now };
                Some((rel, size, ts))
            })
            .collect();
        if files.len() > MAX_NEW_AUTHOR_ROWS_PER_RUN {
            // why: when a run floods the workspace, the files near the top and the newest ones are the ones people open
            files.sort_by(|a, b| {
                path_depth(&a.0)
                    .cmp(&path_depth(&b.0))
                    .then(b.2.cmp(&a.2))
                    .then_with(|| a.0.cmp(&b.0))
            });
        }
        let gone = self.verified_missing(mission_id, removed);
        let reads: Vec<String> = read
            .iter()
            .filter_map(|path| validate_shared_rel_path(path).ok())
            .collect();
        if files.is_empty() && gone.is_empty() && reads.is_empty() {
            return Ok(RunDiskActivitySummary::default());
        }

        let (ws, mid) = (workspace_id.as_str(), mission_id.as_str());
        let mut summary = RunDiskActivitySummary::default();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        {
            let mut upsert = tx
                .prepare_cached(
                    "INSERT INTO shared_files (workspace_id, mission_id, path, content, size_bytes, updated_by, updated_at) VALUES (?1, ?2, ?3, '', ?4, ?5, ?6) ON CONFLICT(workspace_id, mission_id, path) DO UPDATE SET size_bytes = excluded.size_bytes, updated_by = excluded.updated_by, updated_at = excluded.updated_at",
                )
                .map_err(map_sql_err)?;
            // why: past the cap a file keeps an author row it already has, so an old row never claims a newer change
            let mut refresh = tx
                .prepare_cached(
                    "UPDATE shared_files SET size_bytes = ?4, updated_by = ?5, updated_at = ?6 WHERE workspace_id = ?1 AND mission_id = ?2 AND path = ?3",
                )
                .map_err(map_sql_err)?;
            for (index, (rel, size, ts)) in files.iter().enumerate() {
                let stmt = if index < MAX_NEW_AUTHOR_ROWS_PER_RUN {
                    &mut upsert
                } else {
                    &mut refresh
                };
                let rows = stmt
                    .execute(params![ws, mid, rel, size, actor, ts])
                    .map_err(map_sql_err)?;
                if rows > 0 {
                    summary.authored += 1;
                } else {
                    summary.not_authored += 1;
                }
            }
            summary.forgotten = forget_files(&tx, ws, mid, &gone)?;
            let mut receipt = tx
                .prepare_cached(
                    "INSERT INTO shared_file_reads (workspace_id, mission_id, path, reader_name, read_at) VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT(workspace_id, mission_id, path, reader_name) DO UPDATE SET read_at = excluded.read_at",
                )
                .map_err(map_sql_err)?;
            for rel in &reads {
                summary.reads += receipt
                    .execute(params![ws, mid, rel, actor, now])
                    .map_err(map_sql_err)?;
            }
        }
        tx.commit().map_err(map_sql_err)?;
        Ok(summary)
    }

    /// Removes author rows and read receipts of files that no longer exist in their mission's shared folder.
    ///
    /// Only rows that hold no file content are removed, and a mission whose shared folder is empty or cannot be
    /// opened is left alone, because then the recorded rows are the only listing it has. Files are checked
    /// outside any database lock, a page at a time, so agents keep writing while a large table is swept.
    pub fn prune_missing_shared_file_rows(&self) -> Result<SharedFilePruneSummary, CaptainError> {
        let missions: Vec<(String, String)> = {
            let conn = self.read_conn();
            let mut stmt = conn
                .prepare("SELECT workspace_id, id FROM missions ORDER BY workspace_id, id")
                .map_err(map_sql_err)?;
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(map_sql_err)?
                .collect::<Result<_, _>>()
                .map_err(map_sql_err)?
        };
        let mut summary = SharedFilePruneSummary::default();
        for (ws, mid) in &missions {
            let Ok(mission_id) = MissionId::parse(mid) else {
                continue;
            };
            let Ok(dir) = ScopedDir::open(&self.shared_workspace_dir(&mission_id)) else {
                summary.missions_skipped += 1;
                continue;
            };
            // why: an empty folder is also what a disk that failed to mount looks like, and then nothing on it is really gone
            if dir.list("").map_or(true, |entries| entries.is_empty()) {
                summary.missions_skipped += 1;
                continue;
            }
            self.prune_author_rows(ws, mid, &dir, &mut summary)?;
            self.prune_read_receipts(ws, mid, &dir, &mut summary)?;
        }
        Ok(summary)
    }

    fn prune_author_rows(
        &self,
        ws: &str,
        mid: &str,
        dir: &ScopedDir,
        summary: &mut SharedFilePruneSummary,
    ) -> Result<(), CaptainError> {
        let mut after = String::new();
        loop {
            let page: Vec<RecordedFile> = {
                let conn = self.read_conn();
                let mut stmt = conn
                    .prepare_cached(
                        "SELECT path, updated_by, updated_at FROM shared_files WHERE workspace_id = ?1 AND mission_id = ?2 AND path > ?3 AND content = '' ORDER BY path ASC LIMIT ?4",
                    )
                    .map_err(map_sql_err)?;
                stmt.query_map(params![ws, mid, after, PRUNE_PAGE_ROWS], |r| {
                    Ok(RecordedFile {
                        path: r.get(0)?,
                        updated_by: r.get(1)?,
                        updated_at: r.get(2)?,
                    })
                })
                .map_err(map_sql_err)?
                .collect::<Result<_, _>>()
                .map_err(map_sql_err)?
            };
            let Some(last) = page.last() else {
                return Ok(());
            };
            after.clone_from(&last.path);
            summary.checked += page.len();
            let gone: Vec<&RecordedFile> = page
                .iter()
                .filter(|file| matches!(dir.is_missing(&file.path), Ok(true)))
                .collect();
            if !gone.is_empty() {
                let mut conn = self.conn.lock();
                let tx = conn
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(map_sql_err)?;
                {
                    // why: a run may have recorded the file again since the page was read, and that newer row must stay
                    let mut delete = tx
                        .prepare_cached(
                            "DELETE FROM shared_files WHERE workspace_id = ?1 AND mission_id = ?2 AND path = ?3 AND content = '' AND updated_by = ?4 AND updated_at = ?5",
                        )
                        .map_err(map_sql_err)?;
                    let mut receipts = tx
                        .prepare_cached(
                            "DELETE FROM shared_file_reads WHERE workspace_id = ?1 AND mission_id = ?2 AND path = ?3",
                        )
                        .map_err(map_sql_err)?;
                    for file in gone {
                        let rows = delete
                            .execute(params![
                                ws,
                                mid,
                                file.path,
                                file.updated_by,
                                file.updated_at
                            ])
                            .map_err(map_sql_err)?;
                        if rows > 0 {
                            receipts
                                .execute(params![ws, mid, file.path])
                                .map_err(map_sql_err)?;
                            summary.removed += rows;
                        }
                    }
                }
                tx.commit().map_err(map_sql_err)?;
            }
            if page.len() < usize::from(PRUNE_PAGE_ROWS) {
                return Ok(());
            }
        }
    }

    fn prune_read_receipts(
        &self,
        ws: &str,
        mid: &str,
        dir: &ScopedDir,
        summary: &mut SharedFilePruneSummary,
    ) -> Result<(), CaptainError> {
        let mut after = String::new();
        loop {
            let page: Vec<String> = {
                let conn = self.read_conn();
                let mut stmt = conn
                    .prepare_cached(
                        "SELECT DISTINCT path FROM shared_file_reads WHERE workspace_id = ?1 AND mission_id = ?2 AND path > ?3 ORDER BY path ASC LIMIT ?4",
                    )
                    .map_err(map_sql_err)?;
                stmt.query_map(params![ws, mid, after, PRUNE_PAGE_ROWS], |r| r.get(0))
                    .map_err(map_sql_err)?
                    .collect::<Result<_, _>>()
                    .map_err(map_sql_err)?
            };
            let Some(last) = page.last() else {
                return Ok(());
            };
            after.clone_from(last);
            summary.checked += page.len();
            let gone: Vec<&String> = page
                .iter()
                .filter(|path| matches!(dir.is_missing(path), Ok(true)))
                .collect();
            if !gone.is_empty() {
                let mut conn = self.conn.lock();
                let tx = conn
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(map_sql_err)?;
                {
                    // why: a file stored only in the database has no file on disk, and its receipts belong to it
                    let mut delete = tx
                        .prepare_cached(
                            "DELETE FROM shared_file_reads WHERE workspace_id = ?1 AND mission_id = ?2 AND path = ?3 AND NOT EXISTS (SELECT 1 FROM shared_files WHERE workspace_id = ?1 AND mission_id = ?2 AND path = ?3)",
                        )
                        .map_err(map_sql_err)?;
                    for path in gone {
                        summary.removed += delete
                            .execute(params![ws, mid, path])
                            .map_err(map_sql_err)?;
                    }
                }
                tx.commit().map_err(map_sql_err)?;
            }
            if page.len() < usize::from(PRUNE_PAGE_ROWS) {
                return Ok(());
            }
        }
    }

    /// Refreshes the statistics the query planner chooses indexes from. It samples a bounded number of rows
    /// per index, so it stays quick on a large database and is meant to run at start and every few hours.
    pub fn refresh_planner_statistics(&self) -> Result<(), CaptainError> {
        {
            let conn = self.conn.lock();
            // why: 0x10002 has SQLite look at every table, not only the ones this connection happened to query
            conn.execute_batch(&format!(
                "PRAGMA analysis_limit = {PLANNER_SAMPLE_ROWS}; PRAGMA optimize = 0x10002;"
            ))
            .map_err(map_sql_err)?;
        }
        for reader in &self.read_pool {
            // why: a connection keeps the statistics it loaded when it opened, and a read-only one cannot be told to load them again
            let fresh = self.open_reader()?;
            *reader.lock() = fresh;
        }
        Ok(())
    }

    /// Returns the paths that are really gone from the mission's shared folder, checking at most a fixed number.
    fn verified_missing(&self, mission_id: &MissionId, removed: &[&str]) -> Vec<String> {
        if removed.is_empty() {
            return Vec::new();
        }
        let Ok(dir) = ScopedDir::open(&self.shared_workspace_dir(mission_id)) else {
            return Vec::new();
        };
        removed
            .iter()
            .take(MAX_FORGOTTEN_FILES_PER_RUN)
            .filter_map(|path| validate_shared_rel_path(path).ok())
            .filter(|rel| matches!(dir.is_missing(rel), Ok(true)))
            .collect()
    }
}

fn forget_files(
    conn: &Connection,
    ws: &str,
    mid: &str,
    gone: &[String],
) -> Result<usize, CaptainError> {
    if gone.is_empty() {
        return Ok(0);
    }
    let mut author = conn
        .prepare_cached(
            "DELETE FROM shared_files WHERE workspace_id = ?1 AND mission_id = ?2 AND path = ?3 AND content = ''",
        )
        .map_err(map_sql_err)?;
    let mut receipts = conn
        .prepare_cached(
            "DELETE FROM shared_file_reads WHERE workspace_id = ?1 AND mission_id = ?2 AND path = ?3 AND NOT EXISTS (SELECT 1 FROM shared_files WHERE workspace_id = ?1 AND mission_id = ?2 AND path = ?3)",
        )
        .map_err(map_sql_err)?;
    let mut forgotten = 0;
    for rel in gone {
        let rows = author.execute(params![ws, mid, rel]).map_err(map_sql_err)?;
        receipts
            .execute(params![ws, mid, rel])
            .map_err(map_sql_err)?;
        forgotten += rows;
    }
    Ok(forgotten)
}

fn path_depth(rel: &str) -> usize {
    rel.bytes().filter(|b| *b == b'/').count()
}

#[cfg(test)]
#[path = "hygiene_tests.rs"]
mod tests;
