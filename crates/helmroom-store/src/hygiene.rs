//! Keeps a long-lived database small and its query plans current.

use helmroom_core::error::CaptainError;
use helmroom_core::security::validate_shared_rel_path;
use helmroom_core::types::{MissionId, WorkspaceId};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::db::{CaptainStore, map_sql_err};
use crate::scoped_fs::ScopedDir;

/// Most author rows one agent run may add. A run that checks out a repository creates tens of thousands
/// of files, and those are listed with the default author instead of each getting a row.
pub const MAX_NEW_AUTHOR_ROWS_PER_RUN: usize = 2_000;
/// Most author rows a mission keeps. Databases from before the per-run limit hold hundreds of thousands of
/// rows for one mission, and upkeep trims those down to the most recently written ones.
pub const MAX_AUTHOR_ROWS_PER_MISSION: usize = 2_000;
const MAX_FORGOTTEN_FILES_PER_RUN: usize = 5_000;
const PRUNE_PAGE_ROWS: u16 = 1_000;
/// Most rows written in one transaction by run bookkeeping and upkeep. The writer is handed over after
/// each one, so a chat message never waits behind more than this many rows.
pub const WRITE_CHUNK_ROWS: usize = 200;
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

/// What trimming missions down to `MAX_AUTHOR_ROWS_PER_MISSION` removed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SharedFileTrimSummary {
    pub missions_trimmed: usize,
    pub removed: usize,
}

/// What one passive checkpoint of the write-ahead log did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WalCheckpointSummary {
    /// Pages in the log when the checkpoint ran.
    pub log_pages: u64,
    /// Pages of the log that are now also in the database file.
    pub checkpointed_pages: u64,
}

struct RecordedFile {
    path: String,
    updated_by: String,
    updated_at: i64,
}

impl CaptainStore {
    /// Runs `work` in one short write transaction, then hands the writer to whoever waited longest for it.
    ///
    /// Bulk writers queue for the writer one at a time. However many runs end at once, a chat message
    /// then waits behind at most one of their chunks instead of one chunk from each.
    pub(crate) fn write_chunk<T>(
        &self,
        work: impl FnOnce(&Connection) -> Result<T, CaptainError>,
    ) -> Result<T, CaptainError> {
        let lane = self.bulk_lane.lock();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        let out = work(&tx)?;
        tx.commit().map_err(map_sql_err)?;
        // why: a plain unlock lets this thread take the lock straight back for its next chunk, ahead of a request that is already waiting
        parking_lot::MutexGuard::unlock_fair(conn);
        parking_lot::MutexGuard::unlock_fair(lane);
        Ok(out)
    }

    /// Records who changed and read which shared files during one agent run, and forgets the files it deleted.
    ///
    /// The rows are written `WRITE_CHUNK_ROWS` at a time, and other writers get their turn between chunks, so
    /// a run that touched a whole checkout never holds up a chat message.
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
        for (chunk_index, chunk) in files.chunks(WRITE_CHUNK_ROWS).enumerate() {
            let first = chunk_index * WRITE_CHUNK_ROWS;
            let (authored, not_authored) = self.write_chunk(|tx| {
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
                let (mut authored, mut not_authored) = (0, 0);
                for (offset, (rel, size, ts)) in chunk.iter().enumerate() {
                    let stmt = if first + offset < MAX_NEW_AUTHOR_ROWS_PER_RUN {
                        &mut upsert
                    } else {
                        &mut refresh
                    };
                    let rows = stmt
                        .execute(params![ws, mid, rel, size, actor, ts])
                        .map_err(map_sql_err)?;
                    if rows > 0 {
                        authored += 1;
                    } else {
                        not_authored += 1;
                    }
                }
                Ok((authored, not_authored))
            })?;
            summary.authored += authored;
            summary.not_authored += not_authored;
        }
        for chunk in gone.chunks(WRITE_CHUNK_ROWS) {
            summary.forgotten += self.write_chunk(|tx| forget_files(tx, ws, mid, chunk))?;
        }
        for chunk in reads.chunks(WRITE_CHUNK_ROWS) {
            summary.reads += self.write_chunk(|tx| {
                let mut receipt = tx
                    .prepare_cached(
                        "INSERT INTO shared_file_reads (workspace_id, mission_id, path, reader_name, read_at) VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT(workspace_id, mission_id, path, reader_name) DO UPDATE SET read_at = excluded.read_at",
                    )
                    .map_err(map_sql_err)?;
                let mut written = 0;
                for rel in chunk {
                    written += receipt
                        .execute(params![ws, mid, rel, actor, now])
                        .map_err(map_sql_err)?;
                }
                Ok(written)
            })?;
        }
        Ok(summary)
    }

    /// Forgets the recorded files of one mission that are gone from its shared folder, for a run that deleted
    /// files or could not tell whether it did. Returns how many rows were removed.
    ///
    /// A mission with more recorded files than one run may forget is left to the upkeep pass, and so is one
    /// whose shared folder is empty or cannot be opened.
    pub fn forget_missing_shared_files(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
    ) -> Result<usize, CaptainError> {
        let (ws, mid) = (workspace_id.as_str(), mission_id.as_str());
        let over_limit: bool = {
            let conn = self.read_conn();
            let limit = i64::try_from(MAX_FORGOTTEN_FILES_PER_RUN).unwrap_or(i64::MAX);
            let mut over = false;
            for sql in [
                "SELECT 1 FROM shared_files WHERE workspace_id = ?1 AND mission_id = ?2 LIMIT 1 OFFSET ?3",
                "SELECT 1 FROM shared_file_reads WHERE workspace_id = ?1 AND mission_id = ?2 LIMIT 1 OFFSET ?3",
            ] {
                over |= conn
                    .prepare_cached(sql)
                    .and_then(|mut stmt| stmt.exists(params![ws, mid, limit]))
                    .map_err(map_sql_err)?;
            }
            over
        };
        if over_limit {
            return Ok(0);
        }
        let Ok(dir) = ScopedDir::open(&self.shared_workspace_dir(mission_id)) else {
            return Ok(0);
        };
        // why: an empty folder is also what a disk that failed to mount looks like, and then nothing on it is really gone
        if dir.list("").map_or(true, |entries| entries.is_empty()) {
            return Ok(0);
        }
        let mut summary = SharedFilePruneSummary::default();
        self.prune_author_rows(ws, mid, &dir, &mut summary)?;
        self.prune_read_receipts(ws, mid, &dir, &mut summary)?;
        Ok(summary.removed)
    }

    /// Trims every mission that holds more than `MAX_AUTHOR_ROWS_PER_MISSION` author rows down to its most
    /// recently written ones. Rows that hold file content are never removed and do not count.
    ///
    /// Old databases carry hundreds of thousands of such rows. They are removed `WRITE_CHUNK_ROWS` at a time
    /// with the writer handed over in between, so agents and chat keep writing while a large table shrinks.
    pub fn trim_shared_file_rows_to_cap(&self) -> Result<SharedFileTrimSummary, CaptainError> {
        self.trim_shared_file_rows(MAX_AUTHOR_ROWS_PER_MISSION)
    }

    pub(crate) fn trim_shared_file_rows(
        &self,
        keep: usize,
    ) -> Result<SharedFileTrimSummary, CaptainError> {
        let keep_rows = i64::try_from(keep).unwrap_or(i64::MAX);
        let crowded: Vec<(String, String)> = {
            let conn = self.read_conn();
            let mut stmt = conn
                .prepare(
                    "SELECT workspace_id, mission_id FROM shared_files WHERE content = '' GROUP BY workspace_id, mission_id HAVING COUNT(*) > ?1 ORDER BY workspace_id, mission_id",
                )
                .map_err(map_sql_err)?;
            stmt.query_map(params![keep_rows], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(map_sql_err)?
                .collect::<Result<_, _>>()
                .map_err(map_sql_err)?
        };
        let mut summary = SharedFileTrimSummary::default();
        for (ws, mid) in &crowded {
            let removed = self.trim_mission_author_rows(ws, mid, keep_rows)?;
            if removed > 0 {
                summary.missions_trimmed += 1;
                summary.removed += removed;
            }
        }
        Ok(summary)
    }

    fn trim_mission_author_rows(
        &self,
        ws: &str,
        mid: &str,
        keep_rows: i64,
    ) -> Result<usize, CaptainError> {
        // why: the last row to keep is found once, so each page after it is a walk along the primary key instead of another sort of the whole mission
        let cutoff: Option<(i64, String)> = if keep_rows <= 0 {
            Some((i64::MAX, String::new()))
        } else {
            self.read_conn()
                .query_row(
                    "SELECT updated_at, path FROM shared_files WHERE workspace_id = ?1 AND mission_id = ?2 AND content = '' ORDER BY updated_at DESC, path ASC LIMIT 1 OFFSET ?3",
                    params![ws, mid, keep_rows - 1],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(map_sql_err)?
        };
        let Some((cut_at, cut_path)) = cutoff else {
            return Ok(0);
        };
        let page_rows = i64::try_from(WRITE_CHUNK_ROWS).unwrap_or(i64::MAX);
        let mut removed = 0;
        let mut after = String::new();
        loop {
            let page: Vec<RecordedFile> = {
                let conn = self.read_conn();
                let mut stmt = conn
                    .prepare_cached(
                        "SELECT path, updated_by, updated_at FROM shared_files WHERE workspace_id = ?1 AND mission_id = ?2 AND path > ?3 AND content = '' AND (updated_at < ?4 OR (updated_at = ?4 AND path > ?5)) ORDER BY path ASC LIMIT ?6",
                    )
                    .map_err(map_sql_err)?;
                stmt.query_map(params![ws, mid, after, cut_at, cut_path, page_rows], |r| {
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
                return Ok(removed);
            };
            after.clone_from(&last.path);
            removed += self.write_chunk(|tx| {
                // why: a run may have written the file again since the page was read, and that newer row must stay
                let mut delete = tx
                    .prepare_cached(
                        "DELETE FROM shared_files WHERE workspace_id = ?1 AND mission_id = ?2 AND path = ?3 AND content = '' AND updated_by = ?4 AND updated_at = ?5",
                    )
                    .map_err(map_sql_err)?;
                let mut rows = 0;
                for file in &page {
                    rows += delete
                        .execute(params![
                            ws,
                            mid,
                            file.path,
                            file.updated_by,
                            file.updated_at
                        ])
                        .map_err(map_sql_err)?;
                }
                Ok(rows)
            })?;
            if page.len() < WRITE_CHUNK_ROWS {
                return Ok(removed);
            }
        }
    }

    /// Copies the write-ahead log into the database file without making any reader or writer wait.
    ///
    /// It runs on its own connection, so the copy and its disk flush happen beside the main writer instead of
    /// inside whichever chat message or agent update happened to fill the log.
    pub fn checkpoint_wal_passive(&self) -> Result<WalCheckpointSummary, CaptainError> {
        if self.read_pool.is_empty() {
            // why: no reader pool means the database is not in WAL mode, so there is no log to copy
            return Ok(WalCheckpointSummary::default());
        }
        let mut slot = self.checkpoint_conn.lock();
        if slot.is_none() {
            *slot = Some(self.open_checkpointer()?);
        }
        let Some(conn) = slot.as_ref() else {
            return Ok(WalCheckpointSummary::default());
        };
        let (busy, log_pages, checkpointed_pages): (i64, i64, i64) = conn
            .query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .map_err(map_sql_err)?;
        let _ = busy;
        Ok(WalCheckpointSummary {
            log_pages: u64::try_from(log_pages).unwrap_or(0),
            checkpointed_pages: u64::try_from(checkpointed_pages).unwrap_or(0),
        })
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
            for chunk in gone.chunks(WRITE_CHUNK_ROWS) {
                summary.removed += self.write_chunk(|tx| {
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
                    let mut removed = 0;
                    for file in chunk {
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
                            removed += rows;
                        }
                    }
                    Ok(removed)
                })?;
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
            for chunk in gone.chunks(WRITE_CHUNK_ROWS) {
                summary.removed += self.write_chunk(|tx| {
                    // why: a file stored only in the database has no file on disk, and its receipts belong to it
                    let mut delete = tx
                        .prepare_cached(
                            "DELETE FROM shared_file_reads WHERE workspace_id = ?1 AND mission_id = ?2 AND path = ?3 AND NOT EXISTS (SELECT 1 FROM shared_files WHERE workspace_id = ?1 AND mission_id = ?2 AND path = ?3)",
                        )
                        .map_err(map_sql_err)?;
                    let mut removed = 0;
                    for path in chunk {
                        removed += delete
                            .execute(params![ws, mid, path])
                            .map_err(map_sql_err)?;
                    }
                    Ok(removed)
                })?;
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
