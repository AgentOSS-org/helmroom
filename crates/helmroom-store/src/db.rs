use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use helmroom_core::auth::{ActorType, Principal, Scope};
use helmroom_core::clock::{Clock, SystemClock, Timestamp};
use helmroom_core::contract::{
    CreateAccountRequest, CreateProjectRequest, ReorderMissionsRequest, ReorderProjectsRequest,
    UpdateAccountRequest, UpdateProjectRequest, UpdateWorkerDefaultsRequest, validate_avatar_value,
    validate_project_name,
};
use helmroom_core::error::{CaptainError, ErrorCode};
use helmroom_core::provider::{
    ProviderPlan, ProviderStatus, ReasoningEffort, default_model_for, estimate_cost_micros,
    lookup_model,
};
use helmroom_core::sandbox::SandboxProfileId;
use helmroom_core::security::{
    MAX_ATTACHMENT_UPLOAD_BYTES, MAX_CHAT_ATTACHMENTS, MAX_MESSAGE_BODY_BYTES,
    extract_attachment_display_name, sanitize_attachment_filename, sanitize_chat_body,
    sanitize_user_text, validate_shared_rel_path, validate_worktree_rel_path,
};
use helmroom_core::state::{
    ChatNodeRef, WorkerState, WorkerTransition, apply_worker_transition, detect_file_overlaps,
    validate_mission_message, validate_node_chat_route,
};
use helmroom_core::types::{
    AccountId, AuditEntry, ChatAttachment, ChatMessage, ChatRelation, Event, InboxId, InboxItem,
    InboxKind, InboxStatus, MAX_PROJECT_NESTING_DEPTH, Mission, MissionId, MissionMessage,
    MissionStatus, PlanUsageSummary, Project, ProjectId, PromptCacheTelemetry, ProviderAccount,
    SharedFile, SharedFileMeta, TokenUsage, UsageBucket, Worker, WorkerDefaults, WorkerId,
    WorkerRole, WorkspaceId,
};
use parking_lot::Mutex;
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, TransactionBehavior, params, params_from_iter,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::scoped_fs::{OpenedFile, ScopedDir, ScopedFsError};

use crate::auth::{
    RATE_BASE_LOCKOUT_SECS, RATE_MAX_FAILURES, RATE_MAX_LOCKOUT_SECS, RATE_WINDOW_SECS,
    SESSION_TTL_SECS, hash_password, hash_token, random_hex, verify_decoy_password,
    verify_password,
};

const MIGRATIONS: &[(i64, &str)] = &[
    (1, include_str!("../migrations/001_init.sql")),
    (2, include_str!("../migrations/002_tree_chat_workspace.sql")),
    (
        3,
        include_str!("../migrations/003_models_usage_defaults.sql"),
    ),
    (
        4,
        include_str!("../migrations/004_projects_and_accounts.sql"),
    ),
    (
        5,
        include_str!("../migrations/005_account_auth_metadata.sql"),
    ),
    (
        6,
        include_str!("../migrations/006_clean_placeholder_accounts.sql"),
    ),
    (
        7,
        include_str!("../migrations/007_remove_local_folder_accounts.sql"),
    ),
    (
        8,
        include_str!("../migrations/008_migrate_gemini_to_agy.sql"),
    ),
    (9, include_str!("../migrations/009_briefing_version.sql")),
    (10, include_str!("../migrations/010_context_tokens.sql")),
    (11, include_str!("../migrations/011_usage_buckets.sql")),
    (
        12,
        include_str!("../migrations/012_chat_routing_targets.sql"),
    ),
    (
        13,
        include_str!("../migrations/013_max_concurrent_workers.sql"),
    ),
    (
        14,
        include_str!("../migrations/014_shared_file_activity.sql"),
    ),
    (
        15,
        include_str!("../migrations/015_project_worker_defaults.sql"),
    ),
    (
        16,
        include_str!("../migrations/016_persistent_agent_runs.sql"),
    ),
    (
        17,
        include_str!("../migrations/017_account_cli_command.sql"),
    ),
    (
        18,
        include_str!("../migrations/018_repair_corrupt_context_tokens.sql"),
    ),
    (19, include_str!("../migrations/019_pins.sql")),
    (20, include_str!("../migrations/020_schedules.sql")),
    (21, include_str!("../migrations/021_skills.sql")),
    (22, include_str!("../migrations/022_chat_attachments.sql")),
    (23, include_str!("../migrations/023_skill_proposals.sql")),
    (24, include_str!("../migrations/024_sidebar_sort_order.sql")),
    (
        25,
        include_str!("../migrations/025_pin_crewmate_visibility.sql"),
    ),
    (26, include_str!("../migrations/026_skill_pulls.sql")),
    (27, include_str!("../migrations/027_prompt_cache_ttl.sql")),
    (28, include_str!("../migrations/028_large_db_indexes.sql")),
    (29, include_str!("../migrations/029_microvm_sandboxes.sql")),
    (
        30,
        include_str!("../migrations/030_skill_proposal_base_revision.sql"),
    ),
    (
        31,
        include_str!("../migrations/031_mission_sandbox_policy.sql"),
    ),
    (
        32,
        include_str!("../migrations/032_mission_progress_and_cards.sql"),
    ),
    (33, include_str!("../migrations/033_worker_roles.sql")),
    (34, include_str!("../migrations/034_role_routing.sql")),
    (
        35,
        include_str!("../migrations/035_mission_hillclimb_mode.sql"),
    ),
    (36, include_str!("../migrations/036_worker_activity.sql")),
];

pub(crate) const CHAT_SELECT_COLS: &str = "id, workspace_id, mission_id, room_worker_id, from_worker_id, from_mission_id, to_worker_id, to_mission_id, sender_name, sender_role, recipient_name, relation, body, created_at, attachments_json";

pub(crate) const MISSION_SELECT_COLS: &str = "id, workspace_id, project_id, account_id, captain_name, captain_avatar, title, goal, repo_path, target_branch, captain_provider, captain_model, captain_reasoning, input_tokens, output_tokens, reasoning_tokens, cache_read_tokens, cache_write_tokens, estimated_cost_micros, captain_session_id, status, created_at, updated_at, briefing_version, context_tokens, sort_order, cache_ttl_secs, cache_touched_at, last_turn_cache_read_tokens, last_turn_cache_write_tokens, last_turn_input_tokens, sandbox_profile_id, sandbox_policy_json, EXISTS (SELECT 1 FROM sandbox_profiles p WHERE p.id = missions.sandbox_profile_id AND p.kind = 'local'), hillclimb_enabled";

const WORKER_SELECT_COLS: &str = "id, workspace_id, mission_id, parent_worker_id, account_id, depth, name, avatar, title, prompt, provider, model, reasoning_effort, input_tokens, output_tokens, reasoning_tokens, cache_read_tokens, cache_write_tokens, estimated_cost_micros, branch, worktree_path, session_id, state, files_changed, lines_added, lines_removed, touched_files_json, overlap_with_json, last_summary, created_at, updated_at, briefing_version, context_tokens, cache_ttl_secs, cache_touched_at, last_turn_cache_read_tokens, last_turn_cache_write_tokens, last_turn_input_tokens, sandbox_profile_id, role";

// why: list views never render full prompts, summaries, or touched files, which are nearly all of the bytes in a large fleet
const WORKER_LITE_SELECT_COLS: &str = "id, workspace_id, mission_id, parent_worker_id, account_id, depth, name, avatar, title, '' AS prompt, provider, model, reasoning_effort, input_tokens, output_tokens, reasoning_tokens, cache_read_tokens, cache_write_tokens, estimated_cost_micros, branch, worktree_path, session_id, state, files_changed, lines_added, lines_removed, '[]' AS touched_files_json, overlap_with_json, substr(last_summary, 1, 240) AS last_summary, created_at, updated_at, briefing_version, context_tokens, cache_ttl_secs, cache_touched_at, last_turn_cache_read_tokens, last_turn_cache_write_tokens, last_turn_input_tokens, sandbox_profile_id, role";

const ACCOUNT_SELECT_COLS: &str = "id, workspace_id, provider, label, config_dir, env_var_name, secret_value, enabled, is_default, five_hour_left_pct, five_hour_resets_at, weekly_left_pct, weekly_resets_at, credit_balance_micros, local_tokens_5h, local_tokens_7d, cache_hit_pct, estimated_cost_micros, status_note, last_probed_at, created_at, updated_at, auth_method, workspace_ref, usage_buckets_json, cli_command";

#[derive(Debug, Clone)]
pub struct AccountProbeUpdate {
    pub five_hour_left_pct: Option<u8>,
    pub five_hour_resets_at: String,
    pub weekly_left_pct: Option<u8>,
    pub weekly_resets_at: String,
    pub credit_balance_micros: Option<i64>,
    pub local_tokens_5h: u64,
    pub local_tokens_7d: u64,
    pub cache_hit_pct: u8,
    pub estimated_cost_micros: u64,
    pub status_note: String,
    pub usage_buckets: Vec<UsageBucket>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OperatorRecord {
    pub id: String,
    pub workspace_id: WorkspaceId,
    pub handle: String,
    pub role: String,
    pub created_at: Timestamp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenMetadata {
    pub id: String,
    pub workspace_id: WorkspaceId,
    pub label: String,
    pub actor_type: ActorType,
    pub actor_id: String,
    pub mission_scope: Option<MissionId>,
    pub worker_scope: Option<WorkerId>,
    pub scopes: Vec<Scope>,
    pub created_at: Timestamp,
    pub revoked_at: Option<Timestamp>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetricsSnapshot {
    pub missions_active: i64,
    pub workers_active: i64,
    pub inbox_open: i64,
    pub audit_entries: i64,
    pub db_bytes: u64,
}

#[derive(Debug, Clone)]
pub struct NewAgentRun {
    pub workspace_id: WorkspaceId,
    pub mission_id: MissionId,
    pub worker_id: Option<WorkerId>,
    pub actor_name: String,
    pub provider: ProviderPlan,
    pub model: String,
    pub program: String,
    pub workdir: String,
    pub reply_dest_json: String,
    pub had_session: bool,
    pub steer_message: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PersistentAgentRun {
    pub id: String,
    pub workspace_id: WorkspaceId,
    pub mission_id: MissionId,
    pub worker_id: Option<WorkerId>,
    pub actor_name: String,
    pub provider: ProviderPlan,
    pub model: String,
    pub program: String,
    pub workdir: String,
    pub reply_dest_json: String,
    pub had_session: bool,
    pub steer_message: Option<String>,
    pub status: String,
    pub pid: Option<u32>,
    pub stdout_path: String,
    pub stderr_path: String,
    pub exit_path: String,
    pub started_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

const SHARED_PATH_LOOKUP_CHUNK: usize = 400;
const MAX_RECORDED_FILES_WITHOUT_DISK: usize = 600;
const READ_POOL_SIZE: usize = 4;
const BUSY_TIMEOUT_MS: i64 = 5_000;
// SQLite's suggested private page budget is per connection: 8 MiB + four 4 MiB readers.
const WRITER_CACHE_KIB: i64 = 8192;
const READER_CACHE_KIB: i64 = 4096;
const MMAP_BYTES: i64 = 268_435_456;
const WAL_KEEP_BYTES: i64 = 33_554_432;
// why: the daemon copies the log into the database from its own connection every few seconds, so a commit only does that copy itself, with the writer held, once the log is four times its usual size
const WAL_AUTOCHECKPOINT_PAGES: i64 = 4_000;
/// The most files one full listing of a mission's shared workspace returns.
pub const MAX_LISTED_WORKSPACE_FILES: usize = 50_000;
/// The most folders one full listing of a mission's shared workspace returns.
pub const MAX_LISTED_WORKSPACE_FOLDERS: usize = 20_000;

// Keep one small, repeatedly requested sidebar snapshot per reader. A busy
// workspace that commits between every request never pays for a second copy.
struct MissionSnapshot {
    workspace: WorkspaceId,
    version: i64,
    rows: Option<Vec<Mission>>,
}

pub struct CaptainStore {
    // why: fields drop in order, and only a writable last connection can checkpoint and remove the WAL, so readers must close before `conn`
    pub(crate) read_pool: Vec<Mutex<Connection>>,
    read_cursor: AtomicUsize,
    reader_generation: AtomicUsize,
    // Only IDs, never message bodies. Older events and replay use the original wire format.
    live_chat: Mutex<BTreeMap<i64, (String, Option<String>)>>,
    mission_snapshots: [Mutex<Option<MissionSnapshot>>; READ_POOL_SIZE],
    /// Opened on first use and only ever used for passive checkpoints.
    pub(crate) checkpoint_conn: Mutex<Option<Connection>>,
    /// Held by one bulk writer at a time while it waits for and uses the writer, so a request waits behind one of them, not all.
    pub(crate) bulk_lane: Mutex<()>,
    pub(crate) conn: Mutex<Connection>,
    pub(crate) db_path: PathBuf,
    pub(crate) clock: Arc<dyn Clock>,
}

impl std::fmt::Debug for CaptainStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CaptainStore")
            .field("db_path", &self.db_path)
            .finish()
    }
}

impl CaptainStore {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, CaptainError> {
        Self::open_with_clock(path, Arc::new(SystemClock))
    }

    pub fn open_with_clock(
        path: impl AsRef<Path>,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, CaptainError> {
        let db_path = path.as_ref().to_path_buf();
        if let Some(parent) = db_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|err| {
                CaptainError::new(
                    ErrorCode::Internal,
                    format!("Failed to create store directory: {err}"),
                    "Check directory permissions for --data-dir.",
                )
            })?;
            set_dir_mode_0700(parent)?;
        }

        let conn = Connection::open(&db_path).map_err(map_sql_err)?;
        conn.pragma_update(None, "journal_mode", "WAL")
            .map_err(map_sql_err)?;
        // why: WAL mode with synchronous=NORMAL stays crash-consistent without stalling the SQLite mutex on per-commit ext4 fsync barriers during heavy concurrent agent builds
        conn.pragma_update(None, "synchronous", "NORMAL")
            .map_err(map_sql_err)?;
        conn.pragma_update(None, "foreign_keys", "ON")
            .map_err(map_sql_err)?;
        apply_speed_pragmas(&conn, WRITER_CACHE_KIB)?;
        // why: without a limit the write-ahead log stays as large as the biggest burst of writes it ever held
        conn.pragma_update(None, "journal_size_limit", WAL_KEEP_BYTES)
            .map_err(map_sql_err)?;
        conn.pragma_update(None, "wal_autocheckpoint", WAL_AUTOCHECKPOINT_PAGES)
            .map_err(map_sql_err)?;
        set_file_mode_0600(&db_path)?;

        let mut store = Self {
            read_pool: Vec::new(),
            read_cursor: AtomicUsize::new(0),
            reader_generation: AtomicUsize::new(0),
            live_chat: Mutex::default(),
            mission_snapshots: std::array::from_fn(|_| Mutex::new(None)),
            checkpoint_conn: Mutex::new(None),
            bulk_lane: Mutex::new(()),
            conn: Mutex::new(conn),
            db_path,
            clock,
        };
        store.run_migrations()?;
        store.read_pool = store.open_read_pool()?;
        Ok(store)
    }

    fn open_read_pool(&self) -> Result<Vec<Mutex<Connection>>, CaptainError> {
        let journal_mode: String = self
            .conn
            .lock()
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .map_err(map_sql_err)?;
        // why: an in-memory database is private to its connection, and without WAL extra readers would block the writer instead of running beside it
        if !journal_mode.eq_ignore_ascii_case("wal") {
            return Ok(Vec::new());
        }
        (0..READ_POOL_SIZE)
            .map(|_| self.open_reader().map(Mutex::new))
            .collect()
    }

    // A read-only connection loads planner statistics once. Its data_version
    // counter also starts over on reopen, so discard the paired snapshot
    // while holding the reader lock in the same order as list_missions.
    pub(crate) fn reopen_readers(&self) -> Result<(), CaptainError> {
        for (index, reader) in self.read_pool.iter().enumerate() {
            let fresh = self.open_reader()?;
            let mut conn = reader.lock();
            *self.mission_snapshots[index].lock() = None;
            *conn = fresh;
            if index == 0 {
                self.reader_generation.fetch_add(1, Ordering::Relaxed);
            }
        }
        Ok(())
    }

    /// Compare data_version on a single WAL reader, including across reader
    /// replacement. Single-connection stores also need their own total_changes.
    pub fn data_revision(&self) -> Result<(usize, i64, u64), CaptainError> {
        let conn = self.read_pool.first().unwrap_or(&self.conn).lock();
        let version = conn
            .prepare_cached("PRAGMA data_version")
            .map_err(map_sql_err)?
            .query_row([], |row| row.get(0))
            .map_err(map_sql_err)?;
        Ok((
            self.reader_generation.load(Ordering::Relaxed),
            version,
            conn.total_changes(),
        ))
    }

    pub(crate) fn open_reader(&self) -> Result<Connection, CaptainError> {
        let conn = Connection::open_with_flags(
            &self.db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_URI,
        )
        .map_err(map_sql_err)?;
        apply_speed_pragmas(&conn, READER_CACHE_KIB)?;
        conn.pragma_update(None, "query_only", "ON")
            .map_err(map_sql_err)?;
        Ok(conn)
    }

    /// Opens the connection that copies the write-ahead log into the database beside the main writer.
    pub(crate) fn open_checkpointer(&self) -> Result<Connection, CaptainError> {
        let conn = Connection::open_with_flags(
            &self.db_path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_URI,
        )
        .map_err(map_sql_err)?;
        conn.pragma_update(None, "busy_timeout", BUSY_TIMEOUT_MS)
            .map_err(map_sql_err)?;
        // why: this connection never commits, so it must not start a checkpoint of its own either
        conn.pragma_update(None, "wal_autocheckpoint", 0)
            .map_err(map_sql_err)?;
        Ok(conn)
    }

    #[must_use]
    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    #[must_use]
    pub fn now(&self) -> Timestamp {
        self.clock.now()
    }

    pub(crate) fn lock_conn(&self) -> parking_lot::MutexGuard<'_, Connection> {
        self.conn.lock()
    }

    /// Borrows a read-only connection that sees every committed write and never waits for a writer.
    /// Falls back to the main connection when the database has no reader pool.
    pub(crate) fn read_conn(&self) -> parking_lot::MutexGuard<'_, Connection> {
        self.indexed_reader().1
    }

    fn indexed_reader(&self) -> (Option<usize>, parking_lot::MutexGuard<'_, Connection>) {
        let size = self.read_pool.len();
        if size == 0 {
            return (None, self.conn.lock());
        }
        let start = self.read_cursor.fetch_add(1, Ordering::Relaxed) % size;
        for index in (start..size).chain(0..start) {
            if let Some(conn) = self.read_pool[index].try_lock() {
                return (Some(index), conn);
            }
        }
        (Some(start), self.read_pool[start].lock())
    }

    pub(crate) fn clock_now(&self) -> Timestamp {
        self.clock.now()
    }

    fn run_migrations(&self) -> Result<(), CaptainError> {
        let mut conn = self.conn.lock();
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_migrations (version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL);",
        )
        .map_err(map_sql_err)?;

        let current_version: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
                [],
                |r| r.get(0),
            )
            .map_err(map_sql_err)?;

        let now = self.clock.now().unix_secs();
        let mut backed_up = false;
        for &(target_version, sql) in MIGRATIONS {
            if target_version <= current_version {
                continue;
            }
            // why: one copy from before the first pending step restores the whole upgrade, and a copy per step filled disks with near-identical databases
            if current_version > 0 && !backed_up {
                let backup_path = PathBuf::from(format!(
                    "{}.pre-v{target_version}.bak",
                    self.db_path.display()
                ));
                vacuum_into_locked(&conn, &backup_path)?;
                backed_up = true;
            }
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_sql_err)?;
            if target_version == 24 {
                let has_m_sort = table_has_column(&tx, "missions", "sort_order")?;
                let has_p_sort = table_has_column(&tx, "projects", "sort_order")?;
                let has_p_parent = table_has_column(&tx, "projects", "parent_project_id")?;
                if !has_m_sort && !has_p_sort && !has_p_parent {
                    tx.execute_batch(sql).map_err(map_sql_err)?;
                } else {
                    if !has_m_sort {
                        tx.execute_batch(
                            "ALTER TABLE missions ADD COLUMN sort_order INTEGER NOT NULL DEFAULT 0;
                             UPDATE missions SET sort_order = (
                                 SELECT COUNT(*) FROM missions AS m2
                                 WHERE m2.workspace_id = missions.workspace_id
                                   AND (m2.created_at < missions.created_at OR (m2.created_at = missions.created_at AND m2.rowid < missions.rowid))
                             );",
                        )
                        .map_err(map_sql_err)?;
                    }
                    if !has_p_sort {
                        tx.execute_batch(
                            "ALTER TABLE projects ADD COLUMN sort_order INTEGER NOT NULL DEFAULT 0;
                             UPDATE projects SET sort_order = (
                                 SELECT COUNT(*) FROM projects AS p2
                                 WHERE p2.workspace_id = projects.workspace_id
                                   AND (p2.created_at < projects.created_at OR (p2.created_at = projects.created_at AND p2.rowid < projects.rowid))
                             );",
                        )
                        .map_err(map_sql_err)?;
                    }
                    if !has_p_parent {
                        tx.execute_batch(
                            "ALTER TABLE projects ADD COLUMN parent_project_id TEXT REFERENCES projects(id) ON DELETE SET NULL;",
                        )
                        .map_err(map_sql_err)?;
                    }
                    tx.execute_batch(
                        "CREATE INDEX IF NOT EXISTS idx_missions_workspace_sort ON missions (workspace_id, sort_order ASC, created_at ASC);
                         CREATE INDEX IF NOT EXISTS idx_projects_workspace_parent_sort ON projects (workspace_id, parent_project_id, sort_order ASC, created_at ASC);",
                    )
                    .map_err(map_sql_err)?;
                }
            } else {
                let skip_sql = match target_version {
                    22 => table_has_column(&tx, "chat_messages", "attachments_json")?,
                    25 => table_has_column(&tx, "pins", "visible_to_crewmates")?,
                    27 => table_has_column(&tx, "missions", "cache_ttl_secs")?,
                    29 => table_has_column(&tx, "missions", "sandbox_profile_id")?,
                    // why: the rebuild copies only the pre-v30 columns, so running it twice would blank the recorded base revisions
                    30 => table_has_column(&tx, "skill_proposals", "base_fingerprint")?,
                    31 => table_has_column(&tx, "missions", "sandbox_policy_json")?,
                    33 => table_has_column(&tx, "workers", "role")?,
                    35 => table_has_column(&tx, "missions", "hillclimb_enabled")?,
                    _ => false,
                };
                if !skip_sql {
                    tx.execute_batch(sql).map_err(map_sql_err)?;
                }
            }
            tx.execute(
                "INSERT OR IGNORE INTO schema_migrations (version, applied_at) VALUES (?1, ?2)",
                params![target_version, now],
            )
            .map_err(map_sql_err)?;
            tx.commit().map_err(map_sql_err)?;
        }
        Ok(())
    }

    pub fn create_pre_migration_backup(
        &self,
        target_version: u32,
    ) -> Result<PathBuf, CaptainError> {
        let conn = self.conn.lock();
        let backup_path = PathBuf::from(format!(
            "{}.pre-v{target_version}.bak",
            self.db_path.display()
        ));
        vacuum_into_locked(&conn, &backup_path)?;
        Ok(backup_path)
    }

    pub fn backup_to(&self, dest: impl AsRef<Path>) -> Result<(), CaptainError> {
        let conn = self.conn.lock();
        vacuum_into_locked(&conn, dest.as_ref())
    }

    pub fn restore_from(src: impl AsRef<Path>, dest: impl AsRef<Path>) -> Result<(), CaptainError> {
        let src_path = src.as_ref();
        let dest_path = dest.as_ref();
        let probe = Connection::open(src_path).map_err(map_sql_err)?;
        let check: String = probe
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))
            .map_err(map_sql_err)?;
        drop(probe);
        if check != "ok" {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Backup failed SQLite integrity_check: {check}"),
                "Select a healthy backup created by `helmroomd backup`.",
            ));
        }
        if let Some(parent) = dest_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|err| {
                CaptainError::new(
                    ErrorCode::Internal,
                    format!("Failed to prepare restore directory: {err}"),
                    "Verify write permissions on target data directory.",
                )
            })?;
            set_dir_mode_0700(parent)?;
        }
        let tmp = dest_path.with_extension("restore.tmp");
        fs::copy(src_path, &tmp).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed copying backup file: {err}"),
                "Verify source backup path and free disk space.",
            )
        })?;
        set_file_mode_0600(&tmp)?;
        let _ = fs::remove_file(format!("{}-wal", dest_path.display()));
        let _ = fs::remove_file(format!("{}-shm", dest_path.display()));
        fs::rename(&tmp, dest_path).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed replacing database during restore: {err}"),
                "Stop running `helmroomd` instances before restoring.",
            )
        })?;
        Ok(())
    }

    pub fn integrity_check(&self) -> Result<String, CaptainError> {
        let conn = self.read_conn();
        conn.query_row("PRAGMA integrity_check", [], |r| r.get(0))
            .map_err(map_sql_err)
    }

    pub fn metrics_snapshot(
        &self,
        workspace_id: &WorkspaceId,
    ) -> Result<MetricsSnapshot, CaptainError> {
        let conn = self.read_conn();
        let ws = workspace_id.as_str();
        let missions_active: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM missions WHERE workspace_id = ?1 AND status = 'active'",
                params![ws],
                |r| r.get(0),
            )
            .map_err(map_sql_err)?;
        let workers_active: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM workers WHERE workspace_id = ?1 AND state NOT IN ('merged','aborted','failed')",
                params![ws],
                |r| r.get(0),
            )
            .map_err(map_sql_err)?;
        let inbox_open: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM inbox_items WHERE workspace_id = ?1 AND status = 'open'",
                params![ws],
                |r| r.get(0),
            )
            .map_err(map_sql_err)?;
        let audit_entries: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM audit_log WHERE workspace_id = ?1",
                params![ws],
                |r| r.get(0),
            )
            .map_err(map_sql_err)?;
        let db_bytes = fs::metadata(&self.db_path).map(|m| m.len()).unwrap_or(0);
        Ok(MetricsSnapshot {
            missions_active,
            workers_active,
            inbox_open,
            audit_entries,
            db_bytes,
        })
    }

    pub fn has_any_operator(&self, workspace_id: &WorkspaceId) -> Result<bool, CaptainError> {
        let conn = self.read_conn();
        let count: i64 = conn
            .prepare_cached(
                "SELECT COUNT(*) FROM operators WHERE workspace_id = ?1 AND disabled_at IS NULL",
            )
            .map_err(map_sql_err)?
            .query_row(params![workspace_id.as_str()], |r| r.get(0))
            .map_err(map_sql_err)?;
        Ok(count > 0)
    }

    pub fn create_operator(
        &self,
        workspace_id: &WorkspaceId,
        handle: &str,
        password: &str,
    ) -> Result<OperatorRecord, CaptainError> {
        let clean_handle = sanitize_handle(handle)?;
        let pw_hash = hash_password(password)?;
        let id = format!("op-{}", Uuid::now_v7().simple());
        let now = self.clock.now();

        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        tx.execute(
            "INSERT INTO operators (id, workspace_id, handle, password_hash, role, created_at) VALUES (?1, ?2, ?3, ?4, 'owner', ?5)",
            params![id, workspace_id.as_str(), clean_handle, pw_hash, now.unix_secs()],
        )
        .map_err(|err| {
            if is_unique_violation(&err) {
                CaptainError::new(
                    ErrorCode::Conflict,
                    format!("Operator '{clean_handle}' already exists."),
                    "Use `helmroomd reset-password --handle <name>` to rotate an existing password.",
                )
            } else {
                map_sql_err(err)
            }
        })?;
        insert_audit_tx(
            &tx,
            workspace_id,
            ActorType::System,
            "system:init",
            "operator.create",
            &id,
            &format!("created operator {clean_handle}"),
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;

        Ok(OperatorRecord {
            id,
            workspace_id: workspace_id.clone(),
            handle: clean_handle,
            role: "owner".to_string(),
            created_at: now,
        })
    }

    pub fn reset_operator_password(
        &self,
        workspace_id: &WorkspaceId,
        handle: &str,
        new_password: &str,
    ) -> Result<(), CaptainError> {
        let clean_handle = sanitize_handle(handle)?;
        let pw_hash = hash_password(new_password)?;
        let now = self.clock.now();

        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        let updated = tx
            .execute(
                "UPDATE operators SET password_hash = ?1, disabled_at = NULL WHERE workspace_id = ?2 AND handle = ?3",
                params![pw_hash, workspace_id.as_str(), clean_handle],
            )
            .map_err(map_sql_err)?;
        if updated == 0 {
            return Err(CaptainError::new(
                ErrorCode::NotFound,
                format!("Operator '{clean_handle}' not found."),
                "Run `helmroomd init` to bootstrap the initial operator.",
            ));
        }
        tx.execute(
            "UPDATE operator_sessions SET revoked_at = ?1 WHERE workspace_id = ?2 AND handle = ?3 AND revoked_at IS NULL",
            params![now.unix_secs(), workspace_id.as_str(), clean_handle],
        )
        .map_err(map_sql_err)?;
        insert_audit_tx(
            &tx,
            workspace_id,
            ActorType::System,
            "system:ssh-recovery",
            "operator.reset_password",
            &clean_handle,
            "reset operator password and revoked active sessions",
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;
        Ok(())
    }

    pub fn check_login_rate_limit(
        &self,
        ip_key: &str,
        handle: &str,
    ) -> Result<(), (CaptainError, i64)> {
        let now = self.clock.now().unix_secs();
        let conn = self.conn.lock();
        for key in [format!("ip:{ip_key}"), format!("handle:{handle}")] {
            let locked: Option<i64> = conn
                .query_row(
                    "SELECT locked_until FROM login_rate_limits WHERE bucket_key = ?1",
                    params![key],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| (map_sql_err(e), 60))?;
            if let Some(until) = locked
                && until > now
            {
                let retry_after = until.saturating_sub(now).max(1);
                return Err((
                    CaptainError::new(
                        ErrorCode::RateLimited,
                        "Too many failed sign-in attempts.",
                        format!(
                            "Wait {retry_after}s before retrying or use `helmroomd reset-password` over SSH."
                        ),
                    ),
                    retry_after,
                ));
            }
        }
        Ok(())
    }

    pub fn lookup_operator_hash(
        &self,
        workspace_id: &WorkspaceId,
        handle: &str,
    ) -> Result<Option<(String, String)>, CaptainError> {
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT id, password_hash FROM operators WHERE workspace_id = ?1 AND handle = ?2 AND disabled_at IS NULL",
            params![workspace_id.as_str(), handle],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(map_sql_err)
    }

    pub fn complete_operator_login(
        &self,
        workspace_id: &WorkspaceId,
        ip_key: &str,
        handle: &str,
        operator_id: Option<&str>,
        password_ok: bool,
    ) -> Result<String, CaptainError> {
        let now = self.clock.now();
        let now_secs = now.unix_secs();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;

        if !password_ok {
            for key in [format!("ip:{ip_key}"), format!("handle:{handle}")] {
                record_rate_failure_tx(&tx, &key, now_secs)?;
            }
            insert_audit_tx(
                &tx,
                workspace_id,
                ActorType::Operator,
                handle,
                "auth.login_denied",
                handle,
                "invalid handle or password",
                now,
            )?;
            tx.commit().map_err(map_sql_err)?;
            return Err(CaptainError::new(
                ErrorCode::Unauthorized,
                "Invalid handle or password.",
                "Verify credentials or run `helmroomd reset-password --handle <name>` over SSH.",
            ));
        }

        let op_id = operator_id.ok_or_else(|| {
            CaptainError::new(
                ErrorCode::Unauthorized,
                "Invalid handle or password.",
                "Verify credentials.",
            )
        })?;
        for key in [format!("ip:{ip_key}"), format!("handle:{handle}")] {
            tx.execute(
                "DELETE FROM login_rate_limits WHERE bucket_key = ?1",
                params![key],
            )
            .map_err(map_sql_err)?;
        }
        let raw_cookie = format!("hlm_sess_{}", random_hex(24)?);
        let token_hash = hash_token(&raw_cookie);
        let session_id = format!("sess-{}", Uuid::now_v7().simple());
        let expires_at = now_secs.saturating_add(SESSION_TTL_SECS);
        tx.execute(
            "INSERT INTO operator_sessions (session_id, workspace_id, operator_id, handle, token_hash, created_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![session_id, workspace_id.as_str(), op_id, handle, token_hash, now_secs, expires_at],
        )
        .map_err(map_sql_err)?;
        insert_audit_tx(
            &tx,
            workspace_id,
            ActorType::Operator,
            handle,
            "auth.login",
            &session_id,
            "operator signed in",
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;
        Ok(raw_cookie)
    }

    pub fn verify_login_sync(
        &self,
        workspace_id: &WorkspaceId,
        ip_key: &str,
        handle: &str,
        password: &str,
    ) -> Result<String, CaptainError> {
        if let Err((err, _)) = self.check_login_rate_limit(ip_key, handle) {
            return Err(err);
        }
        let found = self.lookup_operator_hash(workspace_id, handle)?;
        let (op_id, ok) = match found {
            Some((id, hash)) => {
                let valid = verify_password(password, &hash);
                (Some(id), valid)
            }
            None => {
                verify_decoy_password(password);
                (None, false)
            }
        };
        self.complete_operator_login(workspace_id, ip_key, handle, op_id.as_deref(), ok)
    }

    pub fn resolve_session_cookie(
        &self,
        raw_cookie: &str,
    ) -> Result<Option<Principal>, CaptainError> {
        Ok(self
            .resolve_session_cookie_digest(&hash_token(raw_cookie))?
            .map(|(principal, _, _)| principal))
    }

    /// Resolve the same cookie by its digest so long-lived transports need
    /// only retain a fingerprint. Return stable ownership and remaining TTL.
    pub fn resolve_session_cookie_digest(
        &self,
        token_hash: &str,
    ) -> Result<Option<(Principal, String, std::time::Duration)>, CaptainError> {
        let now = self.clock.now().unix_secs();
        let conn = self.read_conn();
        let row: Option<(String, String, String, i64)> = conn
            .prepare_cached(
                "SELECT s.workspace_id, s.handle, s.operator_id, s.expires_at
                 FROM operator_sessions s JOIN operators o
                   ON o.id = s.operator_id AND o.workspace_id = s.workspace_id
                 WHERE s.token_hash = ?1 AND s.revoked_at IS NULL AND s.expires_at > ?2",
            )
            .map_err(map_sql_err)?
            .query_row(params![token_hash, now], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .optional()
            .map_err(map_sql_err)?;
        let Some((ws_raw, handle, id, expires_at)) = row else {
            return Ok(None);
        };
        let ws = WorkspaceId::parse(&ws_raw)?;
        Ok(Some((
            Principal::operator(ws, handle),
            id,
            std::time::Duration::from_secs(expires_at.abs_diff(now)),
        )))
    }

    pub fn revoke_session_cookie(&self, raw_cookie: &str) -> Result<(), CaptainError> {
        let now = self.clock.now().unix_secs();
        let token_hash = hash_token(raw_cookie);
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE operator_sessions SET revoked_at = ?1 WHERE token_hash = ?2 AND revoked_at IS NULL",
            params![now, token_hash],
        )
        .map_err(map_sql_err)?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn mint_token(
        &self,
        principal: &Principal,
        label: &str,
        actor_type: ActorType,
        actor_id: &str,
        mission_scope: Option<&MissionId>,
        worker_scope: Option<&WorkerId>,
        mut scopes: BTreeSet<Scope>,
        ttl_secs: Option<i64>,
    ) -> Result<(String, String), CaptainError> {
        if principal.actor_type != ActorType::System {
            principal.require_scope(Scope::AdminTokens)?;
        }
        let clean_label = sanitize_user_text("label", label, 80)?;
        if actor_type != ActorType::Operator {
            scopes.remove(&Scope::WorkerMerge);
            scopes.remove(&Scope::AdminTokens);
        }
        if actor_type == ActorType::Worker {
            scopes.remove(&Scope::WorkerSteer);
        }

        let prefix = match actor_type {
            ActorType::Captain => "hlm_cap_",
            ActorType::Worker => "hlm_wrk_",
            ActorType::Operator | ActorType::ExternalAgent | ActorType::System => "hlm_tok_",
        };
        let raw_token = format!("{prefix}{}", random_hex(24)?);
        let token_hash = hash_token(&raw_token);
        let token_id = format!("tok-{}", Uuid::now_v7().simple());
        let now = self.clock.now();
        let expires_at = ttl_secs.and_then(|d| now.unix_secs().checked_add(d));
        let scopes_vec: Vec<&str> = scopes.iter().map(|s| s.as_str()).collect();
        let scopes_json = serde_json::to_string(&scopes_vec).map_err(map_json_err)?;

        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        tx.execute(
            "INSERT INTO auth_tokens (id, workspace_id, label, actor_type, actor_id, mission_scope, worker_scope, scopes_json, token_hash, created_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                token_id,
                principal.workspace_id.as_str(),
                clean_label,
                actor_type.as_str(),
                actor_id,
                mission_scope.map(MissionId::as_str),
                worker_scope.map(WorkerId::as_str),
                scopes_json,
                token_hash,
                now.unix_secs(),
                expires_at,
            ],
        )
        .map_err(map_sql_err)?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "token.mint",
            &token_id,
            &format!("minted {} token '{clean_label}'", actor_type.as_str()),
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;
        Ok((token_id, raw_token))
    }

    pub fn resolve_bearer_token(&self, raw_token: &str) -> Result<Option<Principal>, CaptainError> {
        struct RawTokenRow {
            id: String,
            ws_raw: String,
            at_raw: String,
            actor_id: String,
            ms_raw: Option<String>,
            ws_scope_raw: Option<String>,
            scopes_json: String,
            exp: Option<i64>,
            rev: Option<i64>,
        }

        let now = self.clock.now().unix_secs();
        let token_hash = hash_token(raw_token);
        let conn = self.read_conn();
        let row = conn
            .prepare_cached(
                "SELECT id, workspace_id, actor_type, actor_id, mission_scope, worker_scope, scopes_json, expires_at, revoked_at FROM auth_tokens WHERE token_hash = ?1").map_err(map_sql_err)?
            .query_row(
                params![token_hash],
                |r| {
                    Ok(RawTokenRow {
                        id: r.get(0)?,
                        ws_raw: r.get(1)?,
                        at_raw: r.get(2)?,
                        actor_id: r.get(3)?,
                        ms_raw: r.get(4)?,
                        ws_scope_raw: r.get(5)?,
                        scopes_json: r.get(6)?,
                        exp: r.get(7)?,
                        rev: r.get(8)?,
                    })
                },
            )
            .optional()
            .map_err(map_sql_err)?;
        let Some(row) = row else {
            return Ok(None);
        };
        if row.rev.is_some() || row.exp.is_some_and(|e| e <= now) {
            return Ok(None);
        }
        let ws = WorkspaceId::parse(&row.ws_raw)?;
        let actor_type = ActorType::parse(&row.at_raw)?;
        let mission_scope = row.ms_raw.as_deref().map(MissionId::parse).transpose()?;
        let worker_scope = row
            .ws_scope_raw
            .as_deref()
            .map(WorkerId::parse)
            .transpose()?;
        let scope_strs: Vec<String> =
            serde_json::from_str(&row.scopes_json).map_err(map_json_err)?;
        let mut scopes = BTreeSet::new();
        for s in scope_strs {
            scopes.insert(Scope::parse(&s)?);
        }
        Ok(Some(Principal {
            workspace_id: ws,
            actor_type,
            actor_id: row.actor_id,
            token_id: Some(row.id),
            mission_scope,
            worker_scope,
            scopes,
        }))
    }

    pub fn is_token_alive(&self, token_id: &str) -> Result<bool, CaptainError> {
        let now = self.clock.now().unix_secs();
        let conn = self.read_conn();
        let row: Option<(Option<i64>, Option<i64>)> = conn
            .prepare_cached("SELECT expires_at, revoked_at FROM auth_tokens WHERE id = ?1")
            .map_err(map_sql_err)?
            .query_row(params![token_id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
            .map_err(map_sql_err)?;
        Ok(matches!(row, Some((exp, None)) if exp.is_none_or(|e| e > now)))
    }

    pub fn revoke_token(&self, principal: &Principal, token_id: &str) -> Result<(), CaptainError> {
        principal.require_scope(Scope::AdminTokens)?;
        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        let updated = tx
            .execute(
                "UPDATE auth_tokens SET revoked_at = ?1 WHERE id = ?2 AND workspace_id = ?3 AND revoked_at IS NULL",
                params![now.unix_secs(), token_id, principal.workspace_id.as_str()],
            )
            .map_err(map_sql_err)?;
        if updated == 0 {
            return Err(CaptainError::new(
                ErrorCode::NotFound,
                format!("Token '{token_id}' not found or already revoked."),
                "List tokens to check active token IDs.",
            ));
        }
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "token.revoke",
            token_id,
            "revoked scoped token",
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;
        Ok(())
    }

    pub fn list_tokens(&self, principal: &Principal) -> Result<Vec<TokenMetadata>, CaptainError> {
        principal.require_scope(Scope::AdminTokens)?;
        let conn = self.read_conn();
        let mut stmt = conn
            .prepare(
                "SELECT id, workspace_id, label, actor_type, actor_id, mission_scope, worker_scope, scopes_json, created_at, revoked_at FROM auth_tokens WHERE workspace_id = ?1 ORDER BY created_at DESC LIMIT 200",
            )
            .map_err(map_sql_err)?;
        let rows = stmt
            .query_map(params![principal.workspace_id.as_str()], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, String>(7)?,
                    r.get::<_, i64>(8)?,
                    r.get::<_, Option<i64>>(9)?,
                ))
            })
            .map_err(map_sql_err)?;

        let mut out = Vec::new();
        for row in rows {
            let (id, ws_raw, label, at_raw, actor_id, ms_raw, ws_s_raw, sc_json, created, rev) =
                row.map_err(map_sql_err)?;
            let scope_strs: Vec<String> = serde_json::from_str(&sc_json).map_err(map_json_err)?;
            let mut scopes = Vec::with_capacity(scope_strs.len());
            for s in scope_strs {
                scopes.push(Scope::parse(&s)?);
            }
            out.push(TokenMetadata {
                id,
                workspace_id: WorkspaceId::parse(&ws_raw)?,
                label,
                actor_type: ActorType::parse(&at_raw)?,
                actor_id,
                mission_scope: ms_raw.as_deref().map(MissionId::parse).transpose()?,
                worker_scope: ws_s_raw.as_deref().map(WorkerId::parse).transpose()?,
                scopes,
                created_at: Timestamp::from_unix_secs(created),
                revoked_at: rev.map(Timestamp::from_unix_secs),
            });
        }
        Ok(out)
    }

    pub fn create_mission(
        &self,
        principal: &Principal,
        title: &str,
        goal: &str,
        repo_path: &str,
        target_branch: &str,
        captain_provider: ProviderPlan,
    ) -> Result<Mission, CaptainError> {
        self.create_mission_named(
            principal,
            None,
            None,
            title,
            goal,
            repo_path,
            target_branch,
            captain_provider,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_mission_named(
        &self,
        principal: &Principal,
        captain_name: Option<&str>,
        captain_avatar: Option<&str>,
        title: &str,
        goal: &str,
        repo_path: &str,
        target_branch: &str,
        captain_provider: ProviderPlan,
    ) -> Result<Mission, CaptainError> {
        self.create_mission_with_profile(
            principal,
            captain_name,
            captain_avatar,
            title,
            goal,
            repo_path,
            target_branch,
            captain_provider,
            None,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_mission_with_profile(
        &self,
        principal: &Principal,
        captain_name: Option<&str>,
        captain_avatar: Option<&str>,
        title: &str,
        goal: &str,
        repo_path: &str,
        target_branch: &str,
        captain_provider: ProviderPlan,
        captain_model: Option<&str>,
        captain_reasoning: Option<ReasoningEffort>,
    ) -> Result<Mission, CaptainError> {
        self.create_mission_full(
            principal,
            None,
            None,
            captain_name,
            captain_avatar,
            title,
            goal,
            repo_path,
            target_branch,
            captain_provider,
            captain_model,
            captain_reasoning,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_mission_full(
        &self,
        principal: &Principal,
        project_id: Option<&ProjectId>,
        account_id: Option<&AccountId>,
        captain_name: Option<&str>,
        captain_avatar: Option<&str>,
        title: &str,
        goal: &str,
        repo_path: &str,
        target_branch: &str,
        captain_provider: ProviderPlan,
        captain_model: Option<&str>,
        captain_reasoning: Option<ReasoningEffort>,
    ) -> Result<Mission, CaptainError> {
        principal.require_scope(Scope::MissionCreate)?;
        let raw_name = captain_name.unwrap_or("").trim();
        let raw_title = title.trim();
        let (clean_name, clean_title) = if !raw_name.is_empty() {
            let cn = sanitize_user_text("captain_name", raw_name, 64)?;
            let ct = if raw_title.is_empty() {
                cn.clone()
            } else {
                sanitize_user_text("title", raw_title, 160)?
            };
            (cn, ct)
        } else {
            let ct = sanitize_user_text("title", raw_title, 160)?;
            (truncate_chars(&ct, 40), ct)
        };
        let clean_avatar = match captain_avatar {
            Some(raw) if !raw.trim().is_empty() => validate_avatar_value(raw)?,
            _ => "nova".to_string(),
        };
        let clean_goal = if goal.trim().is_empty() {
            String::new()
        } else {
            sanitize_user_text("goal", goal, MAX_MESSAGE_BODY_BYTES)?
        };
        let clean_repo = if repo_path.trim().is_empty() {
            String::new()
        } else {
            let r = sanitize_user_text("repo_path", repo_path, 1024)?;
            if r.contains("..") {
                return Err(CaptainError::new(
                    ErrorCode::WorktreeEscape,
                    "repo_path must not contain '..' segments.",
                    "Pass a clean absolute path or leave it blank to use the shared workspace.",
                ));
            }
            r
        };
        let clean_branch = if target_branch.trim().is_empty() {
            String::new()
        } else {
            sanitize_user_text("target_branch", target_branch, 128)?
        };
        let eff_model = match captain_model {
            Some(raw) if !raw.trim().is_empty() => sanitize_user_text("captain_model", raw, 128)?,
            _ => default_model_for(captain_provider).id.to_string(),
        };
        let spec = lookup_model(captain_provider, &eff_model);
        let eff_reasoning = captain_reasoning.unwrap_or(spec.default_effort);

        let id = MissionId::parse(&format!("m-{}", &Uuid::new_v4().simple().to_string()[..10]))?;
        let now = self.clock.now();

        let shared_dir = self.shared_workspace_dir(&id);
        fs::create_dir_all(&shared_dir).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed creating shared workspace directory: {err}"),
                "Verify write permissions on --data-dir.",
            )
        })?;
        set_dir_mode_0700(&shared_dir)?;

        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        let next_sort_order: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(sort_order), -1) + 1 FROM missions WHERE workspace_id = ?1",
                params![principal.workspace_id.as_str()],
                |r| r.get(0),
            )
            .map_err(map_sql_err)?;
        tx.execute(
            "INSERT INTO missions (id, workspace_id, project_id, account_id, captain_name, captain_avatar, title, goal, repo_path, target_branch, captain_provider, captain_model, captain_reasoning, status, created_at, updated_at, sort_order) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, 'active', ?14, ?14, ?15)",
            params![
                id.as_str(),
                principal.workspace_id.as_str(),
                project_id.map(ProjectId::as_str),
                account_id.map(AccountId::as_str),
                clean_name,
                clean_avatar,
                clean_title,
                clean_goal,
                clean_repo,
                clean_branch,
                captain_provider.id(),
                eff_model,
                eff_reasoning.as_str(),
                now.unix_secs(),
                next_sort_order,
            ],
        )
        .map_err(map_sql_err)?;
        insert_event_tx(
            &tx,
            &principal.workspace_id,
            Some(&id),
            None,
            principal.actor_type,
            &principal.actor_id,
            "mission.created",
            &format!(
                "captain '{}' created on {} ({})",
                clean_name,
                captain_provider.display_name(),
                eff_model
            ),
            now,
        )?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "mission.create",
            id.as_str(),
            &clean_name,
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;

        Ok(Mission {
            id,
            workspace_id: principal.workspace_id.clone(),
            project_id: project_id.cloned(),
            account_id: account_id.cloned(),
            captain_name: clean_name,
            captain_avatar: clean_avatar,
            title: clean_title,
            goal: clean_goal,
            repo_path: clean_repo,
            target_branch: clean_branch,
            captain_provider,
            captain_model: eff_model,
            captain_reasoning: eff_reasoning,
            usage: TokenUsage {
                context_limit: spec.context_window,
                ..TokenUsage::default()
            },
            captain_session_id: None,
            briefing_version: 0,
            sort_order: next_sort_order,
            cache_ttl_secs: None,
            cache_touched_at: None,
            last_turn_cache_read_tokens: 0,
            last_turn_cache_write_tokens: 0,
            last_turn_input_tokens: 0,
            status: MissionStatus::Active,
            created_at: now,
            updated_at: now,
            sandbox_profile_id: None,
            sandbox_policy: Default::default(),
            hillclimb_enabled: false,
        })
    }

    pub fn list_missions(&self, principal: &Principal) -> Result<Vec<Mission>, CaptainError> {
        principal.require_scope(Scope::MissionRead)?;
        let workspace = &principal.workspace_id;
        // data_version is comparable only on the same connection and advances
        // on commits from *other* connections. Preserve reader rotation, pair
        // each version with its own read-only WAL connection and skip the writer.
        let (index, conn) = self.indexed_reader();
        let Some(index) = index else {
            return Self::missions_on_conn(&conn, workspace);
        };
        let version: i64 = conn
            .prepare_cached("PRAGMA data_version")
            .map_err(map_sql_err)?
            .query_row([], |r| r.get(0))
            .map_err(map_sql_err)?;
        let mut slot = self.mission_snapshots[index].lock();
        let repeated = slot
            .as_ref()
            .filter(|m| m.workspace == *workspace && m.version == version);
        if let Some(rows) = repeated.and_then(|m| m.rows.as_ref()) {
            return Ok(rows.clone());
        }
        let rows = Self::missions_on_conn(&conn, workspace)?;
        // Don't retain long goals or other large free-form fields across requests.
        let keep = repeated.is_some()
            && rows.len() <= 64
            && rows
                .iter()
                .map(|m| {
                    m.captain_name.len()
                        + m.captain_avatar.len()
                        + m.title.len()
                        + m.goal.len()
                        + m.repo_path.len()
                        + m.target_branch.len()
                        + m.captain_model.len()
                        + m.captain_session_id.as_ref().map_or(0, String::len)
                })
                .sum::<usize>()
                <= 128 * 1024 / READ_POOL_SIZE;
        *slot = Some(MissionSnapshot {
            workspace: workspace.clone(),
            version,
            rows: keep.then(|| rows.clone()),
        });
        Ok(rows)
    }

    fn missions_on_conn(
        conn: &Connection,
        workspace: &WorkspaceId,
    ) -> Result<Vec<Mission>, CaptainError> {
        static SQL: LazyLock<String> = LazyLock::new(|| {
            format!(
                "SELECT {MISSION_SELECT_COLS} FROM missions WHERE workspace_id = ?1 ORDER BY sort_order ASC, created_at ASC, rowid ASC LIMIT 200"
            )
        });
        let mut stmt = conn.prepare_cached(&SQL).map_err(map_sql_err)?;
        let rows = stmt
            .query_map(params![workspace.as_str()], map_mission_row)
            .map_err(map_sql_err)?;
        let mut out = Vec::with_capacity(16);
        for row in rows {
            out.push(row.map_err(map_sql_err)??);
        }
        Ok(out)
    }

    pub fn get_mission(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
    ) -> Result<Mission, CaptainError> {
        principal.require_scope(Scope::MissionRead)?;
        let conn = self.read_conn();
        static SQL: LazyLock<String> = LazyLock::new(|| {
            format!(
                "SELECT {MISSION_SELECT_COLS} FROM missions WHERE workspace_id = ?1 AND id = ?2"
            )
        });
        conn.prepare_cached(&SQL)
            .map_err(map_sql_err)?
            .query_row(
                params![principal.workspace_id.as_str(), mission_id.as_str()],
                map_mission_row,
            )
            .optional()
            .map_err(map_sql_err)?
            .transpose()?
            .ok_or_else(|| {
                CaptainError::new(
                    ErrorCode::NotFound,
                    format!("Captain '{}' not found.", mission_id.as_str()),
                    "Run `helmroom mission list` to see available Captains.",
                )
            })
    }

    pub fn update_mission_profile(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        provider: ProviderPlan,
        model: &str,
        reasoning: ReasoningEffort,
        account_id: Option<&AccountId>,
    ) -> Result<Mission, CaptainError> {
        let clean_model = if model.trim().is_empty() {
            default_model_for(provider).id.to_string()
        } else {
            sanitize_user_text("model", model, 128)?
        };
        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        if principal.actor_type != ActorType::Operator && principal.actor_type != ActorType::System
        {
            principal.require_mission_access(mission_id)?;
            let defaults =
                load_mission_worker_defaults_tx(&tx, &principal.workspace_id, mission_id)?;
            if !defaults.allow_agent_override {
                return Err(CaptainError::new(
                    ErrorCode::Forbidden,
                    "Agent model overrides are disabled in workspace settings.",
                    "Ask an operator to enable autonomous agent model selection in Settings.",
                ));
            }
        }
        let prev_profile: Option<(String, Option<String>)> = tx
            .query_row(
                "SELECT captain_provider, account_id FROM missions WHERE workspace_id = ?1 AND id = ?2",
                params![principal.workspace_id.as_str(), mission_id.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(map_sql_err)?;
        let Some((prev_provider, prev_account_id)) = prev_profile else {
            return Err(CaptainError::new(
                ErrorCode::NotFound,
                format!("Captain '{}' not found.", mission_id.as_str()),
                "Run `helmroom mission list` to see available Captains.",
            ));
        };
        let next_account_str = account_id.map(AccountId::as_str);
        let reset_session =
            prev_provider != provider.id() || prev_account_id.as_deref() != next_account_str;
        if reset_session {
            tx.execute(
                "UPDATE missions SET captain_provider = ?1, captain_model = ?2, captain_reasoning = ?3, account_id = ?4, captain_session_id = NULL, cache_ttl_secs = NULL, cache_touched_at = NULL, last_turn_cache_read_tokens = 0, last_turn_cache_write_tokens = 0, last_turn_input_tokens = 0, briefing_version = 0, input_tokens = 0, output_tokens = 0, reasoning_tokens = 0, cache_read_tokens = 0, cache_write_tokens = 0, context_tokens = 0, estimated_cost_micros = 0, updated_at = ?5 WHERE workspace_id = ?6 AND id = ?7",
                params![
                    provider.id(),
                    clean_model,
                    reasoning.as_str(),
                    next_account_str,
                    now.unix_secs(),
                    principal.workspace_id.as_str(),
                    mission_id.as_str(),
                ],
            )
            .map_err(map_sql_err)?;
        } else {
            tx.execute(
                "UPDATE missions SET cache_ttl_secs = CASE WHEN captain_model <> ?2 THEN NULL ELSE cache_ttl_secs END, cache_touched_at = CASE WHEN captain_model <> ?2 THEN NULL ELSE cache_touched_at END, last_turn_cache_read_tokens = CASE WHEN captain_model <> ?2 THEN 0 ELSE last_turn_cache_read_tokens END, last_turn_cache_write_tokens = CASE WHEN captain_model <> ?2 THEN 0 ELSE last_turn_cache_write_tokens END, last_turn_input_tokens = CASE WHEN captain_model <> ?2 THEN 0 ELSE last_turn_input_tokens END, captain_provider = ?1, captain_model = ?2, captain_reasoning = ?3, account_id = ?4, updated_at = ?5 WHERE workspace_id = ?6 AND id = ?7",
                params![
                    provider.id(),
                    clean_model,
                    reasoning.as_str(),
                    next_account_str,
                    now.unix_secs(),
                    principal.workspace_id.as_str(),
                    mission_id.as_str(),
                ],
            )
            .map_err(map_sql_err)?;
        }
        insert_event_tx(
            &tx,
            &principal.workspace_id,
            Some(mission_id),
            None,
            principal.actor_type,
            &principal.actor_id,
            "mission.profile_updated",
            &format!(
                "switched to {} / {} (reasoning: {})",
                provider.display_name(),
                clean_model,
                reasoning.as_str()
            ),
            now,
        )?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "mission.profile_update",
            mission_id.as_str(),
            &format!("{} {} {}", provider.id(), clean_model, reasoning.as_str()),
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;
        drop(conn);
        self.get_mission(principal, mission_id)
    }

    pub fn update_mission(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        project_id: Option<Option<&ProjectId>>,
        captain_name: Option<&str>,
        captain_avatar: Option<&str>,
    ) -> Result<Mission, CaptainError> {
        if principal.actor_type != ActorType::System {
            principal.require_scope(Scope::MissionCreate)?;
            principal.require_mission_access(mission_id)?;
        }
        let clean_project_id = match project_id {
            None => None,
            Some(None) => Some(None),
            Some(Some(pid)) => Some(Some(ProjectId::parse(pid.as_str())?)),
        };
        let clean_name = match captain_name {
            Some(raw) => Some(sanitize_user_text("captain_name", raw, 64)?),
            None => None,
        };
        let clean_avatar = match captain_avatar {
            Some(raw) => Some(validate_avatar_value(raw)?),
            None => None,
        };
        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        let existing: Option<(Option<String>, String, String, String)> = tx
            .query_row(
                "SELECT project_id, captain_name, title, captain_avatar FROM missions WHERE workspace_id = ?1 AND id = ?2",
                params![principal.workspace_id.as_str(), mission_id.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .map_err(map_sql_err)?;
        let Some((prev_project_id, prev_captain_name, prev_title, prev_captain_avatar)) = existing
        else {
            return Err(CaptainError::new(
                ErrorCode::NotFound,
                format!("Captain '{}' not found.", mission_id.as_str()),
                "Run `helmroom mission list` to see available Captains.",
            ));
        };
        if let Some(Some(ref pid)) = clean_project_id {
            let project_exists: Option<String> = tx
                .query_row(
                    "SELECT id FROM projects WHERE workspace_id = ?1 AND id = ?2",
                    params![principal.workspace_id.as_str(), pid.as_str()],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sql_err)?;
            if project_exists.is_none() {
                return Err(CaptainError::new(
                    ErrorCode::NotFound,
                    format!("Project '{}' not found.", pid.as_str()),
                    "Create the project first or pick an existing project.",
                ));
            }
        }
        let next_project_id: Option<String> = match &clean_project_id {
            None => prev_project_id.clone(),
            Some(None) => None,
            Some(Some(pid)) => Some(pid.as_str().to_string()),
        };
        let project_changed = next_project_id != prev_project_id;
        let next_title = match &clean_name {
            Some(new_name) if prev_title == prev_captain_name => new_name.clone(),
            _ => prev_title,
        };
        let next_captain_name = clean_name.unwrap_or(prev_captain_name);
        let next_captain_avatar = clean_avatar.unwrap_or(prev_captain_avatar);
        if project_changed {
            let next_sort_order: i64 = tx
                .query_row(
                    "SELECT COALESCE(MAX(sort_order), -1) + 1 FROM missions WHERE workspace_id = ?1",
                    params![principal.workspace_id.as_str()],
                    |r| r.get(0),
                )
                .map_err(map_sql_err)?;
            tx.execute(
                "UPDATE missions SET project_id = ?1, captain_name = ?2, title = ?3, captain_avatar = ?4, sort_order = ?5, updated_at = ?6 WHERE workspace_id = ?7 AND id = ?8",
                params![
                    next_project_id.as_deref(),
                    &next_captain_name,
                    &next_title,
                    &next_captain_avatar,
                    next_sort_order,
                    now.unix_secs(),
                    principal.workspace_id.as_str(),
                    mission_id.as_str(),
                ],
            )
            .map_err(map_sql_err)?;
        } else {
            tx.execute(
                "UPDATE missions SET project_id = ?1, captain_name = ?2, title = ?3, captain_avatar = ?4, updated_at = ?5 WHERE workspace_id = ?6 AND id = ?7",
                params![
                    next_project_id.as_deref(),
                    &next_captain_name,
                    &next_title,
                    &next_captain_avatar,
                    now.unix_secs(),
                    principal.workspace_id.as_str(),
                    mission_id.as_str(),
                ],
            )
            .map_err(map_sql_err)?;
        }
        let project_label = next_project_id.as_deref().unwrap_or("unassigned");
        let detail = format!(
            "updated captain '{}' (project={}, avatar={})",
            next_captain_name, project_label, next_captain_avatar
        );
        insert_event_tx(
            &tx,
            &principal.workspace_id,
            Some(mission_id),
            None,
            principal.actor_type,
            &principal.actor_id,
            "mission.updated",
            &detail,
            now,
        )?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "mission.update",
            mission_id.as_str(),
            &detail,
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;
        drop(conn);
        self.get_mission(principal, mission_id)
    }

    pub fn reorder_missions(
        &self,
        principal: &Principal,
        req: &ReorderMissionsRequest,
    ) -> Result<Vec<Mission>, CaptainError> {
        if principal.actor_type != ActorType::System {
            principal.require_scope(Scope::MissionCreate)?;
        }
        if req.mission_ids.is_empty() {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                "mission_ids must not be empty.",
                "Provide one or more Captain mission IDs in the desired order.",
            ));
        }
        let clean_project_id = match &req.project_id {
            Some(pid) => Some(ProjectId::parse(pid.as_str())?),
            None => None,
        };
        let mut clean_mission_ids = Vec::with_capacity(req.mission_ids.len());
        let mut seen = BTreeSet::new();
        for raw_mid in &req.mission_ids {
            let mid = MissionId::parse(raw_mid.as_str())?;
            if principal.actor_type != ActorType::System {
                principal.require_mission_access(&mid)?;
            }
            if !seen.insert(mid.as_str().to_string()) {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    format!(
                        "Duplicate mission_id '{}' in reorder request.",
                        mid.as_str()
                    ),
                    "List each Captain mission ID at most once.",
                ));
            }
            clean_mission_ids.push(mid);
        }

        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;

        if let Some(ref pid) = clean_project_id {
            let project_exists: Option<String> = tx
                .query_row(
                    "SELECT id FROM projects WHERE workspace_id = ?1 AND id = ?2",
                    params![principal.workspace_id.as_str(), pid.as_str()],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sql_err)?;
            if project_exists.is_none() {
                return Err(CaptainError::new(
                    ErrorCode::NotFound,
                    format!("Project '{}' not found.", pid.as_str()),
                    "Create the project first or pick an existing project.",
                ));
            }
        }

        for mid in &clean_mission_ids {
            let exists: Option<String> = tx
                .query_row(
                    "SELECT id FROM missions WHERE workspace_id = ?1 AND id = ?2",
                    params![principal.workspace_id.as_str(), mid.as_str()],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sql_err)?;
            if exists.is_none() {
                return Err(CaptainError::new(
                    ErrorCode::NotFound,
                    format!("Captain '{}' not found.", mid.as_str()),
                    "Run `helmroom mission list` to see available Captains.",
                ));
            }
        }

        let existing_in_target: Vec<String> = match &clean_project_id {
            Some(pid) => {
                let mut stmt = tx
                    .prepare(
                        "SELECT id FROM missions WHERE workspace_id = ?1 AND project_id = ?2 ORDER BY sort_order ASC, created_at ASC, rowid ASC",
                    )
                    .map_err(map_sql_err)?;
                let rows = stmt
                    .query_map(
                        params![principal.workspace_id.as_str(), pid.as_str()],
                        |r| r.get::<_, String>(0),
                    )
                    .map_err(map_sql_err)?;
                rows.collect::<Result<Vec<_>, _>>().map_err(map_sql_err)?
            }
            None => {
                let mut stmt = tx
                    .prepare(
                        "SELECT id FROM missions WHERE workspace_id = ?1 AND project_id IS NULL ORDER BY sort_order ASC, created_at ASC, rowid ASC",
                    )
                    .map_err(map_sql_err)?;
                let rows = stmt
                    .query_map(params![principal.workspace_id.as_str()], |r| {
                        r.get::<_, String>(0)
                    })
                    .map_err(map_sql_err)?;
                rows.collect::<Result<Vec<_>, _>>().map_err(map_sql_err)?
            }
        };

        let mut ordered_ids: Vec<String> = clean_mission_ids
            .iter()
            .map(|m| m.as_str().to_string())
            .collect();
        for existing_id in existing_in_target {
            if !seen.contains(&existing_id) {
                ordered_ids.push(existing_id);
            }
        }

        let target_proj_str = clean_project_id.as_ref().map(ProjectId::as_str);
        for (idx, mid_str) in ordered_ids.iter().enumerate() {
            let sort_order = i64::try_from(idx).unwrap_or(i64::MAX);
            tx.execute(
                "UPDATE missions SET project_id = ?1, sort_order = ?2, updated_at = ?3 WHERE workspace_id = ?4 AND id = ?5",
                params![
                    target_proj_str,
                    sort_order,
                    now.unix_secs(),
                    principal.workspace_id.as_str(),
                    mid_str,
                ],
            )
            .map_err(map_sql_err)?;
        }

        let project_label = target_proj_str.unwrap_or("unassigned");
        let detail = format!(
            "reordered {} captain(s) in project={}",
            clean_mission_ids.len(),
            project_label
        );
        insert_event_tx(
            &tx,
            &principal.workspace_id,
            clean_mission_ids.first(),
            None,
            principal.actor_type,
            &principal.actor_id,
            "missions.reordered",
            &detail,
            now,
        )?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "missions.reorder",
            project_label,
            &detail,
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;
        drop(conn);
        self.list_missions(principal)
    }

    pub fn set_captain_session(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
        session_id: &str,
    ) -> Result<(), CaptainError> {
        let now = self.clock.now().unix_secs();
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE missions SET cache_ttl_secs = CASE WHEN captain_session_id <> ?1 THEN NULL ELSE cache_ttl_secs END, cache_touched_at = CASE WHEN captain_session_id <> ?1 THEN NULL ELSE cache_touched_at END, last_turn_cache_read_tokens = CASE WHEN captain_session_id <> ?1 THEN 0 ELSE last_turn_cache_read_tokens END, last_turn_cache_write_tokens = CASE WHEN captain_session_id <> ?1 THEN 0 ELSE last_turn_cache_write_tokens END, last_turn_input_tokens = CASE WHEN captain_session_id <> ?1 THEN 0 ELSE last_turn_input_tokens END, captain_session_id = ?1, updated_at = ?2 WHERE workspace_id = ?3 AND id = ?4",
            params![session_id, now, workspace_id.as_str(), mission_id.as_str()],
        )
        .map_err(map_sql_err)?;
        Ok(())
    }

    pub fn clear_captain_session(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
    ) -> Result<(), CaptainError> {
        let now = self.clock.now().unix_secs();
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE missions SET captain_session_id = NULL, cache_ttl_secs = NULL, cache_touched_at = NULL, last_turn_cache_read_tokens = 0, last_turn_cache_write_tokens = 0, last_turn_input_tokens = 0, briefing_version = 0, updated_at = ?1 WHERE workspace_id = ?2 AND id = ?3",
            params![now, workspace_id.as_str(), mission_id.as_str()],
        )
        .map_err(map_sql_err)?;
        Ok(())
    }

    pub fn mark_mission_briefed(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
        version: i64,
    ) -> Result<(), CaptainError> {
        let now = self.clock.now().unix_secs();
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE missions SET briefing_version = ?1, updated_at = ?2 WHERE workspace_id = ?3 AND id = ?4",
            params![version, now, workspace_id.as_str(), mission_id.as_str()],
        )
        .map_err(map_sql_err)?;
        Ok(())
    }

    pub fn clear_worker_session(
        &self,
        workspace_id: &WorkspaceId,
        worker_id: &WorkerId,
    ) -> Result<(), CaptainError> {
        let now = self.clock.now().unix_secs();
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE workers SET session_id = NULL, cache_ttl_secs = NULL, cache_touched_at = NULL, last_turn_cache_read_tokens = 0, last_turn_cache_write_tokens = 0, last_turn_input_tokens = 0, briefing_version = 0, updated_at = ?1 WHERE workspace_id = ?2 AND id = ?3",
            params![now, workspace_id.as_str(), worker_id.as_str()],
        )
        .map_err(map_sql_err)?;
        Ok(())
    }

    pub fn mark_worker_briefed(
        &self,
        workspace_id: &WorkspaceId,
        worker_id: &WorkerId,
        version: i64,
    ) -> Result<(), CaptainError> {
        let now = self.clock.now().unix_secs();
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE workers SET briefing_version = ?1, updated_at = ?2 WHERE workspace_id = ?3 AND id = ?4",
            params![version, now, workspace_id.as_str(), worker_id.as_str()],
        )
        .map_err(map_sql_err)?;
        Ok(())
    }

    pub fn archive_mission(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
    ) -> Result<Mission, CaptainError> {
        principal.require_scope(Scope::MissionArchive)?;
        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        let updated = tx
            .execute(
                "UPDATE missions SET status = 'archived', updated_at = ?1 WHERE workspace_id = ?2 AND id = ?3",
                params![now.unix_secs(), principal.workspace_id.as_str(), mission_id.as_str()],
            )
            .map_err(map_sql_err)?;
        if updated == 0 {
            return Err(CaptainError::new(
                ErrorCode::NotFound,
                format!("Mission '{}' not found.", mission_id.as_str()),
                "Run `helmroom mission list` to see active missions.",
            ));
        }
        // why: an archived Captain can no longer be messaged, so leaving its crew running or its questions open strands them
        tx.execute(
            "UPDATE workers SET state = 'aborted', session_id = NULL, cache_ttl_secs = NULL, cache_touched_at = NULL, last_turn_cache_read_tokens = 0, last_turn_cache_write_tokens = 0, last_turn_input_tokens = 0, updated_at = ?1 WHERE workspace_id = ?2 AND mission_id = ?3 AND state NOT IN ('merged', 'aborted', 'failed')",
            params![now.unix_secs(), principal.workspace_id.as_str(), mission_id.as_str()],
        )
        .map_err(map_sql_err)?;
        recompute_overlaps_tx(&tx, &principal.workspace_id, mission_id)?;
        dismiss_open_inbox_items_tx(&tx, &principal.workspace_id, mission_id, None, now)?;
        tx.execute(
            "UPDATE auth_tokens SET revoked_at = ?1 WHERE workspace_id = ?2 AND mission_scope = ?3 AND revoked_at IS NULL",
            params![now.unix_secs(), principal.workspace_id.as_str(), mission_id.as_str()],
        )
        .map_err(map_sql_err)?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "mission.archive",
            mission_id.as_str(),
            "archived mission",
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;
        drop(conn);
        // why: a Captain that archives itself has just had its own token revoked
        let sys = Principal::operator(principal.workspace_id.clone(), "system:archive");
        self.get_mission(&sys, mission_id)
    }

    pub fn delete_mission(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
    ) -> Result<(String, usize), CaptainError> {
        if principal.actor_type != ActorType::System {
            principal.require_scope(Scope::MissionArchive)?;
        }
        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        let captain_name: String = tx
            .query_row(
                "SELECT captain_name FROM missions WHERE workspace_id = ?1 AND id = ?2",
                params![principal.workspace_id.as_str(), mission_id.as_str()],
                |r| r.get(0),
            )
            .map_err(|_| {
                CaptainError::new(
                    ErrorCode::NotFound,
                    format!("Captain '{}' not found.", mission_id.as_str()),
                    "Verify the Captain still exists.",
                )
            })?;
        let crew_count: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM workers WHERE workspace_id = ?1 AND mission_id = ?2",
                params![principal.workspace_id.as_str(), mission_id.as_str()],
                |r| r.get(0),
            )
            .unwrap_or(0);
        tx.execute(
            "UPDATE auth_tokens SET revoked_at = ?1 WHERE workspace_id = ?2 AND mission_scope = ?3 AND revoked_at IS NULL",
            params![now.unix_secs(), principal.workspace_id.as_str(), mission_id.as_str()],
        )
        .map_err(map_sql_err)?;
        tx.execute(
            "DELETE FROM agent_runs WHERE workspace_id = ?1 AND mission_id = ?2",
            params![principal.workspace_id.as_str(), mission_id.as_str()],
        )
        .map_err(map_sql_err)?;
        tx.execute(
            "DELETE FROM shared_file_reads WHERE workspace_id = ?1 AND mission_id = ?2",
            params![principal.workspace_id.as_str(), mission_id.as_str()],
        )
        .map_err(map_sql_err)?;
        tx.execute(
            "DELETE FROM shared_files WHERE workspace_id = ?1 AND mission_id = ?2",
            params![principal.workspace_id.as_str(), mission_id.as_str()],
        )
        .map_err(map_sql_err)?;
        tx.execute(
            "DELETE FROM chat_messages WHERE workspace_id = ?1 AND (mission_id = ?2 OR from_mission_id = ?2 OR to_mission_id = ?2)",
            params![principal.workspace_id.as_str(), mission_id.as_str()],
        )
        .map_err(map_sql_err)?;
        tx.execute(
            "DELETE FROM inbox_items WHERE workspace_id = ?1 AND mission_id = ?2",
            params![principal.workspace_id.as_str(), mission_id.as_str()],
        )
        .map_err(map_sql_err)?;
        tx.execute(
            "DELETE FROM mission_messages WHERE workspace_id = ?1 AND (to_mission_id = ?2 OR from_mission_id = ?2)",
            params![principal.workspace_id.as_str(), mission_id.as_str()],
        )
        .map_err(map_sql_err)?;
        tx.execute(
            "DELETE FROM pins WHERE workspace_id = ?1 AND scope IN ('mission', 'worker') AND mission_id = ?2",
            params![principal.workspace_id.as_str(), mission_id.as_str()],
        )
        .map_err(map_sql_err)?;
        tx.execute(
            "DELETE FROM skill_attachments WHERE workspace_id = ?1 AND ((scope = 'mission' AND target_id = ?2) OR (scope = 'worker' AND target_id IN (SELECT id FROM workers WHERE workspace_id = ?1 AND mission_id = ?2)))",
            params![principal.workspace_id.as_str(), mission_id.as_str()],
        )
        .map_err(map_sql_err)?;
        tx.execute(
            "DELETE FROM workers WHERE workspace_id = ?1 AND mission_id = ?2",
            params![principal.workspace_id.as_str(), mission_id.as_str()],
        )
        .map_err(map_sql_err)?;
        tx.execute(
            "DELETE FROM missions WHERE workspace_id = ?1 AND id = ?2",
            params![principal.workspace_id.as_str(), mission_id.as_str()],
        )
        .map_err(map_sql_err)?;
        insert_event_tx(
            &tx,
            &principal.workspace_id,
            None,
            None,
            principal.actor_type,
            &principal.actor_id,
            "mission.deleted",
            &format!("Removed Captain {captain_name} and {crew_count} crewmate(s)"),
            now,
        )?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "mission.delete",
            mission_id.as_str(),
            &format!("deleted Captain {captain_name}"),
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;
        Ok((
            captain_name,
            usize::try_from(crew_count.max(0)).unwrap_or(0),
        ))
    }

    pub fn send_mission_message(
        &self,
        principal: &Principal,
        to_mission_id: &MissionId,
        from_mission_id: Option<&MissionId>,
        correlation_id: Option<&str>,
        hop_depth: u8,
        body: &str,
    ) -> Result<MissionMessage, CaptainError> {
        let clean_body = sanitize_user_text("body", body, MAX_MESSAGE_BODY_BYTES)?;
        let effective_from = from_mission_id.or(principal.mission_scope.as_ref());
        let corr = match correlation_id {
            Some(raw) if !raw.trim().is_empty() => sanitize_user_text("correlation_id", raw, 96)?,
            _ => format!("corr-{}", &Uuid::new_v4().simple().to_string()[..12]),
        };
        let msg_id = format!("msg-{}", &Uuid::new_v4().simple().to_string()[..10]);
        let now = self.clock.now();

        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;

        let status_raw: Option<String> = tx
            .query_row(
                "SELECT status FROM missions WHERE workspace_id = ?1 AND id = ?2",
                params![principal.workspace_id.as_str(), to_mission_id.as_str()],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_sql_err)?;
        let Some(status_str) = status_raw else {
            return Err(CaptainError::new(
                ErrorCode::NotFound,
                format!("Target mission '{}' not found.", to_mission_id.as_str()),
                "Run `helmroom mission list` to find the target mission ID.",
            ));
        };
        let to_status = MissionStatus::parse(&status_str)?;

        let mut visited = Vec::new();
        {
            let mut stmt = tx
                .prepare(
                    "SELECT from_mission_id, to_mission_id FROM mission_messages WHERE workspace_id = ?1 AND correlation_id = ?2",
                )
                .map_err(map_sql_err)?;
            let rows = stmt
                .query_map(params![principal.workspace_id.as_str(), corr], |r| {
                    Ok((r.get::<_, Option<String>>(0)?, r.get::<_, String>(1)?))
                })
                .map_err(map_sql_err)?;
            for r in rows {
                let (from_s, to_s) = r.map_err(map_sql_err)?;
                if let Some(fs) = from_s {
                    visited.push(MissionId::parse(&fs)?);
                }
                visited.push(MissionId::parse(&to_s)?);
            }
        }

        let next_hop = match validate_mission_message(
            to_status,
            effective_from,
            to_mission_id,
            hop_depth,
            &visited,
            principal,
        ) {
            Ok(h) => h,
            Err(err) => {
                insert_audit_tx(
                    &tx,
                    &principal.workspace_id,
                    principal.actor_type,
                    &principal.actor_id,
                    "mission.message_denied",
                    to_mission_id.as_str(),
                    &err.message,
                    now,
                )?;
                tx.commit().map_err(map_sql_err)?;
                return Err(err);
            }
        };

        tx.execute(
            "INSERT INTO mission_messages (id, workspace_id, from_mission_id, to_mission_id, sender_actor, correlation_id, hop_depth, body, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                msg_id,
                principal.workspace_id.as_str(),
                effective_from.map(MissionId::as_str),
                to_mission_id.as_str(),
                principal.actor_id,
                corr,
                i64::from(next_hop),
                clean_body,
                now.unix_secs(),
            ],
        )
        .map_err(map_sql_err)?;
        tx.execute(
            "UPDATE missions SET updated_at = ?1 WHERE workspace_id = ?2 AND id = ?3",
            params![
                now.unix_secs(),
                principal.workspace_id.as_str(),
                to_mission_id.as_str()
            ],
        )
        .map_err(map_sql_err)?;
        insert_event_tx(
            &tx,
            &principal.workspace_id,
            Some(to_mission_id),
            None,
            principal.actor_type,
            &principal.actor_id,
            "mission.message",
            &format!(
                "message from {} (hop {next_hop}): {}",
                principal.actor_id,
                truncate_chars(&clean_body, 120)
            ),
            now,
        )?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "mission.message",
            to_mission_id.as_str(),
            &format!("corr={corr} hop={next_hop}"),
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;

        Ok(MissionMessage {
            id: msg_id,
            workspace_id: principal.workspace_id.clone(),
            from_mission_id: effective_from.cloned(),
            to_mission_id: to_mission_id.clone(),
            sender_actor: principal.actor_id.clone(),
            correlation_id: corr,
            hop_depth: next_hop,
            body: clean_body,
            created_at: now,
        })
    }

    pub fn list_mission_messages(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
    ) -> Result<Vec<MissionMessage>, CaptainError> {
        principal.require_scope(Scope::MissionRead)?;
        let conn = self.read_conn();
        let mut stmt = conn
            .prepare_cached(
                "SELECT id, workspace_id, from_mission_id, to_mission_id, sender_actor, correlation_id, hop_depth, body, created_at FROM mission_messages WHERE workspace_id = ?1 AND (to_mission_id = ?2 OR from_mission_id = ?2) ORDER BY created_at ASC LIMIT 200",
            )
            .map_err(map_sql_err)?;
        let rows = stmt
            .query_map(
                params![principal.workspace_id.as_str(), mission_id.as_str()],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, i64>(6)?,
                        r.get::<_, String>(7)?,
                        r.get::<_, i64>(8)?,
                    ))
                },
            )
            .map_err(map_sql_err)?;
        let mut out = Vec::new();
        for row in rows {
            let (id, ws_raw, from_raw, to_raw, sender, corr, hop, body, created) =
                row.map_err(map_sql_err)?;
            let hop_depth = u8::try_from(hop).unwrap_or(u8::MAX);
            out.push(MissionMessage {
                id,
                workspace_id: WorkspaceId::parse(&ws_raw)?,
                from_mission_id: from_raw.as_deref().map(MissionId::parse).transpose()?,
                to_mission_id: MissionId::parse(&to_raw)?,
                sender_actor: sender,
                correlation_id: corr,
                hop_depth,
                body,
                created_at: Timestamp::from_unix_secs(created),
            });
        }
        Ok(out)
    }

    pub fn spawn_worker(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        title: &str,
        prompt: &str,
        provider: ProviderPlan,
    ) -> Result<Worker, CaptainError> {
        self.spawn_worker_nested(
            principal, mission_id, None, None, None, title, prompt, provider,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn spawn_worker_nested(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        parent_worker_id: Option<&WorkerId>,
        name: Option<&str>,
        avatar: Option<&str>,
        title: &str,
        prompt: &str,
        provider: ProviderPlan,
    ) -> Result<Worker, CaptainError> {
        self.spawn_worker_with_profile(
            principal,
            mission_id,
            parent_worker_id,
            name,
            avatar,
            title,
            prompt,
            Some(provider),
            None,
            None,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn spawn_worker_with_profile(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        parent_worker_id: Option<&WorkerId>,
        name: Option<&str>,
        avatar: Option<&str>,
        title: &str,
        prompt: &str,
        provider: Option<ProviderPlan>,
        model: Option<&str>,
        reasoning_effort: Option<ReasoningEffort>,
        account_id: Option<&AccountId>,
    ) -> Result<Worker, CaptainError> {
        self.spawn_worker_with_role(
            principal,
            mission_id,
            parent_worker_id,
            name,
            avatar,
            title,
            WorkerRole::General,
            prompt,
            provider,
            model,
            reasoning_effort,
            account_id,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn spawn_worker_with_role(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        parent_worker_id: Option<&WorkerId>,
        name: Option<&str>,
        avatar: Option<&str>,
        title: &str,
        role: WorkerRole,
        prompt: &str,
        provider: Option<ProviderPlan>,
        model: Option<&str>,
        reasoning_effort: Option<ReasoningEffort>,
        account_id: Option<&AccountId>,
    ) -> Result<Worker, CaptainError> {
        self.spawn_worker_internal(
            principal,
            mission_id,
            parent_worker_id,
            name,
            avatar,
            title,
            role,
            prompt,
            provider,
            model,
            reasoning_effort,
            account_id,
            false,
        )
    }

    /// Spawn a worker using a profile already resolved once by the server's role-routing resolver.
    /// Avoids double-resolution across HTTP/MCP and store layers while honoring operator-owned routing
    /// even when `allow_agent_override` is false.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_worker_with_resolved_profile(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        parent_worker_id: Option<&WorkerId>,
        name: Option<&str>,
        avatar: Option<&str>,
        title: &str,
        role: WorkerRole,
        prompt: &str,
        provider: ProviderPlan,
        model: &str,
        reasoning_effort: ReasoningEffort,
        account_id: Option<&AccountId>,
    ) -> Result<Worker, CaptainError> {
        self.spawn_worker_internal(
            principal,
            mission_id,
            parent_worker_id,
            name,
            avatar,
            title,
            role,
            prompt,
            Some(provider),
            Some(model),
            Some(reasoning_effort),
            account_id,
            true,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_worker_internal(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        parent_worker_id: Option<&WorkerId>,
        name: Option<&str>,
        avatar: Option<&str>,
        title: &str,
        role: WorkerRole,
        prompt: &str,
        provider: Option<ProviderPlan>,
        model: Option<&str>,
        reasoning_effort: Option<ReasoningEffort>,
        account_id: Option<&AccountId>,
        profile_pre_resolved: bool,
    ) -> Result<Worker, CaptainError> {
        principal.require_scope(Scope::WorkerSpawn)?;
        principal.require_mission_access(mission_id)?;
        if parent_worker_id.is_none() {
            principal.require_waterfall_spawn_parent(mission_id, None, &[])?;
        }
        let clean_title = sanitize_user_text("title", title, 160)?;
        let clean_name = match name {
            Some(raw) if !raw.trim().is_empty() => sanitize_user_text("name", raw, 64)?,
            _ => truncate_chars(&clean_title, 40),
        };
        let clean_avatar = match avatar {
            Some(raw) if !raw.trim().is_empty() => validate_avatar_value(raw)?,
            _ => "orb".to_string(),
        };
        let clean_prompt = sanitize_user_text("prompt", prompt, MAX_MESSAGE_BODY_BYTES)?;
        let requested_model = match model {
            Some(raw) if !raw.trim().is_empty() => Some(sanitize_user_text("model", raw, 128)?),
            _ => None,
        };
        let worker_id =
            WorkerId::parse(&format!("w-{}", &Uuid::new_v4().simple().to_string()[..8]))?;
        let rel_worktree = validate_worktree_rel_path(mission_id, &worker_id)?;
        let branch = format!("captain/{}/{}", mission_id.as_str(), worker_id.as_str());
        let now = self.clock.now();
        let shared_dir = self.shared_workspace_dir(mission_id);
        let _ = fs::create_dir_all(&shared_dir);

        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        crate::progress::check_mission_not_paused_tx(&tx, principal, mission_id)?;

        let (eff_provider, eff_model, eff_reasoning) = if profile_pre_resolved {
            let p = provider.unwrap_or(ProviderPlan::Claude);
            let m = requested_model.unwrap_or_else(|| default_model_for(p).id.to_string());
            let spec = lookup_model(p, &m);
            let r = reasoning_effort.unwrap_or(spec.default_effort);
            (p, m, r)
        } else {
            let defaults =
                load_mission_worker_defaults_tx(&tx, &principal.workspace_id, mission_id)?;
            let can_choose_profile = matches!(
                principal.actor_type,
                ActorType::Operator | ActorType::System
            ) || defaults.allow_agent_override;
            let catalog_candidates: Vec<helmroom_core::RoleCandidateModel> =
                helmroom_core::provider::catalog_live_models()
                    .into_iter()
                    .map(|m| helmroom_core::RoleCandidateModel {
                        provider: m.provider,
                        model: m.id,
                        headroom_pct: 80,
                        supported_efforts: m.supported_efforts,
                    })
                    .collect();
            let routed = if !can_choose_profile || (provider.is_none() && requested_model.is_none())
            {
                crate::progress::resolve_role_routing_on_conn(
                    &tx,
                    &principal.workspace_id,
                    mission_id,
                    role,
                    parent_worker_id,
                    &catalog_candidates,
                )?
            } else {
                None
            };
            let base_provider = routed
                .as_ref()
                .map_or(defaults.default_provider, |d| d.provider);
            let base_model = routed
                .as_ref()
                .map_or(defaults.default_model.as_str(), |d| d.model.as_str());
            let base_reasoning = routed
                .as_ref()
                .map_or(defaults.default_reasoning, |d| d.reasoning_effort);
            if can_choose_profile {
                let p = provider.unwrap_or(base_provider);
                let m = match requested_model {
                    Some(ref chosen) => chosen.clone(),
                    None if provider.is_none() || p == base_provider => base_model.to_string(),
                    None => default_model_for(p).id.to_string(),
                };
                let spec = lookup_model(p, &m);
                let r = reasoning_effort.unwrap_or_else(|| {
                    if provider.is_none() && requested_model.is_none() {
                        base_reasoning
                    } else {
                        spec.default_effort
                    }
                });
                (p, m, r)
            } else {
                (base_provider, base_model.to_string(), base_reasoning)
            }
        };
        let eff_spec = lookup_model(eff_provider, &eff_model);

        let mission_row: Option<(String, String)> = tx
            .query_row(
                "SELECT repo_path, status FROM missions WHERE workspace_id = ?1 AND id = ?2",
                params![principal.workspace_id.as_str(), mission_id.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(map_sql_err)?;
        let Some((repo_path, status_str)) = mission_row else {
            return Err(CaptainError::new(
                ErrorCode::NotFound,
                format!("Captain '{}' not found.", mission_id.as_str()),
                "Create a Captain first with `helmroom mission create`.",
            ));
        };
        if MissionStatus::parse(&status_str)? != MissionStatus::Active {
            return Err(CaptainError::new(
                ErrorCode::Conflict,
                "Cannot spawn a worker under an archived or completed Captain.",
                "Start a new active Captain.",
            ));
        }

        let depth: u32 = if let Some(parent_id) = parent_worker_id {
            let sql_all = format!(
                "SELECT {WORKER_SELECT_COLS} FROM workers WHERE workspace_id = ?1 AND mission_id = ?2"
            );
            let mut stmt = tx.prepare(&sql_all).map_err(map_sql_err)?;
            let mut by_id: BTreeMap<WorkerId, Worker> = BTreeMap::new();
            let rows = stmt
                .query_map(
                    params![principal.workspace_id.as_str(), mission_id.as_str()],
                    map_worker_row,
                )
                .map_err(map_sql_err)?;
            for r in rows {
                let w = r.map_err(map_sql_err)??;
                by_id.insert(w.id.clone(), w);
            }
            drop(stmt);

            let Some(parent_worker) = by_id.get(parent_id) else {
                return Err(CaptainError::new(
                    ErrorCode::NotFound,
                    format!(
                        "Parent crewmate '{}' not found in mission '{}'.",
                        parent_id.as_str(),
                        mission_id.as_str()
                    ),
                    "Pass a valid parent crewmate ID belonging to the same Captain.",
                ));
            };
            if parent_worker.state.is_terminal() {
                return Err(CaptainError::new(
                    ErrorCode::Conflict,
                    format!(
                        "Cannot spawn a crewmate under '{}' because it is '{}'.",
                        parent_worker.name,
                        parent_worker.state.as_str()
                    ),
                    "Choose an active crewmate or omit --parent to spawn under the Captain.",
                ));
            }
            let mut parent_ancestors = Vec::new();
            let mut seen_anc = BTreeSet::new();
            let mut cur_p = parent_worker.parent_worker_id.clone();
            while let Some(anc_id) = cur_p {
                if !seen_anc.insert(anc_id.clone()) {
                    break;
                }
                parent_ancestors.push(anc_id.clone());
                cur_p = by_id.get(&anc_id).and_then(|w| w.parent_worker_id.clone());
            }
            principal.require_waterfall_spawn_parent(
                mission_id,
                Some(parent_id),
                &parent_ancestors,
            )?;
            parent_worker.depth.max(1).saturating_add(1)
        } else {
            1
        };

        let full_worktree = if repo_path.is_empty() {
            shared_dir.display().to_string()
        } else {
            format!("{}/{}", repo_path.trim_end_matches('/'), rel_worktree)
        };

        tx.execute(
            // why: a crewmate starts in the sandbox its parent crewmate was put into, so one that was moved into a VM cannot spawn its way back out
            "INSERT INTO workers (id, workspace_id, mission_id, parent_worker_id, account_id, depth, name, avatar, title, role, prompt, provider, model, reasoning_effort, branch, worktree_path, state, last_summary, created_at, updated_at, sandbox_profile_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, 'queued', 'ready in chatroom', ?17, ?17, (SELECT sandbox_profile_id FROM workers WHERE workspace_id = ?2 AND id = ?4))",
            params![
                worker_id.as_str(),
                principal.workspace_id.as_str(),
                mission_id.as_str(),
                parent_worker_id.map(WorkerId::as_str),
                account_id.map(AccountId::as_str),
                i64::from(depth),
                clean_name,
                clean_avatar,
                clean_title,
                role.as_str(),
                clean_prompt,
                eff_provider.id(),
                eff_model,
                eff_reasoning.as_str(),
                branch,
                full_worktree,
                now.unix_secs(),
            ],
        )
        .map_err(map_sql_err)?;
        tx.execute(
            "UPDATE missions SET updated_at = ?1 WHERE workspace_id = ?2 AND id = ?3",
            params![
                now.unix_secs(),
                principal.workspace_id.as_str(),
                mission_id.as_str()
            ],
        )
        .map_err(map_sql_err)?;
        insert_event_tx(
            &tx,
            &principal.workspace_id,
            Some(mission_id),
            Some(&worker_id),
            principal.actor_type,
            &principal.actor_id,
            "worker.spawned",
            &format!(
                "spawned {} (depth {}) on {} / {}",
                clean_name,
                depth,
                eff_provider.display_name(),
                eff_model
            ),
            now,
        )?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "worker.spawn",
            worker_id.as_str(),
            &format!(
                "mission={} parent={} depth={} provider={} model={} reasoning={}",
                mission_id.as_str(),
                parent_worker_id.map_or("captain", WorkerId::as_str),
                depth,
                eff_provider.id(),
                eff_model,
                eff_reasoning.as_str()
            ),
            now,
        )?;
        let inherited_sandbox: Option<String> = tx
            .query_row(
                "SELECT sandbox_profile_id FROM workers WHERE workspace_id = ?1 AND id = ?2",
                params![principal.workspace_id.as_str(), worker_id.as_str()],
                |r| r.get(0),
            )
            .map_err(map_sql_err)?;
        tx.commit().map_err(map_sql_err)?;

        Ok(Worker {
            id: worker_id,
            workspace_id: principal.workspace_id.clone(),
            mission_id: mission_id.clone(),
            parent_worker_id: parent_worker_id.cloned(),
            account_id: account_id.cloned(),
            depth,
            name: clean_name,
            avatar: clean_avatar,
            title: clean_title,
            role,
            prompt: clean_prompt,
            provider: eff_provider,
            model: eff_model,
            reasoning_effort: eff_reasoning,
            usage: TokenUsage {
                context_limit: eff_spec.context_window,
                ..TokenUsage::default()
            },
            branch,
            worktree_path: full_worktree,
            session_id: None,
            briefing_version: 0,
            cache_ttl_secs: None,
            cache_touched_at: None,
            last_turn_cache_read_tokens: 0,
            last_turn_cache_write_tokens: 0,
            last_turn_input_tokens: 0,
            state: WorkerState::Queued,
            files_changed: 0,
            lines_added: 0,
            lines_removed: 0,
            touched_files: Vec::new(),
            overlap_with: Vec::new(),
            last_summary: "ready in chatroom".to_string(),
            created_at: now,
            updated_at: now,
            sandbox_profile_id: parse_stored_sandbox_profile_id(inherited_sandbox.as_deref()),
        })
    }

    const MAX_WORKERS_LIST: usize = 10_000;

    pub fn list_workers(
        &self,
        principal: &Principal,
        mission_id: Option<&MissionId>,
    ) -> Result<Vec<Worker>, CaptainError> {
        self.list_workers_with_limit(
            principal,
            mission_id,
            Self::MAX_WORKERS_LIST,
            WORKER_SELECT_COLS,
        )
    }

    /// Like `list_workers`, with `prompt` and `touched_files` left empty and `last_summary` cut to 240 characters.
    pub fn list_workers_lite(
        &self,
        principal: &Principal,
        mission_id: Option<&MissionId>,
    ) -> Result<Vec<Worker>, CaptainError> {
        self.list_workers_with_limit(
            principal,
            mission_id,
            Self::MAX_WORKERS_LIST,
            WORKER_LITE_SELECT_COLS,
        )
    }

    /// Fetch only the selected finished rows. Sorting just their IDs avoids
    /// decoding long summaries, paths and telemetry for the rest of the crew.
    pub fn list_workers_lite_limited(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        finished_limit: usize,
    ) -> Result<Vec<Worker>, CaptainError> {
        principal.require_scope(Scope::WorkerRead)?;
        static SQL: LazyLock<String> = LazyLock::new(|| {
            format!(
                "SELECT {WORKER_LITE_SELECT_COLS} FROM workers
                 WHERE workspace_id = ?1 AND mission_id = ?2 AND (
                   state NOT IN ('merged','aborted','failed') OR id IN (
                     SELECT id FROM workers WHERE workspace_id = ?1 AND mission_id = ?2
                       AND state IN ('merged','aborted','failed')
                     ORDER BY updated_at DESC, id ASC LIMIT ?3
                   )
                 )"
            )
        });
        let limit = i64::try_from(finished_limit).unwrap_or(i64::MAX);
        let mut workers = Vec::new();
        {
            let conn = self.read_conn();
            let mut stmt = conn.prepare_cached(&SQL).map_err(map_sql_err)?;
            let rows = stmt
                .query_map(
                    params![principal.workspace_id.as_str(), mission_id.as_str(), limit],
                    map_worker_row,
                )
                .map_err(map_sql_err)?;
            for worker in rows {
                workers.push(worker.map_err(map_sql_err)??);
            }
        }
        order_listed_workers(&mut workers, Self::MAX_WORKERS_LIST);
        Ok(workers)
    }

    fn list_workers_with_limit(
        &self,
        principal: &Principal,
        mission_id: Option<&MissionId>,
        limit: usize,
        select_cols: &str,
    ) -> Result<Vec<Worker>, CaptainError> {
        principal.require_scope(Scope::WorkerRead)?;
        let ws = principal.workspace_id.as_str();
        static QUERIES: LazyLock<[[String; 2]; 2]> = LazyLock::new(|| {
            [WORKER_SELECT_COLS, WORKER_LITE_SELECT_COLS].map(|cols| {
                ["", " AND mission_id = ?2"].map(|filter| {
                    format!("SELECT {cols} FROM workers WHERE workspace_id = ?1{filter}")
                })
            })
        });
        let sql = &QUERIES[usize::from(select_cols == WORKER_LITE_SELECT_COLS)]
            [usize::from(mission_id.is_some())];
        let mut out = Vec::new();
        {
            let conn = self.read_conn();
            let mut stmt = conn.prepare_cached(sql).map_err(map_sql_err)?;
            let args = [Some(ws), mission_id.map(MissionId::as_str)];
            let rows = stmt
                .query_map(params_from_iter(args.into_iter().flatten()), map_worker_row)
                .map_err(map_sql_err)?;
            for row in rows {
                out.push(row.map_err(map_sql_err)??);
            }
        }
        // why: ordering here costs microseconds, where SQLite sorted every wide worker row twice on each poll
        order_listed_workers(&mut out, limit);
        Ok(out)
    }

    /// Counts the Captain's own running or queued workers, excluding grandchildren.
    pub fn active_direct_workers(
        &self,
        workspace: &WorkspaceId,
        mission: &MissionId,
    ) -> Result<usize, CaptainError> {
        self.read_conn()
            .prepare_cached(
                "SELECT COUNT(*) FROM workers WHERE workspace_id=?1 AND mission_id=?2
             AND parent_worker_id IS NULL AND state IN ('queued','running')",
            )
            .map_err(map_sql_err)?
            .query_row(params![workspace.as_str(), mission.as_str()], |row| {
                row.get::<_, i64>(0)
            })
            .map(|n| usize::try_from(n).unwrap_or(usize::MAX))
            .map_err(map_sql_err)
    }

    /// Live turns can still be busy after a durable state transition. Match only
    /// those IDs against current parentage, in the same snapshot as the count.
    pub fn has_busy_direct_worker(
        &self,
        workspace: &WorkspaceId,
        mission: &MissionId,
        live: &[String],
    ) -> Result<bool, CaptainError> {
        if live.is_empty() {
            return self
                .active_direct_workers(workspace, mission)
                .map(|count| count != 0);
        }
        let conn = self.read_conn();
        let mut stmt = conn
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM workers WHERE workspace_id=?1 AND mission_id=?2
             AND parent_worker_id IS NULL AND state IN ('queued','running'))
             OR EXISTS(SELECT 1 FROM workers WHERE workspace_id=?1 AND mission_id=?2
             AND parent_worker_id IS NULL AND id IN (SELECT value FROM json_each(?3)))",
            )
            .map_err(map_sql_err)?;
        let ids = serde_json::to_string(live).map_err(|_| {
            CaptainError::new(
                ErrorCode::Internal,
                "Unable to check worker activity.",
                "Retry shortly.",
            )
        })?;
        stmt.query_row(params![workspace.as_str(), mission.as_str(), ids], |r| {
            r.get(0)
        })
        .map_err(map_sql_err)
    }

    /// One narrow snapshot across workspaces. Missing owners are distinct from a read error.
    pub fn unowned_runs(&self) -> Result<Vec<(MissionId, Option<WorkerId>)>, CaptainError> {
        let conn = self.read_conn();
        let mut stmt = conn.prepare_cached(
            "SELECT DISTINCT r.mission_id, r.worker_id FROM agent_runs r
             LEFT JOIN missions m ON m.workspace_id=r.workspace_id AND m.id=r.mission_id
             LEFT JOIN workers w ON w.workspace_id=r.workspace_id AND w.mission_id=r.mission_id AND w.id=r.worker_id
             WHERE r.status IN ('running','queued') AND
             (m.id IS NULL OR m.status <> 'active' OR
             (r.worker_id IS NOT NULL AND (w.id IS NULL OR w.state IN ('merged','aborted','failed'))))"
        ).map_err(map_sql_err)?;
        let mut rows = stmt.query([]).map_err(map_sql_err)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(map_sql_err)? {
            let mid: String = row.get(0).map_err(map_sql_err)?;
            let wid: Option<String> = row.get(1).map_err(map_sql_err)?;
            out.push((
                MissionId::parse(&mid)?,
                wid.as_deref().map(WorkerId::parse).transpose()?,
            ));
        }
        Ok(out)
    }

    /// Only a candidate that isn't tracked by the supervisor needs a full row.
    pub fn inflight_worker_ids(
        &self,
        updated_through: i64,
    ) -> Result<Vec<(WorkspaceId, WorkerId)>, CaptainError> {
        let conn = self.read_conn();
        let mut stmt = conn
            .prepare_cached(
                "SELECT workspace_id, id FROM workers WHERE state IN ('queued','running')
             AND updated_at <= ?1 ORDER BY updated_at",
            )
            .map_err(map_sql_err)?;
        let mut rows = stmt.query([updated_through]).map_err(map_sql_err)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(map_sql_err)? {
            let ws: String = row.get(0).map_err(map_sql_err)?;
            let id: String = row.get(1).map_err(map_sql_err)?;
            out.push((WorkspaceId::parse(&ws)?, WorkerId::parse(&id)?));
        }
        Ok(out)
    }

    pub fn list_inflight_workers_all_workspaces(&self) -> Result<Vec<Worker>, CaptainError> {
        let conn = self.read_conn();
        let sql = format!(
            "SELECT {WORKER_SELECT_COLS} FROM workers WHERE state IN ('running', 'queued') ORDER BY updated_at ASC LIMIT 1000"
        );
        let mut stmt = conn.prepare(&sql).map_err(map_sql_err)?;
        let rows = stmt.query_map([], map_worker_row).map_err(map_sql_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(map_sql_err)??);
        }
        Ok(out)
    }

    pub fn get_worker(
        &self,
        principal: &Principal,
        worker_id: &WorkerId,
    ) -> Result<Worker, CaptainError> {
        self.worker_by_id(principal, worker_id, false)
    }

    pub fn get_worker_lite(
        &self,
        principal: &Principal,
        worker_id: &WorkerId,
    ) -> Result<Worker, CaptainError> {
        self.worker_by_id(principal, worker_id, true)
    }

    fn worker_by_id(
        &self,
        principal: &Principal,
        worker_id: &WorkerId,
        lite: bool,
    ) -> Result<Worker, CaptainError> {
        principal.require_scope(Scope::WorkerRead)?;
        let conn = self.read_conn();
        static SQL: LazyLock<[String; 2]> = LazyLock::new(|| {
            [WORKER_SELECT_COLS, WORKER_LITE_SELECT_COLS].map(|cols| {
                format!("SELECT {cols} FROM workers WHERE workspace_id = ?1 AND id = ?2")
            })
        });
        conn.prepare_cached(&SQL[usize::from(lite)])
            .map_err(map_sql_err)?
            .query_row(
                params![principal.workspace_id.as_str(), worker_id.as_str()],
                map_worker_row,
            )
            .optional()
            .map_err(map_sql_err)?
            .transpose()?
            .ok_or_else(|| {
                CaptainError::new(
                    ErrorCode::NotFound,
                    format!("Worker '{}' not found.", worker_id.as_str()),
                    "Run `captain worker list` to see active workers.",
                )
            })
    }

    pub fn update_worker_profile(
        &self,
        principal: &Principal,
        worker_id: &WorkerId,
        provider: ProviderPlan,
        model: &str,
        reasoning: ReasoningEffort,
        account_id: Option<&AccountId>,
    ) -> Result<Worker, CaptainError> {
        let clean_model = if model.trim().is_empty() {
            default_model_for(provider).id.to_string()
        } else {
            sanitize_user_text("model", model, 128)?
        };
        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        let worker_meta: Option<(String, String, Option<String>)> = tx
            .query_row(
                "SELECT mission_id, provider, account_id FROM workers WHERE workspace_id = ?1 AND id = ?2",
                params![principal.workspace_id.as_str(), worker_id.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(map_sql_err)?;
        let Some((mid_s, prev_provider, prev_account_id)) = worker_meta else {
            return Err(CaptainError::new(
                ErrorCode::NotFound,
                format!("Worker '{}' not found.", worker_id.as_str()),
                "Run `captain worker list` to see active workers.",
            ));
        };
        let mission_id = MissionId::parse(&mid_s)?;
        if principal.actor_type != ActorType::Operator && principal.actor_type != ActorType::System
        {
            principal.require_mission_access(&mission_id)?;
            let defaults =
                load_mission_worker_defaults_tx(&tx, &principal.workspace_id, &mission_id)?;
            if !defaults.allow_agent_override {
                return Err(CaptainError::new(
                    ErrorCode::Forbidden,
                    "Agent model overrides are disabled in workspace settings.",
                    "Ask an operator to enable autonomous agent model selection in Settings.",
                ));
            }
        }
        let next_account_str = account_id.map(AccountId::as_str);
        let reset_session =
            prev_provider != provider.id() || prev_account_id.as_deref() != next_account_str;
        if reset_session {
            tx.execute(
                "UPDATE workers SET provider = ?1, model = ?2, reasoning_effort = ?3, account_id = ?4, session_id = NULL, cache_ttl_secs = NULL, cache_touched_at = NULL, last_turn_cache_read_tokens = 0, last_turn_cache_write_tokens = 0, last_turn_input_tokens = 0, briefing_version = 0, input_tokens = 0, output_tokens = 0, reasoning_tokens = 0, cache_read_tokens = 0, cache_write_tokens = 0, context_tokens = 0, estimated_cost_micros = 0, updated_at = ?5 WHERE workspace_id = ?6 AND id = ?7",
                params![
                    provider.id(),
                    clean_model,
                    reasoning.as_str(),
                    next_account_str,
                    now.unix_secs(),
                    principal.workspace_id.as_str(),
                    worker_id.as_str(),
                ],
            )
            .map_err(map_sql_err)?;
        } else {
            tx.execute(
                "UPDATE workers SET cache_ttl_secs = CASE WHEN model <> ?2 THEN NULL ELSE cache_ttl_secs END, cache_touched_at = CASE WHEN model <> ?2 THEN NULL ELSE cache_touched_at END, last_turn_cache_read_tokens = CASE WHEN model <> ?2 THEN 0 ELSE last_turn_cache_read_tokens END, last_turn_cache_write_tokens = CASE WHEN model <> ?2 THEN 0 ELSE last_turn_cache_write_tokens END, last_turn_input_tokens = CASE WHEN model <> ?2 THEN 0 ELSE last_turn_input_tokens END, provider = ?1, model = ?2, reasoning_effort = ?3, account_id = ?4, updated_at = ?5 WHERE workspace_id = ?6 AND id = ?7",
                params![
                    provider.id(),
                    clean_model,
                    reasoning.as_str(),
                    next_account_str,
                    now.unix_secs(),
                    principal.workspace_id.as_str(),
                    worker_id.as_str(),
                ],
            )
            .map_err(map_sql_err)?;
        }
        insert_event_tx(
            &tx,
            &principal.workspace_id,
            Some(&mission_id),
            Some(worker_id),
            principal.actor_type,
            &principal.actor_id,
            "worker.profile_updated",
            &format!(
                "switched to {} / {} (reasoning: {})",
                provider.display_name(),
                clean_model,
                reasoning.as_str()
            ),
            now,
        )?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "worker.profile_update",
            worker_id.as_str(),
            &format!("{} {} {}", provider.id(), clean_model, reasoning.as_str()),
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;
        drop(conn);
        self.get_worker(principal, worker_id)
    }

    pub fn get_worker_defaults(
        &self,
        workspace_id: &WorkspaceId,
    ) -> Result<WorkerDefaults, CaptainError> {
        let mut conn = self.read_conn();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Deferred)
            .map_err(map_sql_err)?;
        load_worker_defaults_tx(&tx, workspace_id)
    }

    pub fn get_mission_worker_defaults(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
    ) -> Result<WorkerDefaults, CaptainError> {
        let mut conn = self.read_conn();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Deferred)
            .map_err(map_sql_err)?;
        load_mission_worker_defaults_tx(&tx, workspace_id, mission_id)
    }

    pub fn set_worker_defaults(
        &self,
        principal: &Principal,
        req: &UpdateWorkerDefaultsRequest,
    ) -> Result<WorkerDefaults, CaptainError> {
        if principal.actor_type != ActorType::System {
            principal.require_scope(Scope::AdminTokens)?;
        }
        let clean_model = if req.default_model.trim().is_empty() {
            default_model_for(req.default_provider).id.to_string()
        } else {
            sanitize_user_text("default_model", &req.default_model, 128)?
        };
        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        let existing_defaults = load_worker_defaults_tx(&tx, &principal.workspace_id)?;
        let max_concurrent = helmroom_core::types::normalize_max_concurrent_workers(
            req.max_concurrent_workers
                .unwrap_or(existing_defaults.max_concurrent_workers),
        );
        tx.execute(
            "INSERT INTO workspace_settings (workspace_id, default_provider, default_model, default_reasoning, allow_agent_override, max_concurrent_workers, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) ON CONFLICT(workspace_id) DO UPDATE SET default_provider = excluded.default_provider, default_model = excluded.default_model, default_reasoning = excluded.default_reasoning, allow_agent_override = excluded.allow_agent_override, max_concurrent_workers = excluded.max_concurrent_workers, updated_at = excluded.updated_at",
            params![
                principal.workspace_id.as_str(),
                req.default_provider.id(),
                clean_model,
                req.default_reasoning.as_str(),
                i64::from(req.allow_agent_override),
                i64::from(max_concurrent),
                now.unix_secs(),
            ],
        )
        .map_err(map_sql_err)?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "settings.worker_defaults",
            principal.workspace_id.as_str(),
            &format!(
                "provider={} model={} reasoning={} allow_override={} max_concurrent={}",
                req.default_provider.id(),
                clean_model,
                req.default_reasoning.as_str(),
                req.allow_agent_override,
                max_concurrent
            ),
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;
        Ok(WorkerDefaults {
            workspace_id: principal.workspace_id.clone(),
            default_provider: req.default_provider,
            default_model: clean_model,
            default_reasoning: req.default_reasoning,
            allow_agent_override: req.allow_agent_override,
            max_concurrent_workers: max_concurrent,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_node_usage(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
        worker_id: Option<&WorkerId>,
        delta_in: u64,
        delta_out: u64,
        delta_reasoning: u64,
        delta_cache_read: u64,
        delta_cache_write: u64,
        latest_context_tokens: Option<u64>,
    ) -> Result<TokenUsage, CaptainError> {
        let now = self.clock.now().unix_secs();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        let (prov_raw, model_raw, cur_in, cur_out, cur_reas, cur_cr, cur_cw, cur_ctx, cur_cost): (
            String,
            String,
            i64,
            i64,
            i64,
            i64,
            i64,
            i64,
            i64,
        ) = if let Some(wid) = worker_id {
            tx.query_row(
                "SELECT provider, model, input_tokens, output_tokens, reasoning_tokens, cache_read_tokens, cache_write_tokens, context_tokens, estimated_cost_micros FROM workers WHERE workspace_id = ?1 AND id = ?2",
                params![workspace_id.as_str(), wid.as_str()],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                        r.get(8)?,
                    ))
                },
            )
            .map_err(map_sql_err)?
        } else {
            tx.query_row(
                "SELECT captain_provider, captain_model, input_tokens, output_tokens, reasoning_tokens, cache_read_tokens, cache_write_tokens, context_tokens, estimated_cost_micros FROM missions WHERE workspace_id = ?1 AND id = ?2",
                params![workspace_id.as_str(), mission_id.as_str()],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                        r.get(8)?,
                    ))
                },
            )
            .map_err(map_sql_err)?
        };
        let plan = ProviderPlan::parse(&prov_raw)?;
        let eff_model = if model_raw.trim().is_empty() {
            default_model_for(plan).id.to_string()
        } else {
            model_raw
        };
        let delta_cost = estimate_cost_micros(
            plan,
            &eff_model,
            delta_in,
            delta_out,
            delta_reasoning,
            delta_cache_read,
            delta_cache_write,
        );
        let new_in = u64::try_from(cur_in.max(0))
            .unwrap_or(0)
            .saturating_add(delta_in);
        let new_out = u64::try_from(cur_out.max(0))
            .unwrap_or(0)
            .saturating_add(delta_out);
        let new_reas = u64::try_from(cur_reas.max(0))
            .unwrap_or(0)
            .saturating_add(delta_reasoning);
        let new_cr = u64::try_from(cur_cr.max(0))
            .unwrap_or(0)
            .saturating_add(delta_cache_read);
        let new_cw = u64::try_from(cur_cw.max(0))
            .unwrap_or(0)
            .saturating_add(delta_cache_write);
        let new_ctx = match latest_context_tokens {
            Some(c) if c > 0 => c,
            _ => u64::try_from(cur_ctx.max(0)).unwrap_or(0),
        };
        let new_cost = u64::try_from(cur_cost.max(0))
            .unwrap_or(0)
            .saturating_add(delta_cost);
        if let Some(wid) = worker_id {
            tx.execute(
                "UPDATE workers SET input_tokens = ?1, output_tokens = ?2, reasoning_tokens = ?3, cache_read_tokens = ?4, cache_write_tokens = ?5, context_tokens = ?6, estimated_cost_micros = ?7, updated_at = ?8 WHERE workspace_id = ?9 AND id = ?10",
                params![
                    i64::try_from(new_in).unwrap_or(i64::MAX),
                    i64::try_from(new_out).unwrap_or(i64::MAX),
                    i64::try_from(new_reas).unwrap_or(i64::MAX),
                    i64::try_from(new_cr).unwrap_or(i64::MAX),
                    i64::try_from(new_cw).unwrap_or(i64::MAX),
                    i64::try_from(new_ctx).unwrap_or(i64::MAX),
                    i64::try_from(new_cost).unwrap_or(i64::MAX),
                    now,
                    workspace_id.as_str(),
                    wid.as_str(),
                ],
            )
            .map_err(map_sql_err)?;
        } else {
            tx.execute(
                "UPDATE missions SET input_tokens = ?1, output_tokens = ?2, reasoning_tokens = ?3, cache_read_tokens = ?4, cache_write_tokens = ?5, context_tokens = ?6, estimated_cost_micros = ?7, updated_at = ?8 WHERE workspace_id = ?9 AND id = ?10",
                params![
                    i64::try_from(new_in).unwrap_or(i64::MAX),
                    i64::try_from(new_out).unwrap_or(i64::MAX),
                    i64::try_from(new_reas).unwrap_or(i64::MAX),
                    i64::try_from(new_cr).unwrap_or(i64::MAX),
                    i64::try_from(new_cw).unwrap_or(i64::MAX),
                    i64::try_from(new_ctx).unwrap_or(i64::MAX),
                    i64::try_from(new_cost).unwrap_or(i64::MAX),
                    now,
                    workspace_id.as_str(),
                    mission_id.as_str(),
                ],
            )
            .map_err(map_sql_err)?;
        }
        tx.commit().map_err(map_sql_err)?;
        Ok(TokenUsage {
            input_tokens: new_in,
            output_tokens: new_out,
            reasoning_tokens: new_reas,
            cache_read_tokens: new_cr,
            cache_write_tokens: new_cw,
            context_tokens: new_ctx,
            context_limit: lookup_model(plan, &eff_model).context_window,
            estimated_cost_micros: new_cost,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_node_usage_cumulative_snapshot(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
        worker_id: Option<&WorkerId>,
        snap_in: u64,
        snap_out: u64,
        snap_reasoning: u64,
        snap_cache_read: u64,
        snap_cache_write: u64,
        latest_context_tokens: Option<u64>,
        authoritative_reasoning: bool,
    ) -> Result<TokenUsage, CaptainError> {
        let now = self.clock.now().unix_secs();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        let (prov_raw, model_raw, cur_reas, cur_ctx): (String, String, i64, i64) = if let Some(
            wid,
        ) = worker_id
        {
            tx.query_row(
                    "SELECT provider, model, reasoning_tokens, context_tokens FROM workers WHERE workspace_id = ?1 AND id = ?2",
                    params![workspace_id.as_str(), wid.as_str()],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .map_err(map_sql_err)?
        } else {
            tx.query_row(
                    "SELECT captain_provider, captain_model, reasoning_tokens, context_tokens FROM missions WHERE workspace_id = ?1 AND id = ?2",
                    params![workspace_id.as_str(), mission_id.as_str()],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .map_err(map_sql_err)?
        };
        let plan = ProviderPlan::parse(&prov_raw)?;
        let eff_model = if model_raw.trim().is_empty() {
            default_model_for(plan).id.to_string()
        } else {
            model_raw
        };
        let cur_reas_u64 = u64::try_from(cur_reas.max(0)).unwrap_or(0);
        let new_reas = if authoritative_reasoning {
            snap_reasoning
        } else {
            cur_reas_u64.max(snap_reasoning)
        };
        let new_ctx = match latest_context_tokens {
            Some(c) if c > 0 => c,
            _ => u64::try_from(cur_ctx.max(0)).unwrap_or(0),
        };
        // why: Codex reports cumulative thread totals on every resumed turn, so replacing the active session counters directly avoids quadratic double-counting and self-heals previously inflated rows
        let new_cost = estimate_cost_micros(
            plan,
            &eff_model,
            snap_in,
            snap_out,
            new_reas,
            snap_cache_read,
            snap_cache_write,
        );
        if let Some(wid) = worker_id {
            tx.execute(
                "UPDATE workers SET input_tokens = ?1, output_tokens = ?2, reasoning_tokens = ?3, cache_read_tokens = ?4, cache_write_tokens = ?5, context_tokens = ?6, estimated_cost_micros = ?7, updated_at = ?8 WHERE workspace_id = ?9 AND id = ?10",
                params![
                    i64::try_from(snap_in).unwrap_or(i64::MAX),
                    i64::try_from(snap_out).unwrap_or(i64::MAX),
                    i64::try_from(new_reas).unwrap_or(i64::MAX),
                    i64::try_from(snap_cache_read).unwrap_or(i64::MAX),
                    i64::try_from(snap_cache_write).unwrap_or(i64::MAX),
                    i64::try_from(new_ctx).unwrap_or(i64::MAX),
                    i64::try_from(new_cost).unwrap_or(i64::MAX),
                    now,
                    workspace_id.as_str(),
                    wid.as_str(),
                ],
            )
            .map_err(map_sql_err)?;
        } else {
            tx.execute(
                "UPDATE missions SET input_tokens = ?1, output_tokens = ?2, reasoning_tokens = ?3, cache_read_tokens = ?4, cache_write_tokens = ?5, context_tokens = ?6, estimated_cost_micros = ?7, updated_at = ?8 WHERE workspace_id = ?9 AND id = ?10",
                params![
                    i64::try_from(snap_in).unwrap_or(i64::MAX),
                    i64::try_from(snap_out).unwrap_or(i64::MAX),
                    i64::try_from(new_reas).unwrap_or(i64::MAX),
                    i64::try_from(snap_cache_read).unwrap_or(i64::MAX),
                    i64::try_from(snap_cache_write).unwrap_or(i64::MAX),
                    i64::try_from(new_ctx).unwrap_or(i64::MAX),
                    i64::try_from(new_cost).unwrap_or(i64::MAX),
                    now,
                    workspace_id.as_str(),
                    mission_id.as_str(),
                ],
            )
            .map_err(map_sql_err)?;
        }
        tx.commit().map_err(map_sql_err)?;
        Ok(TokenUsage {
            input_tokens: snap_in,
            output_tokens: snap_out,
            reasoning_tokens: new_reas,
            cache_read_tokens: snap_cache_read,
            cache_write_tokens: snap_cache_write,
            context_tokens: new_ctx,
            context_limit: lookup_model(plan, &eff_model).context_window,
            estimated_cost_micros: new_cost,
        })
    }

    /// Stores the prompt cache activity of one finished turn for a Captain, or for `worker_id` when given.
    ///
    /// `turn.touched_at` is ignored; the store clock is used. Nothing is written when the node has moved to
    /// another provider or model since the turn started.
    pub fn record_node_cache_turn(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
        worker_id: Option<&WorkerId>,
        plan: ProviderPlan,
        model: &str,
        turn: PromptCacheTelemetry,
    ) -> Result<(), CaptainError> {
        let (table, provider_col, model_col, node_id) = match worker_id {
            Some(wid) => ("workers", "provider", "model", wid.as_str()),
            None => (
                "missions",
                "captain_provider",
                "captain_model",
                mission_id.as_str(),
            ),
        };
        // why: a Claude turn that only read the cache reports no lifetime, but the read refreshed the entry an earlier turn already verified
        let sql = format!(
            "UPDATE {table} SET \
                cache_ttl_secs = CASE \
                    WHEN {provider_col} <> ?1 THEN NULL \
                    WHEN ?2 IS NOT NULL THEN ?2 \
                    WHEN ?4 > 0 THEN cache_ttl_secs \
                    ELSE NULL END, \
                cache_touched_at = ?3, \
                last_turn_cache_read_tokens = ?4, \
                last_turn_cache_write_tokens = ?5, \
                last_turn_input_tokens = ?6 \
             WHERE workspace_id = ?7 AND id = ?8 AND {provider_col} = ?9 AND {model_col} IN (?10, '')"
        );
        let conn = self.conn.lock();
        conn.execute(
            &sql,
            params![
                ProviderPlan::Claude.id(),
                turn.ttl_secs,
                self.clock.now().unix_secs(),
                i64::try_from(turn.read_tokens).unwrap_or(i64::MAX),
                i64::try_from(turn.write_tokens).unwrap_or(i64::MAX),
                i64::try_from(turn.input_tokens).unwrap_or(i64::MAX),
                workspace_id.as_str(),
                node_id,
                plan.id(),
                model,
            ],
        )
        .map_err(map_sql_err)?;
        Ok(())
    }

    /// Reads only the prompt cache columns, for status updates that do not need the whole row.
    pub fn get_node_cache_telemetry(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
        worker_id: Option<&WorkerId>,
    ) -> Result<PromptCacheTelemetry, CaptainError> {
        const WORKER: &str = "SELECT cache_ttl_secs, cache_touched_at, last_turn_cache_read_tokens, last_turn_cache_write_tokens, last_turn_input_tokens FROM workers WHERE workspace_id = ?1 AND id = ?2";
        const CAPTAIN: &str = "SELECT cache_ttl_secs, cache_touched_at, last_turn_cache_read_tokens, last_turn_cache_write_tokens, last_turn_input_tokens FROM missions WHERE workspace_id = ?1 AND id = ?2";
        let (sql, node_id) = match worker_id {
            Some(wid) => (WORKER, wid.as_str()),
            None => (CAPTAIN, mission_id.as_str()),
        };
        let conn = self.read_conn();
        conn.prepare_cached(sql)
            .map_err(map_sql_err)?
            .query_row(params![workspace_id.as_str(), node_id], |r| {
                read_cache_telemetry(r, 0)
            })
            .optional()
            .map(Option::unwrap_or_default)
            .map_err(map_sql_err)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn reset_node_context_and_checkpoint(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
        worker_id: Option<&WorkerId>,
        checkpoint_label: &str,
        summary_body: &str,
        estimated_context_tokens: u64,
        event_kind: &str,
    ) -> Result<ChatMessage, CaptainError> {
        let now = self.clock.now();
        let msg_id = format!("chat-{}", &Uuid::new_v4().simple().to_string()[..10]);
        let clean_label = sanitize_user_text("checkpoint_label", checkpoint_label, 80)?;
        let clean_body = sanitize_user_text("body", summary_body, MAX_MESSAGE_BODY_BYTES)?;
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        if let Some(wid) = worker_id {
            tx.execute(
                "UPDATE workers SET session_id = NULL, cache_ttl_secs = NULL, cache_touched_at = NULL, last_turn_cache_read_tokens = 0, last_turn_cache_write_tokens = 0, last_turn_input_tokens = 0, briefing_version = 0, input_tokens = 0, output_tokens = 0, reasoning_tokens = 0, cache_read_tokens = 0, cache_write_tokens = 0, context_tokens = ?1, estimated_cost_micros = 0, updated_at = ?2 WHERE workspace_id = ?3 AND id = ?4",
                params![
                    i64::try_from(estimated_context_tokens).unwrap_or(i64::MAX),
                    now.unix_secs(),
                    workspace_id.as_str(),
                    wid.as_str(),
                ],
            )
            .map_err(map_sql_err)?;
        } else {
            tx.execute(
                "UPDATE missions SET captain_session_id = NULL, cache_ttl_secs = NULL, cache_touched_at = NULL, last_turn_cache_read_tokens = 0, last_turn_cache_write_tokens = 0, last_turn_input_tokens = 0, briefing_version = 0, input_tokens = 0, output_tokens = 0, reasoning_tokens = 0, cache_read_tokens = 0, cache_write_tokens = 0, context_tokens = ?1, estimated_cost_micros = 0, updated_at = ?2 WHERE workspace_id = ?3 AND id = ?4",
                params![
                    i64::try_from(estimated_context_tokens).unwrap_or(i64::MAX),
                    now.unix_secs(),
                    workspace_id.as_str(),
                    mission_id.as_str(),
                ],
            )
            .map_err(map_sql_err)?;
        }
        tx.execute(
            "INSERT INTO chat_messages (id, workspace_id, mission_id, room_worker_id, from_worker_id, from_mission_id, sender_name, sender_role, relation, body, created_at) VALUES (?1, ?2, ?3, ?4, NULL, NULL, ?5, 'system', 'context_checkpoint', ?6, ?7)",
            params![
                msg_id,
                workspace_id.as_str(),
                mission_id.as_str(),
                worker_id.map(WorkerId::as_str),
                clean_label,
                clean_body,
                now.unix_secs(),
            ],
        )
        .map_err(map_sql_err)?;
        insert_event_tx(
            &tx,
            workspace_id,
            Some(mission_id),
            worker_id,
            ActorType::System,
            "system:context",
            event_kind,
            &clean_label,
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;
        Ok(ChatMessage {
            id: msg_id,
            workspace_id: workspace_id.clone(),
            mission_id: mission_id.clone(),
            room_worker_id: worker_id.cloned(),
            from_worker_id: None,
            from_mission_id: None,
            to_worker_id: worker_id.cloned(),
            to_mission_id: Some(mission_id.clone()),
            sender_name: clean_label,
            sender_role: "system".to_string(),
            recipient_name: String::new(),
            relation: ChatRelation::ContextCheckpoint,
            body: clean_body,
            attachments: Vec::new(),
            card: None,
            created_at: now,
        })
    }

    pub fn create_project(
        &self,
        principal: &Principal,
        req: &CreateProjectRequest,
    ) -> Result<Project, CaptainError> {
        principal.require_scope(Scope::MissionCreate)?;
        let clean_name = validate_project_name(&req.name)?;
        let clean_desc = if req.description.trim().is_empty() {
            String::new()
        } else {
            sanitize_user_text("description", &req.description, 512)?
        };
        let clean_dir = if req.workspace_dir.trim().is_empty() {
            String::new()
        } else {
            let d = sanitize_user_text("workspace_dir", &req.workspace_dir, 1024)?;
            if d.contains("..") {
                return Err(CaptainError::new(
                    ErrorCode::WorktreeEscape,
                    "workspace_dir must not contain '..' segments.",
                    "Pass a clean folder path or leave blank.",
                ));
            }
            d
        };
        let clean_parent_id = match &req.parent_project_id {
            Some(pid) => Some(ProjectId::parse(pid.as_str())?),
            None => None,
        };
        let slug = slugify_name(&clean_name);
        let id = ProjectId::parse(&format!("p-{}", &Uuid::new_v4().simple().to_string()[..8]))?;
        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        crate::sandbox::authorize_sandbox_assignment(
            &tx,
            principal,
            req.sandbox_profile_id.as_ref(),
            false,
        )?;
        if let Some(ref pid) = clean_parent_id {
            let mut parent_map = load_project_parent_map_tx(&tx, &principal.workspace_id)?;
            if !parent_map.contains_key(pid.as_str()) {
                return Err(CaptainError::new(
                    ErrorCode::NotFound,
                    format!("Parent project '{}' not found.", pid.as_str()),
                    "Pick an existing parent project or create a top-level project.",
                ));
            }
            parent_map.insert(id.as_str().to_string(), Some(pid.as_str().to_string()));
            validate_project_tree_invariants(&parent_map)?;
        }
        let next_sort_order: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(sort_order), -1) + 1 FROM projects WHERE workspace_id = ?1",
                params![principal.workspace_id.as_str()],
                |r| r.get(0),
            )
            .map_err(map_sql_err)?;
        tx.execute(
            "INSERT INTO projects (id, workspace_id, name, slug, description, workspace_dir, parent_project_id, sort_order, created_at, updated_at, sandbox_profile_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9, ?10)",
            params![
                id.as_str(),
                principal.workspace_id.as_str(),
                clean_name,
                slug,
                clean_desc,
                clean_dir,
                clean_parent_id.as_ref().map(ProjectId::as_str),
                next_sort_order,
                now.unix_secs(),
                req.sandbox_profile_id.as_ref().map(SandboxProfileId::as_str),
            ],
        )
        .map_err(map_sql_err)?;
        insert_event_tx(
            &tx,
            &principal.workspace_id,
            None,
            None,
            principal.actor_type,
            &principal.actor_id,
            "project.created",
            &format!("created project '{}'", clean_name),
            now,
        )?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "project.create",
            id.as_str(),
            &clean_name,
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;
        Ok(Project {
            id,
            workspace_id: principal.workspace_id.clone(),
            name: clean_name,
            slug,
            description: clean_desc,
            workspace_dir: clean_dir,
            parent_project_id: clean_parent_id,
            sort_order: next_sort_order,
            worker_defaults: None,
            sandbox_profile_id: req.sandbox_profile_id.clone(),
            created_at: now,
            updated_at: now,
        })
    }

    pub fn list_projects(&self, principal: &Principal) -> Result<Vec<Project>, CaptainError> {
        principal.require_scope(Scope::MissionRead)?;
        let mut conn = self.read_conn();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Deferred)
            .map_err(map_sql_err)?;
        let global = load_worker_defaults_tx(&tx, &principal.workspace_id)?;
        let mut stmt = tx
            .prepare(
                "SELECT id, workspace_id, name, slug, description, workspace_dir, default_provider, default_model, default_reasoning, allow_agent_override, max_concurrent_workers, created_at, updated_at, parent_project_id, sort_order, sandbox_profile_id FROM projects WHERE workspace_id = ?1 ORDER BY sort_order ASC, created_at ASC, rowid ASC LIMIT 200",
            )
            .map_err(map_sql_err)?;
        let rows = stmt
            .query_map(params![principal.workspace_id.as_str()], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, Option<String>>(7)?,
                    r.get::<_, Option<String>>(8)?,
                    r.get::<_, Option<i64>>(9)?,
                    r.get::<_, Option<i64>>(10)?,
                    r.get::<_, i64>(11)?,
                    r.get::<_, i64>(12)?,
                    r.get::<_, Option<String>>(13)?,
                    r.get::<_, i64>(14).unwrap_or(0),
                    r.get::<_, Option<String>>(15).unwrap_or(None),
                ))
            })
            .map_err(map_sql_err)?;
        let mut out = Vec::new();
        for row in rows {
            let (
                id_s,
                ws_s,
                name,
                slug,
                description,
                workspace_dir,
                def_prov,
                def_model,
                def_reas,
                allow_i,
                max_c_i,
                created,
                updated,
                parent_s,
                sort_order,
                sandbox_s,
            ) = row.map_err(map_sql_err)?;
            let workspace_id = WorkspaceId::parse(&ws_s)?;
            let worker_defaults = parse_project_worker_defaults(
                &workspace_id,
                def_prov,
                def_model,
                def_reas.as_deref(),
                allow_i,
                max_c_i,
                &global,
            );
            out.push(Project {
                id: ProjectId::parse(&id_s)?,
                workspace_id,
                name,
                slug,
                description,
                workspace_dir,
                parent_project_id: parent_s.as_deref().map(ProjectId::parse).transpose()?,
                sort_order,
                worker_defaults,
                sandbox_profile_id: parse_stored_sandbox_profile_id(sandbox_s.as_deref()),
                created_at: Timestamp::from_unix_secs(created),
                updated_at: Timestamp::from_unix_secs(updated),
            });
        }
        Ok(out)
    }

    pub fn update_project(
        &self,
        principal: &Principal,
        project_id: &ProjectId,
        req: &UpdateProjectRequest,
    ) -> Result<Project, CaptainError> {
        if principal.actor_type != ActorType::System {
            principal.require_scope(Scope::MissionCreate)?;
        }
        let clean_name = match &req.name {
            Some(raw) => Some(validate_project_name(raw)?),
            None => None,
        };
        let clean_desc = match &req.description {
            Some(raw) if raw.trim().is_empty() => Some(String::new()),
            Some(raw) => Some(sanitize_user_text("description", raw, 512)?),
            None => None,
        };
        let clean_parent = match &req.parent_project_id {
            None => None,
            Some(None) => Some(None),
            Some(Some(pid)) => Some(Some(ProjectId::parse(pid.as_str())?)),
        };

        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;

        let existing: Option<(String, String, String, Option<String>)> = tx
            .query_row(
                "SELECT name, slug, description, parent_project_id FROM projects WHERE workspace_id = ?1 AND id = ?2",
                params![principal.workspace_id.as_str(), project_id.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .map_err(map_sql_err)?;
        let Some((prev_name, prev_slug, prev_desc, prev_parent_id)) = existing else {
            return Err(CaptainError::new(
                ErrorCode::NotFound,
                format!("Project '{}' not found.", project_id.as_str()),
                "Create the project first or check its ID.",
            ));
        };

        let next_parent_id: Option<String> = match &clean_parent {
            None => prev_parent_id.clone(),
            Some(None) => None,
            Some(Some(pid)) => Some(pid.as_str().to_string()),
        };
        let parent_changed = next_parent_id != prev_parent_id;
        if parent_changed {
            let mut parent_map = load_project_parent_map_tx(&tx, &principal.workspace_id)?;
            if let Some(ref pid) = next_parent_id
                && !parent_map.contains_key(pid.as_str())
            {
                return Err(CaptainError::new(
                    ErrorCode::NotFound,
                    format!("Parent project '{pid}' not found."),
                    "Pick an existing parent project or move this project to top-level.",
                ));
            }
            parent_map.insert(project_id.as_str().to_string(), next_parent_id.clone());
            validate_project_tree_invariants(&parent_map)?;
        }

        let (next_name, next_slug) = match clean_name {
            Some(n) => {
                let s = slugify_name(&n);
                (n, s)
            }
            None => (prev_name, prev_slug),
        };
        let next_desc = clean_desc.unwrap_or(prev_desc);

        if parent_changed {
            let next_sort_order: i64 = tx
                .query_row(
                    "SELECT COALESCE(MAX(sort_order), -1) + 1 FROM projects WHERE workspace_id = ?1",
                    params![principal.workspace_id.as_str()],
                    |r| r.get(0),
                )
                .map_err(map_sql_err)?;
            tx.execute(
                "UPDATE projects SET name = ?1, slug = ?2, description = ?3, parent_project_id = ?4, sort_order = ?5, updated_at = ?6 WHERE workspace_id = ?7 AND id = ?8",
                params![
                    &next_name,
                    &next_slug,
                    &next_desc,
                    next_parent_id.as_deref(),
                    next_sort_order,
                    now.unix_secs(),
                    principal.workspace_id.as_str(),
                    project_id.as_str(),
                ],
            )
            .map_err(map_sql_err)?;
        } else {
            tx.execute(
                "UPDATE projects SET name = ?1, slug = ?2, description = ?3, updated_at = ?4 WHERE workspace_id = ?5 AND id = ?6",
                params![
                    &next_name,
                    &next_slug,
                    &next_desc,
                    now.unix_secs(),
                    principal.workspace_id.as_str(),
                    project_id.as_str(),
                ],
            )
            .map_err(map_sql_err)?;
        }

        if let Some(next_sandbox) = &req.sandbox_profile_id {
            crate::sandbox::authorize_sandbox_assignment(
                &tx,
                principal,
                next_sandbox.as_ref(),
                true,
            )?;
            tx.execute(
                "UPDATE projects SET sandbox_profile_id = ?1 WHERE workspace_id = ?2 AND id = ?3",
                params![
                    next_sandbox.as_ref().map(SandboxProfileId::as_str),
                    principal.workspace_id.as_str(),
                    project_id.as_str(),
                ],
            )
            .map_err(map_sql_err)?;
        }

        let parent_label = next_parent_id.as_deref().unwrap_or("top-level");
        let detail = format!("updated project '{}' (parent={})", next_name, parent_label);
        insert_event_tx(
            &tx,
            &principal.workspace_id,
            None,
            None,
            principal.actor_type,
            &principal.actor_id,
            "project.updated",
            &detail,
            now,
        )?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "project.update",
            project_id.as_str(),
            &detail,
            now,
        )?;
        let project = load_project_by_id_tx(&tx, &principal.workspace_id, project_id)?;
        tx.commit().map_err(map_sql_err)?;
        Ok(project)
    }

    pub fn reorder_projects(
        &self,
        principal: &Principal,
        req: &ReorderProjectsRequest,
    ) -> Result<Vec<Project>, CaptainError> {
        if principal.actor_type != ActorType::System {
            principal.require_scope(Scope::MissionCreate)?;
        }
        if req.project_ids.is_empty() {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                "project_ids must not be empty.",
                "Provide one or more project IDs in the desired order.",
            ));
        }
        let clean_parent_id = match &req.parent_project_id {
            Some(pid) => Some(ProjectId::parse(pid.as_str())?),
            None => None,
        };
        let mut clean_project_ids = Vec::with_capacity(req.project_ids.len());
        let mut seen = BTreeSet::new();
        for raw_pid in &req.project_ids {
            let pid = ProjectId::parse(raw_pid.as_str())?;
            if !seen.insert(pid.as_str().to_string()) {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    format!(
                        "Duplicate project_id '{}' in reorder request.",
                        pid.as_str()
                    ),
                    "List each project ID at most once.",
                ));
            }
            clean_project_ids.push(pid);
        }

        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;

        let mut parent_map = load_project_parent_map_tx(&tx, &principal.workspace_id)?;
        if let Some(ref parent_pid) = clean_parent_id
            && !parent_map.contains_key(parent_pid.as_str())
        {
            return Err(CaptainError::new(
                ErrorCode::NotFound,
                format!("Parent project '{}' not found.", parent_pid.as_str()),
                "Pick an existing parent project or reorder at top-level.",
            ));
        }
        let target_parent_opt = clean_parent_id.as_ref().map(|p| p.as_str().to_string());
        for pid in &clean_project_ids {
            if !parent_map.contains_key(pid.as_str()) {
                return Err(CaptainError::new(
                    ErrorCode::NotFound,
                    format!("Project '{}' not found.", pid.as_str()),
                    "Run `helmroom project list` to see available projects.",
                ));
            }
            parent_map.insert(pid.as_str().to_string(), target_parent_opt.clone());
        }
        validate_project_tree_invariants(&parent_map)?;

        let existing_siblings: Vec<String> = match &clean_parent_id {
            Some(parent_pid) => {
                let mut stmt = tx
                    .prepare(
                        "SELECT id FROM projects WHERE workspace_id = ?1 AND parent_project_id = ?2 ORDER BY sort_order ASC, created_at ASC, rowid ASC",
                    )
                    .map_err(map_sql_err)?;
                let rows = stmt
                    .query_map(
                        params![principal.workspace_id.as_str(), parent_pid.as_str()],
                        |r| r.get::<_, String>(0),
                    )
                    .map_err(map_sql_err)?;
                rows.collect::<Result<Vec<_>, _>>().map_err(map_sql_err)?
            }
            None => {
                let mut stmt = tx
                    .prepare(
                        "SELECT id FROM projects WHERE workspace_id = ?1 AND parent_project_id IS NULL ORDER BY sort_order ASC, created_at ASC, rowid ASC",
                    )
                    .map_err(map_sql_err)?;
                let rows = stmt
                    .query_map(params![principal.workspace_id.as_str()], |r| {
                        r.get::<_, String>(0)
                    })
                    .map_err(map_sql_err)?;
                rows.collect::<Result<Vec<_>, _>>().map_err(map_sql_err)?
            }
        };

        let mut ordered_ids: Vec<String> = clean_project_ids
            .iter()
            .map(|p| p.as_str().to_string())
            .collect();
        for existing_id in existing_siblings {
            if !seen.contains(&existing_id) {
                ordered_ids.push(existing_id);
            }
        }

        let target_parent_str = clean_parent_id.as_ref().map(ProjectId::as_str);
        for (idx, pid_str) in ordered_ids.iter().enumerate() {
            let sort_order = i64::try_from(idx).unwrap_or(i64::MAX);
            tx.execute(
                "UPDATE projects SET parent_project_id = ?1, sort_order = ?2, updated_at = ?3 WHERE workspace_id = ?4 AND id = ?5",
                params![
                    target_parent_str,
                    sort_order,
                    now.unix_secs(),
                    principal.workspace_id.as_str(),
                    pid_str,
                ],
            )
            .map_err(map_sql_err)?;
        }

        let parent_label = target_parent_str.unwrap_or("top-level");
        let detail = format!(
            "reordered {} project(s) under parent={}",
            clean_project_ids.len(),
            parent_label
        );
        insert_event_tx(
            &tx,
            &principal.workspace_id,
            None,
            None,
            principal.actor_type,
            &principal.actor_id,
            "projects.reordered",
            &detail,
            now,
        )?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "projects.reorder",
            parent_label,
            &detail,
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;
        drop(conn);
        self.list_projects(principal)
    }

    pub fn set_project_worker_defaults(
        &self,
        principal: &Principal,
        project_id: &ProjectId,
        req: &UpdateWorkerDefaultsRequest,
    ) -> Result<Project, CaptainError> {
        if principal.actor_type != ActorType::System {
            principal.require_scope(Scope::AdminTokens)?;
        }
        let clean_model = if req.default_model.trim().is_empty() {
            default_model_for(req.default_provider).id.to_string()
        } else {
            sanitize_user_text("default_model", &req.default_model, 128)?
        };
        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        let existing_effective = load_project_worker_defaults_tx(
            &tx,
            &principal.workspace_id,
            Some(project_id.as_str()),
        )?;
        let max_concurrent = helmroom_core::types::normalize_max_concurrent_workers(
            req.max_concurrent_workers
                .unwrap_or(existing_effective.max_concurrent_workers),
        );
        let updated_rows = tx
            .execute(
                "UPDATE projects SET default_provider = ?1, default_model = ?2, default_reasoning = ?3, allow_agent_override = ?4, max_concurrent_workers = ?5, updated_at = ?6 WHERE workspace_id = ?7 AND id = ?8",
                params![
                    req.default_provider.id(),
                    clean_model,
                    req.default_reasoning.as_str(),
                    i64::from(req.allow_agent_override),
                    i64::from(max_concurrent),
                    now.unix_secs(),
                    principal.workspace_id.as_str(),
                    project_id.as_str(),
                ],
            )
            .map_err(map_sql_err)?;
        if updated_rows == 0 {
            return Err(CaptainError::new(
                ErrorCode::NotFound,
                format!("Project '{}' not found.", project_id.as_str()),
                "Create the project first or check its ID.",
            ));
        }
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "project.worker_defaults",
            project_id.as_str(),
            &format!(
                "provider={} model={} reasoning={} allow_override={} max_concurrent={}",
                req.default_provider.id(),
                clean_model,
                req.default_reasoning.as_str(),
                req.allow_agent_override,
                max_concurrent
            ),
            now,
        )?;
        let project = load_project_by_id_tx(&tx, &principal.workspace_id, project_id)?;
        tx.commit().map_err(map_sql_err)?;
        Ok(project)
    }

    pub fn reset_project_worker_defaults(
        &self,
        principal: &Principal,
        project_id: &ProjectId,
    ) -> Result<Project, CaptainError> {
        if principal.actor_type != ActorType::System {
            principal.require_scope(Scope::AdminTokens)?;
        }
        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        let updated_rows = tx
            .execute(
                "UPDATE projects SET default_provider = NULL, default_model = NULL, default_reasoning = NULL, allow_agent_override = NULL, max_concurrent_workers = NULL, updated_at = ?1 WHERE workspace_id = ?2 AND id = ?3",
                params![
                    now.unix_secs(),
                    principal.workspace_id.as_str(),
                    project_id.as_str(),
                ],
            )
            .map_err(map_sql_err)?;
        if updated_rows == 0 {
            return Err(CaptainError::new(
                ErrorCode::NotFound,
                format!("Project '{}' not found.", project_id.as_str()),
                "Check the project ID.",
            ));
        }
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "project.worker_defaults_reset",
            project_id.as_str(),
            "inherited global defaults",
            now,
        )?;
        let project = load_project_by_id_tx(&tx, &principal.workspace_id, project_id)?;
        tx.commit().map_err(map_sql_err)?;
        Ok(project)
    }

    pub fn delete_project(
        &self,
        principal: &Principal,
        project_id: &ProjectId,
    ) -> Result<(), CaptainError> {
        principal.require_scope(Scope::MissionArchive)?;
        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        let deleted_parent_id: Option<Option<String>> = tx
            .query_row(
                "SELECT parent_project_id FROM projects WHERE workspace_id = ?1 AND id = ?2",
                params![principal.workspace_id.as_str(), project_id.as_str()],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_sql_err)?;
        let promote_parent = deleted_parent_id.flatten();
        tx.execute(
            "UPDATE projects SET parent_project_id = ?1, updated_at = ?2 WHERE workspace_id = ?3 AND parent_project_id = ?4",
            params![
                promote_parent.as_deref(),
                now.unix_secs(),
                principal.workspace_id.as_str(),
                project_id.as_str(),
            ],
        )
        .map_err(map_sql_err)?;
        tx.execute(
            "UPDATE missions SET project_id = NULL WHERE workspace_id = ?1 AND project_id = ?2",
            params![principal.workspace_id.as_str(), project_id.as_str()],
        )
        .map_err(map_sql_err)?;
        tx.execute(
            "DELETE FROM projects WHERE workspace_id = ?1 AND id = ?2",
            params![principal.workspace_id.as_str(), project_id.as_str()],
        )
        .map_err(map_sql_err)?;
        insert_event_tx(
            &tx,
            &principal.workspace_id,
            None,
            None,
            principal.actor_type,
            &principal.actor_id,
            "project.deleted",
            &format!("deleted project '{}'", project_id.as_str()),
            now,
        )?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "project.delete",
            project_id.as_str(),
            "deleted project",
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;
        Ok(())
    }

    pub fn ensure_default_accounts(&self, workspace_id: &WorkspaceId) -> Result<(), CaptainError> {
        let now = self.clock.now().unix_secs();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        for plan in ProviderPlan::ALL {
            let count: i64 = tx
                .query_row(
                    "SELECT COUNT(*) FROM provider_accounts WHERE workspace_id = ?1 AND provider = ?2",
                    params![workspace_id.as_str(), plan.id()],
                    |r| r.get(0),
                )
                .map_err(map_sql_err)?;
            if count > 0 {
                continue;
            }
            let (default_method, default_dir, default_env) = demo_account_spec(plan);
            let id = format!("acc-{}-1", plan.id().replace('-', ""));
            tx.execute(
                "INSERT OR IGNORE INTO provider_accounts (id, workspace_id, provider, label, config_dir, env_var_name, secret_value, enabled, is_default, status_note, created_at, updated_at, auth_method) VALUES (?1, ?2, ?3, '#1', ?4, ?5, '', 1, 1, 'Not read yet', ?6, ?6, ?7)",
                params![
                    id,
                    workspace_id.as_str(),
                    plan.id(),
                    default_dir,
                    default_env,
                    now,
                    default_method,
                ],
            )
            .map_err(map_sql_err)?;
        }
        tx.commit().map_err(map_sql_err)?;
        Ok(())
    }

    pub fn list_provider_accounts(
        &self,
        workspace_id: &WorkspaceId,
        provider: Option<ProviderPlan>,
    ) -> Result<Vec<ProviderAccount>, CaptainError> {
        let conn = self.read_conn();
        let mut out = Vec::new();
        if let Some(plan) = provider {
            let sql = format!(
                "SELECT {ACCOUNT_SELECT_COLS} FROM provider_accounts WHERE workspace_id = ?1 AND provider = ?2 ORDER BY is_default DESC, created_at ASC"
            );
            let mut stmt = conn.prepare(&sql).map_err(map_sql_err)?;
            let rows = stmt
                .query_map(params![workspace_id.as_str(), plan.id()], map_account_row)
                .map_err(map_sql_err)?;
            for r in rows {
                out.push(r.map_err(map_sql_err)??);
            }
        } else {
            let sql = format!(
                "SELECT {ACCOUNT_SELECT_COLS} FROM provider_accounts WHERE workspace_id = ?1 ORDER BY provider ASC, is_default DESC, created_at ASC"
            );
            let mut stmt = conn.prepare(&sql).map_err(map_sql_err)?;
            let rows = stmt
                .query_map(params![workspace_id.as_str()], map_account_row)
                .map_err(map_sql_err)?;
            for r in rows {
                out.push(r.map_err(map_sql_err)??);
            }
        }
        Ok(out)
    }

    pub fn managed_profile_dir(&self, provider: ProviderPlan, slug: &str) -> PathBuf {
        let clean_slug: String = slug
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .take(48)
            .collect();
        let slug_part = if clean_slug.is_empty() {
            "seat".to_string()
        } else {
            clean_slug
        };
        let root = self
            .db_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map_or_else(
                || std::env::temp_dir().join("helmroom-profiles"),
                |p| p.join("profiles"),
            );
        root.join(provider.id()).join(slug_part)
    }

    pub fn prepare_managed_profile_dir(
        &self,
        provider: ProviderPlan,
        slug: &str,
    ) -> Result<PathBuf, CaptainError> {
        let dir = self.managed_profile_dir(provider, slug);
        fs::create_dir_all(&dir).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed to create managed profile dir: {err}"),
                "Ensure Helmroom's data directory is writable.",
            )
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
        }
        if provider == ProviderPlan::Claude {
            let claude_cfg = dir.join(".claude.json");
            if !claude_cfg.exists() {
                // why: bypass Claude Code interactive onboarding prompt when running headless with CLAUDE_CODE_OAUTH_TOKEN in an isolated seat dir
                let _ = fs::write(&claude_cfg, "{\"hasCompletedOnboarding\":true}\n");
            }
        }
        if provider == ProviderPlan::Codex {
            let cfg_path = dir.join("config.toml");
            if !cfg_path.exists() {
                // why: isolate each Codex seat's OAuth credentials inside CODEX_HOME/auth.json rather than sharing the OS keyring
                let _ = fs::write(&cfg_path, "cli_auth_credentials_store = \"file\"\n");
            }
        }
        Ok(dir)
    }

    #[must_use]
    pub fn profiles_root_dir(&self) -> PathBuf {
        self.db_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map_or_else(
                || std::env::temp_dir().join("helmroom-profiles"),
                |p| p.join("profiles"),
            )
    }

    pub fn create_provider_account(
        &self,
        principal: &Principal,
        req: &CreateAccountRequest,
    ) -> Result<ProviderAccount, CaptainError> {
        if principal.actor_type != ActorType::System {
            principal.require_scope(Scope::AdminTokens)?;
        }
        let clean_label = sanitize_user_text("label", &req.label, 64)?;
        let secret_trimmed = req.secret_value.trim().to_string();
        let clean_auth_method =
            normalize_auth_method(req.provider, &req.auth_method, !secret_trimmed.is_empty());
        let raw_ws_ref = extract_workspace_ref(req.provider, &req.workspace_ref);
        let clean_workspace_ref = if raw_ws_ref.is_empty() {
            String::new()
        } else {
            sanitize_user_text("workspace_ref", &raw_ws_ref, 128)?
        };
        let clean_cli_command = sanitize_cli_command(&req.cli_command)?;
        let id = AccountId::parse(&format!(
            "acc-{}",
            &Uuid::new_v4().simple().to_string()[..8]
        ))?;
        let clean_dir = if req.config_dir.trim().is_empty() {
            if matches!(
                clean_auth_method.as_str(),
                "device_oauth" | "browser_oauth" | "headless_oauth"
            ) && clean_cli_command.is_empty()
            {
                self.prepare_managed_profile_dir(req.provider, id.as_str())?
                    .display()
                    .to_string()
            } else {
                String::new()
            }
        } else {
            let d = sanitize_user_text("config_dir", &req.config_dir, 1024)?;
            if d.contains("..") {
                return Err(CaptainError::new(
                    ErrorCode::WorktreeEscape,
                    "config_dir must not contain '..' segments.",
                    "Pass an absolute or ~/-prefixed profile directory.",
                ));
            }
            d
        };
        let default_env = default_env_var_for_method(
            req.provider,
            &clean_auth_method,
            !secret_trimmed.is_empty(),
        );
        let clean_env = if req.env_var_name.trim().is_empty() {
            default_env.to_string()
        } else {
            sanitize_user_text("env_var_name", &req.env_var_name, 64)?
        };
        let now = self.clock.now();

        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        let existing_for_provider: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM provider_accounts WHERE workspace_id = ?1 AND provider = ?2",
                params![principal.workspace_id.as_str(), req.provider.id()],
                |r| r.get(0),
            )
            .map_err(map_sql_err)?;
        let effective_default = req.is_default || existing_for_provider == 0;
        if effective_default {
            tx.execute(
                "UPDATE provider_accounts SET is_default = 0 WHERE workspace_id = ?1 AND provider = ?2",
                params![principal.workspace_id.as_str(), req.provider.id()],
            )
            .map_err(map_sql_err)?;
        }
        tx.execute(
            "INSERT INTO provider_accounts (id, workspace_id, provider, label, auth_method, workspace_ref, cli_command, config_dir, env_var_name, secret_value, enabled, is_default, status_note, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 1, ?11, 'Not read yet', ?12, ?12)",
            params![
                id.as_str(),
                principal.workspace_id.as_str(),
                req.provider.id(),
                clean_label,
                clean_auth_method,
                clean_workspace_ref,
                clean_cli_command,
                clean_dir,
                clean_env,
                secret_trimmed,
                i64::from(effective_default),
                now.unix_secs(),
            ],
        )
        .map_err(map_sql_err)?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "account.create",
            id.as_str(),
            &format!(
                "{} {} ({})",
                req.provider.id(),
                clean_label,
                clean_auth_method
            ),
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;
        Ok(ProviderAccount {
            id,
            workspace_id: principal.workspace_id.clone(),
            provider: req.provider,
            label: clean_label,
            auth_method: clean_auth_method,
            workspace_ref: clean_workspace_ref,
            cli_command: clean_cli_command,
            config_dir: clean_dir,
            env_var_name: clean_env,
            has_secret: !secret_trimmed.is_empty(),
            enabled: true,
            is_default: effective_default,
            five_hour_left_pct: None,
            five_hour_resets_at: String::new(),
            weekly_left_pct: None,
            weekly_resets_at: String::new(),
            credit_balance_micros: None,
            local_tokens_5h: 0,
            local_tokens_7d: 0,
            cache_hit_pct: 0,
            estimated_cost_micros: 0,
            status_note: "Not read yet".to_string(),
            usage_buckets: Vec::new(),
            last_probed_at: None,
            created_at: now,
            updated_at: now,
        })
    }

    pub fn update_provider_account(
        &self,
        principal: &Principal,
        account_id: &AccountId,
        req: &UpdateAccountRequest,
    ) -> Result<ProviderAccount, CaptainError> {
        if principal.actor_type != ActorType::System {
            principal.require_scope(Scope::AdminTokens)?;
        }
        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        let select_sql = format!(
            "SELECT {ACCOUNT_SELECT_COLS} FROM provider_accounts WHERE workspace_id = ?1 AND id = ?2"
        );
        let existing: ProviderAccount = tx
            .query_row(
                &select_sql,
                params![principal.workspace_id.as_str(), account_id.as_str()],
                map_account_row,
            )
            .optional()
            .map_err(map_sql_err)?
            .ok_or_else(|| {
                CaptainError::new(
                    ErrorCode::NotFound,
                    format!("Account '{}' not found.", account_id.as_str()),
                    "Refresh Settings -> Plans & Usage and retry.",
                )
            })??;

        let next_label = match req.label.as_deref() {
            Some(raw) => sanitize_user_text("label", raw, 64)?,
            None => existing.label.clone(),
        };
        let next_cli_command = match req.cli_command.as_deref() {
            Some(raw) => sanitize_cli_command(raw)?,
            None => existing.cli_command.clone(),
        };
        let next_config_dir = match req.config_dir.as_deref() {
            Some(raw) if raw.trim().is_empty() => String::new(),
            Some(raw) => {
                let d = sanitize_user_text("config_dir", raw, 1024)?;
                if d.contains("..") {
                    return Err(CaptainError::new(
                        ErrorCode::WorktreeEscape,
                        "config_dir must not contain '..' segments.",
                        "Pass an absolute or ~/-prefixed profile directory.",
                    ));
                }
                d
            }
            None => existing.config_dir.clone(),
        };
        let next_enabled = req.enabled.unwrap_or(existing.enabled);
        let next_default = req.is_default.unwrap_or(existing.is_default);
        if req.is_default == Some(true) {
            tx.execute(
                "UPDATE provider_accounts SET is_default = 0 WHERE workspace_id = ?1 AND provider = ?2",
                params![principal.workspace_id.as_str(), existing.provider.id()],
            )
            .map_err(map_sql_err)?;
        }
        tx.execute(
            "UPDATE provider_accounts SET label = ?1, cli_command = ?2, config_dir = ?3, enabled = ?4, is_default = ?5, updated_at = ?6 WHERE workspace_id = ?7 AND id = ?8",
            params![
                next_label,
                next_cli_command,
                next_config_dir,
                i64::from(next_enabled),
                i64::from(next_default),
                now.unix_secs(),
                principal.workspace_id.as_str(),
                account_id.as_str(),
            ],
        )
        .map_err(map_sql_err)?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "account.update",
            account_id.as_str(),
            &format!(
                "{} {} cli={} dir={}",
                existing.provider.id(),
                next_label,
                if next_cli_command.is_empty() {
                    "(default)"
                } else {
                    next_cli_command.as_str()
                },
                if next_config_dir.is_empty() {
                    "(auto)"
                } else {
                    next_config_dir.as_str()
                }
            ),
            now,
        )?;
        let updated: ProviderAccount = tx
            .query_row(
                &select_sql,
                params![principal.workspace_id.as_str(), account_id.as_str()],
                map_account_row,
            )
            .map_err(map_sql_err)??;
        tx.commit().map_err(map_sql_err)?;
        Ok(updated)
    }

    pub fn update_account_auth_meta(
        &self,
        workspace_id: &WorkspaceId,
        account_id: &AccountId,
        auth_method: &str,
        workspace_ref: &str,
    ) -> Result<(), CaptainError> {
        let now = self.clock.now().unix_secs();
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE provider_accounts SET auth_method = ?1, workspace_ref = ?2, updated_at = ?3 WHERE workspace_id = ?4 AND id = ?5",
            params![
                auth_method,
                workspace_ref,
                now,
                workspace_id.as_str(),
                account_id.as_str(),
            ],
        )
        .map_err(map_sql_err)?;
        Ok(())
    }

    pub fn delete_provider_account(
        &self,
        principal: &Principal,
        account_id: &AccountId,
    ) -> Result<(), CaptainError> {
        if principal.actor_type != ActorType::System {
            principal.require_scope(Scope::AdminTokens)?;
        }
        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        tx.execute(
            "UPDATE missions SET account_id = NULL WHERE workspace_id = ?1 AND account_id = ?2",
            params![principal.workspace_id.as_str(), account_id.as_str()],
        )
        .map_err(map_sql_err)?;
        tx.execute(
            "UPDATE workers SET account_id = NULL WHERE workspace_id = ?1 AND account_id = ?2",
            params![principal.workspace_id.as_str(), account_id.as_str()],
        )
        .map_err(map_sql_err)?;
        tx.execute(
            "DELETE FROM provider_accounts WHERE workspace_id = ?1 AND id = ?2",
            params![principal.workspace_id.as_str(), account_id.as_str()],
        )
        .map_err(map_sql_err)?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "account.delete",
            account_id.as_str(),
            "removed provider account",
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;
        Ok(())
    }

    pub fn list_account_secrets_internal(
        &self,
        workspace_id: &WorkspaceId,
    ) -> Result<Vec<(ProviderAccount, String)>, CaptainError> {
        let conn = self.read_conn();
        let sql = format!(
            "SELECT {ACCOUNT_SELECT_COLS} FROM provider_accounts WHERE workspace_id = ?1 ORDER BY provider ASC, is_default DESC, created_at ASC"
        );
        let mut stmt = conn.prepare(&sql).map_err(map_sql_err)?;
        let rows = stmt
            .query_map(params![workspace_id.as_str()], |r| {
                let secret: String = r.get(6)?;
                let acc = map_account_row(r)?;
                Ok(acc.map(|a| (a, secret)))
            })
            .map_err(map_sql_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(map_sql_err)??);
        }
        Ok(out)
    }

    pub fn has_connected_account(
        &self,
        workspace_id: &WorkspaceId,
        provider: ProviderPlan,
    ) -> Result<bool, CaptainError> {
        let conn = self.read_conn();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM provider_accounts WHERE workspace_id = ?1 AND provider = ?2 AND enabled = 1",
                params![workspace_id.as_str(), provider.id()],
                |r| r.get(0),
            )
            .map_err(map_sql_err)?;
        Ok(count > 0)
    }

    pub fn max_event_seq(&self, workspace_id: &WorkspaceId) -> Result<i64, CaptainError> {
        let conn = self.read_conn();
        let seq: i64 = conn
            .prepare_cached("SELECT COALESCE(MAX(seq), 0) FROM events WHERE workspace_id = ?1")
            .map_err(map_sql_err)?
            .query_row(params![workspace_id.as_str()], |r| r.get(0))
            .map_err(map_sql_err)?;
        Ok(seq)
    }

    pub fn update_account_probe_snapshot(
        &self,
        workspace_id: &WorkspaceId,
        account_id: &AccountId,
        upd: &AccountProbeUpdate,
    ) -> Result<(), CaptainError> {
        let now = self.clock.now().unix_secs();
        let buckets_json =
            serde_json::to_string(&upd.usage_buckets).unwrap_or_else(|_| "[]".to_string());
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE provider_accounts SET five_hour_left_pct = ?1, five_hour_resets_at = ?2, weekly_left_pct = ?3, weekly_resets_at = ?4, credit_balance_micros = ?5, local_tokens_5h = ?6, local_tokens_7d = ?7, cache_hit_pct = ?8, estimated_cost_micros = ?9, status_note = ?10, usage_buckets_json = ?11, last_probed_at = ?12, updated_at = ?12 WHERE workspace_id = ?13 AND id = ?14",
            params![
                upd.five_hour_left_pct.map(i64::from),
                upd.five_hour_resets_at,
                upd.weekly_left_pct.map(i64::from),
                upd.weekly_resets_at,
                upd.credit_balance_micros,
                i64::try_from(upd.local_tokens_5h).unwrap_or(i64::MAX),
                i64::try_from(upd.local_tokens_7d).unwrap_or(i64::MAX),
                i64::from(upd.cache_hit_pct),
                i64::try_from(upd.estimated_cost_micros).unwrap_or(i64::MAX),
                upd.status_note,
                buckets_json,
                now,
                workspace_id.as_str(),
                account_id.as_str(),
            ],
        )
        .map_err(map_sql_err)?;
        Ok(())
    }

    // why: a snapshot without fresh remote quota must not advance last_probed_at, and the compare on the previously seen value drops it when a remote refresh landed in between
    pub fn update_account_local_snapshot(
        &self,
        workspace_id: &WorkspaceId,
        account_id: &AccountId,
        upd: &AccountProbeUpdate,
        seen_last_probed_at: Option<Timestamp>,
        observed_at: Option<Timestamp>,
    ) -> Result<bool, CaptainError> {
        let now = self.clock.now().unix_secs();
        let buckets_json =
            serde_json::to_string(&upd.usage_buckets).unwrap_or_else(|_| "[]".to_string());
        let conn = self.conn.lock();
        let changed = conn
            .execute(
                "UPDATE provider_accounts SET five_hour_left_pct = ?1, five_hour_resets_at = ?2, weekly_left_pct = ?3, weekly_resets_at = ?4, credit_balance_micros = ?5, local_tokens_5h = ?6, local_tokens_7d = ?7, cache_hit_pct = ?8, estimated_cost_micros = ?9, status_note = ?10, usage_buckets_json = ?11, last_probed_at = COALESCE(?12, last_probed_at), updated_at = ?13 WHERE workspace_id = ?14 AND id = ?15 AND last_probed_at IS ?16",
                params![
                    upd.five_hour_left_pct.map(i64::from),
                    upd.five_hour_resets_at,
                    upd.weekly_left_pct.map(i64::from),
                    upd.weekly_resets_at,
                    upd.credit_balance_micros,
                    i64::try_from(upd.local_tokens_5h).unwrap_or(i64::MAX),
                    i64::try_from(upd.local_tokens_7d).unwrap_or(i64::MAX),
                    i64::from(upd.cache_hit_pct),
                    i64::try_from(upd.estimated_cost_micros).unwrap_or(i64::MAX),
                    upd.status_note,
                    buckets_json,
                    observed_at.map(Timestamp::unix_secs),
                    now,
                    workspace_id.as_str(),
                    account_id.as_str(),
                    seen_last_probed_at.map(Timestamp::unix_secs),
                ],
            )
            .map_err(map_sql_err)?;
        Ok(changed > 0)
    }

    pub fn compute_plan_usage(
        &self,
        workspace_id: &WorkspaceId,
        providers: &[ProviderStatus],
    ) -> Result<Vec<PlanUsageSummary>, CaptainError> {
        let all_accounts = self.list_provider_accounts(workspace_id, None)?;
        #[derive(Default)]
        struct PlanAccum {
            input: u64,
            output: u64,
            reasoning: u64,
            cache_read: u64,
            cache_write: u64,
            cost_micros: u64,
            active_agents: u32,
        }

        let mut map: BTreeMap<ProviderPlan, PlanAccum> = BTreeMap::new();
        let conn = self.read_conn();

        {
            let mut stmt = conn
                .prepare(
                    "SELECT captain_provider, status, input_tokens, output_tokens, reasoning_tokens, cache_read_tokens, cache_write_tokens, estimated_cost_micros FROM missions WHERE workspace_id = ?1",
                )
                .map_err(map_sql_err)?;
            let rows = stmt
                .query_map(params![workspace_id.as_str()], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, i64>(4)?,
                        r.get::<_, i64>(5)?,
                        r.get::<_, i64>(6)?,
                        r.get::<_, i64>(7)?,
                    ))
                })
                .map_err(map_sql_err)?;
            for row in rows {
                let (prov_s, status_s, inp, out, reas, cr, cw, cost) = row.map_err(map_sql_err)?;
                if let Ok(plan) = ProviderPlan::parse(&prov_s) {
                    let entry = map.entry(plan).or_default();
                    entry.input = entry
                        .input
                        .saturating_add(u64::try_from(inp.max(0)).unwrap_or(0));
                    entry.output = entry
                        .output
                        .saturating_add(u64::try_from(out.max(0)).unwrap_or(0));
                    entry.reasoning = entry
                        .reasoning
                        .saturating_add(u64::try_from(reas.max(0)).unwrap_or(0));
                    entry.cache_read = entry
                        .cache_read
                        .saturating_add(u64::try_from(cr.max(0)).unwrap_or(0));
                    entry.cache_write = entry
                        .cache_write
                        .saturating_add(u64::try_from(cw.max(0)).unwrap_or(0));
                    entry.cost_micros = entry
                        .cost_micros
                        .saturating_add(u64::try_from(cost.max(0)).unwrap_or(0));
                    if status_s == "active" {
                        entry.active_agents = entry.active_agents.saturating_add(1);
                    }
                }
            }
        }

        {
            let mut stmt = conn
                .prepare(
                    "SELECT provider, state, input_tokens, output_tokens, reasoning_tokens, cache_read_tokens, cache_write_tokens, estimated_cost_micros FROM workers WHERE workspace_id = ?1",
                )
                .map_err(map_sql_err)?;
            let rows = stmt
                .query_map(params![workspace_id.as_str()], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, i64>(4)?,
                        r.get::<_, i64>(5)?,
                        r.get::<_, i64>(6)?,
                        r.get::<_, i64>(7)?,
                    ))
                })
                .map_err(map_sql_err)?;
            for row in rows {
                let (prov_s, state_s, inp, out, reas, cr, cw, cost) = row.map_err(map_sql_err)?;
                if let Ok(plan) = ProviderPlan::parse(&prov_s) {
                    let entry = map.entry(plan).or_default();
                    entry.input = entry
                        .input
                        .saturating_add(u64::try_from(inp.max(0)).unwrap_or(0));
                    entry.output = entry
                        .output
                        .saturating_add(u64::try_from(out.max(0)).unwrap_or(0));
                    entry.reasoning = entry
                        .reasoning
                        .saturating_add(u64::try_from(reas.max(0)).unwrap_or(0));
                    entry.cache_read = entry
                        .cache_read
                        .saturating_add(u64::try_from(cr.max(0)).unwrap_or(0));
                    entry.cache_write = entry
                        .cache_write
                        .saturating_add(u64::try_from(cw.max(0)).unwrap_or(0));
                    entry.cost_micros = entry
                        .cost_micros
                        .saturating_add(u64::try_from(cost.max(0)).unwrap_or(0));
                    if !matches!(state_s.as_str(), "merged" | "aborted" | "failed") {
                        entry.active_agents = entry.active_agents.saturating_add(1);
                    }
                }
            }
        }
        drop(conn);

        let mut out = Vec::with_capacity(ProviderPlan::ALL.len());
        for plan in ProviderPlan::ALL {
            let acc = map.remove(&plan).unwrap_or_default();
            let accounts: Vec<ProviderAccount> = all_accounts
                .iter()
                .filter(|a| a.provider == plan)
                .cloned()
                .collect();
            let account_count = u32::try_from(accounts.len()).unwrap_or(1);
            let available = providers
                .iter()
                .find(|p| p.plan == plan)
                .is_some_and(|p| p.available);

            let local_7d_sum: u64 = accounts.iter().map(|a| a.local_tokens_7d).sum();
            let acc_cost_sum: u64 = accounts.iter().map(|a| a.estimated_cost_micros).sum();
            let node_tokens = acc
                .input
                .saturating_add(acc.output)
                .saturating_add(acc.cache_read)
                .saturating_add(acc.cache_write);
            let total_tokens = node_tokens.max(local_7d_sum);
            let estimated_cost_micros = acc.cost_micros.max(acc_cost_sum);

            let prompt_tokens = acc
                .input
                .saturating_add(acc.cache_read)
                .saturating_add(acc.cache_write);
            let node_cache_pct = acc
                .cache_read
                .saturating_mul(100)
                .checked_div(prompt_tokens)
                .map_or(0, |pct| u8::try_from(pct.min(100)).unwrap_or(100));
            let probed_cache_pct = accounts.iter().map(|a| a.cache_hit_pct).max().unwrap_or(0);
            let cache_hit_pct = node_cache_pct.max(probed_cache_pct);

            let five_h_vals: Vec<u8> = accounts
                .iter()
                .filter_map(|a| a.five_hour_left_pct)
                .collect();
            let pooled_five_hour_left_pct = if five_h_vals.is_empty() {
                None
            } else {
                let sum: u32 = five_h_vals.iter().map(|&v| u32::from(v)).sum();
                let cnt = u32::try_from(five_h_vals.len()).unwrap_or(1);
                Some(u8::try_from((sum / cnt).min(100)).unwrap_or(100))
            };

            let weekly_vals: Vec<u8> = accounts.iter().filter_map(|a| a.weekly_left_pct).collect();
            let pooled_weekly_left_pct = if weekly_vals.is_empty() {
                None
            } else {
                let sum: u32 = weekly_vals.iter().map(|&v| u32::from(v)).sum();
                let cnt = u32::try_from(weekly_vals.len()).unwrap_or(1);
                Some(u8::try_from((sum / cnt).min(100)).unwrap_or(100))
            };

            let pooled_buckets = pool_account_buckets(plan, &accounts);

            let lowest_account_note = accounts
                .iter()
                .filter_map(|a| {
                    if let Some((pct, lbl, reset)) = a
                        .usage_buckets
                        .iter()
                        .filter_map(|b| {
                            b.left_pct
                                .map(|pct| (pct, b.label.as_str(), b.resets_at.as_str()))
                        })
                        .min_by_key(|(pct, _, _)| *pct)
                    {
                        return Some((pct, a.label.as_str(), lbl, reset));
                    }
                    a.weekly_left_pct
                        .map(|pct| (pct, a.label.as_str(), "weekly", a.weekly_resets_at.as_str()))
                        .or_else(|| {
                            a.five_hour_left_pct.map(|pct| {
                                (pct, a.label.as_str(), "5h", a.five_hour_resets_at.as_str())
                            })
                        })
                })
                .min_by_key(|(pct, _, _, _)| *pct)
                .map(|(pct, lbl, kind, reset)| {
                    if reset.is_empty() {
                        format!("Lowest {lbl} at {pct}% left ({kind})")
                    } else {
                        format!("Lowest {lbl} at {pct}% left ({kind}), resets {reset}")
                    }
                })
                .unwrap_or_else(|| {
                    if accounts.is_empty() {
                        String::new()
                    } else if let Some(first_note) =
                        accounts.first().map(|a| a.status_note.as_str())
                        && !first_note.is_empty()
                    {
                        first_note.to_string()
                    } else {
                        "Not read yet".to_string()
                    }
                });

            // why: a plan is only as usable as its tightest primary coding window, ignoring optional code-review side quotas
            let constrained_left_pct = pooled_five_hour_left_pct
                .into_iter()
                .chain(pooled_weekly_left_pct)
                .chain(
                    pooled_buckets
                        .iter()
                        .filter(|b| b.id != "codex-code-review")
                        .filter_map(|b| b.left_pct),
                )
                .min()
                .or_else(|| pooled_buckets.iter().filter_map(|b| b.left_pct).min());
            let utilization_pct = constrained_left_pct.map_or(0, |left| 100u8.saturating_sub(left));

            let window_label = match plan {
                ProviderPlan::Claude => "5h & weekly",
                ProviderPlan::Codex => "5h & weekly",
                ProviderPlan::Gemini => "Model quota pools",
                ProviderPlan::Grok => "7-day weekly",
                ProviderPlan::OpenCode => "Console credits",
                ProviderPlan::OpenCodeGo => "5h, weekly & monthly",
                ProviderPlan::OpenRouter => "Prepaid credits",
            };

            let headroom_note = if accounts.is_empty() {
                "Not connected".to_string()
            } else if let Some(left) = constrained_left_pct {
                if left <= 15 {
                    "Low remaining quota - prefer another plan or seat".to_string()
                } else if left <= 45 {
                    "Moderate headroom remaining".to_string()
                } else {
                    "Plenty of headroom available".to_string()
                }
            } else if available {
                "Not read yet - click Refresh Live or start a session".to_string()
            } else {
                "CLI not detected locally".to_string()
            };

            out.push(PlanUsageSummary {
                plan,
                display_name: plan.display_name().to_string(),
                available,
                utilization_pct,
                window_label: window_label.to_string(),
                total_tokens,
                cache_hit_pct,
                estimated_cost_micros,
                active_agents: acc.active_agents,
                headroom_note,
                account_count,
                pooled_five_hour_left_pct,
                pooled_weekly_left_pct,
                lowest_account_note,
                usage_buckets: pooled_buckets,
                accounts,
            });
        }
        Ok(out)
    }

    pub fn get_worker_diff_and_logs(
        &self,
        principal: &Principal,
        worker_id: &WorkerId,
    ) -> Result<(Worker, String, Vec<String>), CaptainError> {
        let worker = self.get_worker(principal, worker_id)?;
        let conn = self.read_conn();
        let (diff_cache, logs_json): (String, String) = conn
            .query_row(
                "SELECT diff_cache, logs_json FROM workers WHERE workspace_id = ?1 AND id = ?2",
                params![principal.workspace_id.as_str(), worker_id.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(map_sql_err)?;
        let logs: Vec<String> = serde_json::from_str(&logs_json).unwrap_or_default();
        Ok((worker, diff_cache, logs))
    }

    pub fn resolve_authorized_worker_subtree(
        &self,
        principal: &Principal,
        target_worker_id: &WorkerId,
    ) -> Result<(Worker, Vec<Worker>), CaptainError> {
        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;

        let (target, subtree) =
            load_and_authorize_worker_subtree_tx(&tx, principal, target_worker_id, now)?;
        tx.commit().map_err(map_sql_err)?;
        Ok((target, subtree))
    }

    pub fn abort_worker_subtree(
        &self,
        principal: &Principal,
        target_worker_id: &WorkerId,
        note: &str,
    ) -> Result<(Worker, Vec<WorkerId>), CaptainError> {
        let now = self.clock.now();
        let clean_note = sanitize_user_text("note", note, 400)?;
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;

        let (target, subtree) =
            load_and_authorize_worker_subtree_tx(&tx, principal, target_worker_id, now)?;
        let subtree_ids: Vec<WorkerId> = subtree.iter().map(|w| w.id.clone()).collect();
        revoke_worker_tokens_tx(&tx, &principal.workspace_id, &subtree_ids, now.unix_secs())?;

        let mut stopped_ids = Vec::new();
        for node in &subtree {
            if !node.state.is_terminal() {
                tx.execute(
                    "UPDATE workers SET state = 'aborted', session_id = NULL, cache_ttl_secs = NULL, cache_touched_at = NULL, last_turn_cache_read_tokens = 0, last_turn_cache_write_tokens = 0, last_turn_input_tokens = 0, updated_at = ?1 WHERE workspace_id = ?2 AND id = ?3",
                    params![now.unix_secs(), principal.workspace_id.as_str(), node.id.as_str()],
                )
                .map_err(map_sql_err)?;
                let ev_summary = if clean_note.is_empty() {
                    format!("{} spun down", node.name)
                } else {
                    format!("{}: {clean_note}", node.name)
                };
                insert_event_tx(
                    &tx,
                    &principal.workspace_id,
                    Some(&target.mission_id),
                    Some(&node.id),
                    principal.actor_type,
                    &principal.actor_id,
                    "worker.aborted",
                    &ev_summary,
                    now,
                )?;
                stopped_ids.push(node.id.clone());
            }
            dismiss_open_inbox_items_tx(
                &tx,
                &principal.workspace_id,
                &target.mission_id,
                Some(&node.id),
                now,
            )?;
        }
        recompute_overlaps_tx(&tx, &principal.workspace_id, &target.mission_id)?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "worker.stop_subtree",
            target.id.as_str(),
            &format!("stopped {} crewmate(s): {clean_note}", stopped_ids.len()),
            now,
        )?;
        let updated_target = fetch_worker_tx(&tx, &principal.workspace_id, &target.id)?;
        tx.commit().map_err(map_sql_err)?;
        Ok((updated_target, stopped_ids))
    }

    pub fn destroy_worker_subtree(
        &self,
        principal: &Principal,
        target_worker_id: &WorkerId,
    ) -> Result<(MissionId, Vec<WorkerId>), CaptainError> {
        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;

        let (target, subtree) =
            load_and_authorize_worker_subtree_tx(&tx, principal, target_worker_id, now)?;
        let deleted_ids: Vec<WorkerId> = subtree.iter().map(|w| w.id.clone()).collect();
        revoke_worker_tokens_tx(&tx, &principal.workspace_id, &deleted_ids, now.unix_secs())?;

        for wid in &deleted_ids {
            tx.execute(
                "DELETE FROM chat_messages WHERE workspace_id = ?1 AND room_worker_id = ?2",
                params![principal.workspace_id.as_str(), wid.as_str()],
            )
            .map_err(map_sql_err)?;
            tx.execute(
                "DELETE FROM inbox_items WHERE workspace_id = ?1 AND worker_id = ?2",
                params![principal.workspace_id.as_str(), wid.as_str()],
            )
            .map_err(map_sql_err)?;
            tx.execute(
                "DELETE FROM pins WHERE workspace_id = ?1 AND scope = 'worker' AND worker_id = ?2",
                params![principal.workspace_id.as_str(), wid.as_str()],
            )
            .map_err(map_sql_err)?;
            tx.execute(
                "DELETE FROM skill_attachments WHERE workspace_id = ?1 AND scope = 'worker' AND target_id = ?2",
                params![principal.workspace_id.as_str(), wid.as_str()],
            )
            .map_err(map_sql_err)?;
            tx.execute(
                "DELETE FROM workers WHERE workspace_id = ?1 AND id = ?2",
                params![principal.workspace_id.as_str(), wid.as_str()],
            )
            .map_err(map_sql_err)?;
        }
        recompute_overlaps_tx(&tx, &principal.workspace_id, &target.mission_id)?;
        insert_event_tx(
            &tx,
            &principal.workspace_id,
            Some(&target.mission_id),
            Some(&target.id),
            principal.actor_type,
            &principal.actor_id,
            "worker.destroyed",
            &format!(
                "Destroyed {} and {} nested crewmate(s)",
                target.name,
                deleted_ids.len().saturating_sub(1)
            ),
            now,
        )?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "worker.destroy_subtree",
            target.id.as_str(),
            &format!("destroyed {} crewmate(s)", deleted_ids.len()),
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;
        Ok((target.mission_id, deleted_ids))
    }

    pub fn post_spindown_handoff_to_parent(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
        parent_worker_id: Option<&WorkerId>,
        from_worker: &Worker,
        summary: &str,
    ) -> Result<(), CaptainError> {
        let now = self.clock.now();
        let body = sanitize_user_text(
            "body",
            &format!(
                "[Spin-down handoff from {}]\n{}",
                from_worker.name,
                summary.trim()
            ),
            MAX_MESSAGE_BODY_BYTES,
        )?;
        let msg_id = format!("chat-{}", &Uuid::new_v4().simple().to_string()[..10]);
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        let parent_name: String = if let Some(pid) = parent_worker_id {
            tx.query_row(
                "SELECT CASE WHEN name <> '' THEN name ELSE title END FROM workers WHERE workspace_id = ?1 AND id = ?2",
                params![workspace_id.as_str(), pid.as_str()],
                |r| r.get(0),
            )
            .unwrap_or_else(|_| "Parent".to_string())
        } else {
            tx.query_row(
                "SELECT captain_name FROM missions WHERE workspace_id = ?1 AND id = ?2",
                params![workspace_id.as_str(), mission_id.as_str()],
                |r| r.get(0),
            )
            .unwrap_or_else(|_| "Captain".to_string())
        };
        tx.execute(
            "INSERT INTO chat_messages (id, workspace_id, mission_id, room_worker_id, from_worker_id, from_mission_id, to_worker_id, to_mission_id, sender_name, sender_role, recipient_name, relation, body, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                msg_id,
                workspace_id.as_str(),
                mission_id.as_str(),
                parent_worker_id.map(WorkerId::as_str),
                Some(from_worker.id.as_str()),
                Some(mission_id.as_str()),
                parent_worker_id.map(WorkerId::as_str),
                Some(mission_id.as_str()),
                from_worker.name,
                "worker",
                parent_name,
                ChatRelation::ParentChild.as_str(),
                body,
                now.unix_secs(),
            ],
        )
        .map_err(map_sql_err)?;
        tx.commit().map_err(map_sql_err)?;
        Ok(())
    }

    pub fn post_crewmate_failure_to_parent(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
        parent_worker_id: Option<&WorkerId>,
        worker_id: &WorkerId,
        worker_name: &str,
        error_summary: &str,
    ) -> Result<(), CaptainError> {
        let now = self.clock.now();
        let body = sanitize_user_text(
            "body",
            &format!(
                "[Crewmate failed: {} ({})]\n{}",
                worker_name,
                worker_id.as_str(),
                error_summary.trim()
            ),
            4096,
        )?;
        let msg_id = format!("chat-{}", &Uuid::new_v4().simple().to_string()[..10]);
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        let parent_name: String = if let Some(pid) = parent_worker_id {
            tx.query_row(
                "SELECT CASE WHEN name <> '' THEN name ELSE title END FROM workers WHERE workspace_id = ?1 AND id = ?2",
                params![workspace_id.as_str(), pid.as_str()],
                |r| r.get(0),
            )
            .unwrap_or_else(|_| "Parent".to_string())
        } else {
            tx.query_row(
                "SELECT captain_name FROM missions WHERE workspace_id = ?1 AND id = ?2",
                params![workspace_id.as_str(), mission_id.as_str()],
                |r| r.get(0),
            )
            .unwrap_or_else(|_| "Captain".to_string())
        };
        tx.execute(
            "INSERT INTO chat_messages (id, workspace_id, mission_id, room_worker_id, from_worker_id, from_mission_id, to_worker_id, to_mission_id, sender_name, sender_role, recipient_name, relation, body, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'worker', ?10, ?11, ?12, ?13)",
            params![
                msg_id,
                workspace_id.as_str(),
                mission_id.as_str(),
                parent_worker_id.map(WorkerId::as_str),
                worker_id.as_str(),
                mission_id.as_str(),
                parent_worker_id.map(WorkerId::as_str),
                mission_id.as_str(),
                worker_name,
                parent_name,
                ChatRelation::ParentChild.as_str(),
                body,
                now.unix_secs(),
            ],
        )
        .map_err(map_sql_err)?;
        insert_event_tx(
            &tx,
            workspace_id,
            Some(mission_id),
            Some(worker_id),
            ActorType::Worker,
            worker_name,
            "worker.failed",
            &format!(
                "{worker_name} failed: {}",
                truncate_chars(error_summary, 120)
            ),
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;
        Ok(())
    }

    pub fn transition_worker(
        &self,
        principal: &Principal,
        worker_id: &WorkerId,
        transition: WorkerTransition,
        note: Option<&str>,
    ) -> Result<Worker, CaptainError> {
        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;

        let row: Option<(String, String)> = tx
            .query_row(
                "SELECT mission_id, state FROM workers WHERE workspace_id = ?1 AND id = ?2",
                params![principal.workspace_id.as_str(), worker_id.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(map_sql_err)?;
        let Some((mid_raw, state_raw)) = row else {
            return Err(CaptainError::new(
                ErrorCode::NotFound,
                format!("Worker '{}' not found.", worker_id.as_str()),
                "Run `captain worker list` to see valid worker IDs.",
            ));
        };
        let mission_id = MissionId::parse(&mid_raw)?;
        if let Err(err) = principal.require_mission_access(&mission_id) {
            insert_audit_tx(
                &tx,
                &principal.workspace_id,
                principal.actor_type,
                &principal.actor_id,
                "worker.transition_denied",
                worker_id.as_str(),
                &err.message,
                now,
            )?;
            tx.commit().map_err(map_sql_err)?;
            return Err(err);
        }

        let current = WorkerState::parse(&state_raw)?;
        let next = match apply_worker_transition(current, transition, principal) {
            Ok(s) => s,
            Err(err) => {
                insert_audit_tx(
                    &tx,
                    &principal.workspace_id,
                    principal.actor_type,
                    &principal.actor_id,
                    "worker.transition_denied",
                    worker_id.as_str(),
                    &err.message,
                    now,
                )?;
                tx.commit().map_err(map_sql_err)?;
                return Err(err);
            }
        };

        let summary = note
            .map(|n| truncate_chars(n, 240))
            .unwrap_or_else(|| format!("transitioned to {}", next.as_str()));
        tx.execute(
            "UPDATE workers SET state = ?1, last_summary = ?2, updated_at = ?3 WHERE workspace_id = ?4 AND id = ?5",
            params![
                next.as_str(),
                summary,
                now.unix_secs(),
                principal.workspace_id.as_str(),
                worker_id.as_str(),
            ],
        )
        .map_err(map_sql_err)?;
        if next.is_terminal() {
            recompute_overlaps_tx(&tx, &principal.workspace_id, &mission_id)?;
        }
        insert_event_tx(
            &tx,
            &principal.workspace_id,
            Some(&mission_id),
            Some(worker_id),
            principal.actor_type,
            &principal.actor_id,
            &format!("worker.{}", next.as_str()),
            &summary,
            now,
        )?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            &format!("worker.{transition:?}").to_ascii_lowercase(),
            worker_id.as_str(),
            &format!("{} -> {}", current.as_str(), next.as_str()),
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;
        drop(conn);
        self.get_worker(principal, worker_id)
    }

    #[allow(clippy::too_many_lines)]
    pub fn reassign_worker_parent(
        &self,
        principal: &Principal,
        target_worker_id: &WorkerId,
        new_parent_worker_id: Option<&WorkerId>,
    ) -> Result<(Worker, Option<WorkerId>, usize), CaptainError> {
        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;

        let target = fetch_worker_tx(&tx, &principal.workspace_id, target_worker_id)?;
        if target.state.is_terminal() {
            return Err(CaptainError::new(
                ErrorCode::Conflict,
                format!(
                    "Cannot reassign '{}' because it is '{}'.",
                    target.name,
                    target.state.as_str()
                ),
                "Only active crewmates can be reassigned.",
            ));
        }

        let sql_all = format!(
            "SELECT {WORKER_SELECT_COLS} FROM workers WHERE workspace_id = ?1 AND mission_id = ?2"
        );
        let mut stmt = tx.prepare(&sql_all).map_err(map_sql_err)?;
        let mut by_id: BTreeMap<WorkerId, Worker> = BTreeMap::new();
        let mut children_by_parent: BTreeMap<WorkerId, Vec<WorkerId>> = BTreeMap::new();
        let rows = stmt
            .query_map(
                params![principal.workspace_id.as_str(), target.mission_id.as_str()],
                map_worker_row,
            )
            .map_err(map_sql_err)?;
        for r in rows {
            let w = r.map_err(map_sql_err)??;
            if let Some(ref pid) = w.parent_worker_id {
                children_by_parent
                    .entry(pid.clone())
                    .or_default()
                    .push(w.id.clone());
            }
            by_id.insert(w.id.clone(), w);
        }
        drop(stmt);

        let mut target_ancestors = Vec::new();
        let mut seen_anc = BTreeSet::new();
        let mut cur_p = target.parent_worker_id.clone();
        while let Some(anc_id) = cur_p {
            if !seen_anc.insert(anc_id.clone()) {
                break;
            }
            target_ancestors.push(anc_id.clone());
            cur_p = by_id.get(&anc_id).and_then(|w| w.parent_worker_id.clone());
        }

        let mut subtree_ids = Vec::new();
        let mut seen_sub = BTreeSet::new();
        let mut queue = std::collections::VecDeque::new();
        queue.push_back(target.id.clone());
        while let Some(wid) = queue.pop_front() {
            if !seen_sub.insert(wid.clone()) {
                continue;
            }
            subtree_ids.push(wid.clone());
            if let Some(kids) = children_by_parent.get(&wid) {
                for kid in kids {
                    queue.push_back(kid.clone());
                }
            }
        }

        let (new_depth, new_parent_ancestors, new_parent_label) = if let Some(np_id) =
            new_parent_worker_id
        {
            if seen_sub.contains(np_id) {
                return Err(CaptainError::new(
                    ErrorCode::Conflict,
                    format!(
                        "Cannot assign '{}' under itself or one of its own descendants ('{}').",
                        target.name,
                        np_id.as_str()
                    ),
                    "Choose a parent crewmate outside this crewmate's subtree, or omit --parent to assign under the Captain.",
                ));
            }
            let Some(np) = by_id.get(np_id) else {
                return Err(CaptainError::new(
                    ErrorCode::NotFound,
                    format!(
                        "Target parent crewmate '{}' not found in mission '{}'.",
                        np_id.as_str(),
                        target.mission_id.as_str()
                    ),
                    "Pass a valid active crewmate ID from the same Captain.",
                ));
            };
            if np.state.is_terminal() {
                return Err(CaptainError::new(
                    ErrorCode::Conflict,
                    format!(
                        "Cannot assign '{}' under '{}' because '{}' is '{}'.",
                        target.name,
                        np.name,
                        np.name,
                        np.state.as_str()
                    ),
                    "Choose an active parent crewmate or omit --parent to assign under the Captain.",
                ));
            }
            let mut np_ancestors = Vec::new();
            let mut seen_np = BTreeSet::new();
            let mut cur_np = np.parent_worker_id.clone();
            while let Some(anc_id) = cur_np {
                if !seen_np.insert(anc_id.clone()) {
                    break;
                }
                np_ancestors.push(anc_id.clone());
                cur_np = by_id.get(&anc_id).and_then(|w| w.parent_worker_id.clone());
            }
            (
                np.depth.max(1).saturating_add(1),
                np_ancestors,
                np.name.clone(),
            )
        } else {
            (1u32, Vec::new(), "Captain".to_string())
        };

        principal.require_waterfall_reassign(
            &target.mission_id,
            &target.id,
            &target_ancestors,
            new_parent_worker_id,
            &new_parent_ancestors,
        )?;

        let previous_parent = target.parent_worker_id.clone();
        let depth_delta = i64::from(new_depth) - i64::from(target.depth.max(1));

        tx.execute(
            "UPDATE workers SET parent_worker_id = ?1, depth = ?2, updated_at = ?3 WHERE workspace_id = ?4 AND id = ?5",
            params![
                new_parent_worker_id.map(WorkerId::as_str),
                i64::from(new_depth),
                now.unix_secs(),
                principal.workspace_id.as_str(),
                target.id.as_str(),
            ],
        )
        .map_err(map_sql_err)?;

        if depth_delta != 0 {
            for desc_id in subtree_ids.iter().skip(1) {
                if let Some(desc) = by_id.get(desc_id) {
                    let next_d = (i64::from(desc.depth.max(1)) + depth_delta).max(1);
                    tx.execute(
                        "UPDATE workers SET depth = ?1, updated_at = ?2 WHERE workspace_id = ?3 AND id = ?4",
                        params![
                            next_d,
                            now.unix_secs(),
                            principal.workspace_id.as_str(),
                            desc_id.as_str(),
                        ],
                    )
                    .map_err(map_sql_err)?;
                }
            }
        }

        insert_event_tx(
            &tx,
            &principal.workspace_id,
            Some(&target.mission_id),
            Some(&target.id),
            principal.actor_type,
            &principal.actor_id,
            "worker.reassigned",
            &format!(
                "Assigned {} under {} (depth {}, {} node(s) updated)",
                target.name,
                new_parent_label,
                new_depth,
                subtree_ids.len()
            ),
            now,
        )?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "worker.reassign",
            target.id.as_str(),
            &format!(
                "{} -> {} (depth {})",
                previous_parent.as_ref().map_or("captain", WorkerId::as_str),
                new_parent_worker_id.map_or("captain", WorkerId::as_str),
                new_depth
            ),
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;
        drop(conn);
        let updated = self.get_worker(principal, &target.id)?;
        Ok((updated, previous_parent, subtree_ids.len()))
    }

    pub fn update_worker_session_and_log(
        &self,
        workspace_id: &WorkspaceId,
        worker_id: &WorkerId,
        session_id: Option<&str>,
        log_line: Option<&str>,
        summary: Option<&str>,
    ) -> Result<(), CaptainError> {
        let now = self.clock.now().unix_secs();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        if let Some(sid) = session_id {
            tx.execute(
                "UPDATE workers SET cache_ttl_secs = CASE WHEN session_id <> ?1 THEN NULL ELSE cache_ttl_secs END, cache_touched_at = CASE WHEN session_id <> ?1 THEN NULL ELSE cache_touched_at END, last_turn_cache_read_tokens = CASE WHEN session_id <> ?1 THEN 0 ELSE last_turn_cache_read_tokens END, last_turn_cache_write_tokens = CASE WHEN session_id <> ?1 THEN 0 ELSE last_turn_cache_write_tokens END, last_turn_input_tokens = CASE WHEN session_id <> ?1 THEN 0 ELSE last_turn_input_tokens END, session_id = ?1, updated_at = ?2 WHERE workspace_id = ?3 AND id = ?4",
                params![sid, now, workspace_id.as_str(), worker_id.as_str()],
            )
            .map_err(map_sql_err)?;
        }
        if let Some(line) = log_line {
            let existing: String = tx
                .query_row(
                    "SELECT logs_json FROM workers WHERE workspace_id = ?1 AND id = ?2",
                    params![workspace_id.as_str(), worker_id.as_str()],
                    |r| r.get(0),
                )
                .map_err(map_sql_err)?;
            let mut logs: Vec<String> = serde_json::from_str(&existing).unwrap_or_default();
            logs.push(truncate_chars(line, 512));
            if logs.len() > 200 {
                let drain = logs.len().saturating_sub(200);
                logs.drain(0..drain);
            }
            let encoded = serde_json::to_string(&logs).map_err(map_json_err)?;
            tx.execute(
                "UPDATE workers SET logs_json = ?1, updated_at = ?2 WHERE workspace_id = ?3 AND id = ?4",
                params![encoded, now, workspace_id.as_str(), worker_id.as_str()],
            )
            .map_err(map_sql_err)?;
        }
        if let Some(sum) = summary {
            tx.execute(
                "UPDATE workers SET last_summary = ?1, updated_at = ?2 WHERE workspace_id = ?3 AND id = ?4",
                params![truncate_chars(sum, 240), now, workspace_id.as_str(), worker_id.as_str()],
            )
            .map_err(map_sql_err)?;
        }
        tx.commit().map_err(map_sql_err)?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_worker_diff(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
        worker_id: &WorkerId,
        lines_added: u32,
        lines_removed: u32,
        touched_files: &[String],
        diff_text: &str,
    ) -> Result<Vec<WorkerId>, CaptainError> {
        let now = self.clock.now().unix_secs();
        let files_changed = u32::try_from(touched_files.len()).unwrap_or(u32::MAX);
        let touched_json = serde_json::to_string(touched_files).map_err(map_json_err)?;
        let bounded_diff = truncate_chars(diff_text, 131_072);

        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        tx.execute(
            "UPDATE workers SET files_changed = ?1, lines_added = ?2, lines_removed = ?3, touched_files_json = ?4, diff_cache = ?5, updated_at = ?6 WHERE workspace_id = ?7 AND id = ?8",
            params![
                i64::from(files_changed),
                i64::from(lines_added),
                i64::from(lines_removed),
                touched_json,
                bounded_diff,
                now,
                workspace_id.as_str(),
                worker_id.as_str(),
            ],
        )
        .map_err(map_sql_err)?;
        let overlaps = recompute_overlaps_tx(&tx, workspace_id, mission_id)?;
        tx.commit().map_err(map_sql_err)?;
        Ok(overlaps.get(worker_id).cloned().unwrap_or_default())
    }

    pub fn ask_inbox(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        worker_id: Option<&WorkerId>,
        kind: InboxKind,
        question: &str,
    ) -> Result<InboxItem, CaptainError> {
        principal.require_scope(Scope::InboxAsk)?;
        principal.require_mission_access(mission_id)?;
        let clean_q = sanitize_user_text("question", question, 4096)?;
        let inbox_id = InboxId::parse(&format!(
            "inb-{}",
            &Uuid::new_v4().simple().to_string()[..8]
        ))?;
        let now = self.clock.now();

        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;

        let mission_exists: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM missions WHERE workspace_id = ?1 AND id = ?2",
                params![principal.workspace_id.as_str(), mission_id.as_str()],
                |r| r.get(0),
            )
            .map_err(map_sql_err)?;
        if mission_exists == 0 {
            return Err(CaptainError::new(
                ErrorCode::NotFound,
                format!("Mission '{}' not found.", mission_id.as_str()),
                "Pass a valid mission_id.",
            ));
        }

        if let Some(wid) = worker_id {
            let state_raw: Option<String> = tx
                .query_row(
                    "SELECT state FROM workers WHERE workspace_id = ?1 AND id = ?2 AND mission_id = ?3",
                    params![principal.workspace_id.as_str(), wid.as_str(), mission_id.as_str()],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sql_err)?;
            if let Some(sr) = state_raw
                && WorkerState::parse(&sr)? == WorkerState::Running
                && kind == InboxKind::Question
            {
                tx.execute(
                    "UPDATE workers SET state = 'needs_human', last_summary = ?1, updated_at = ?2 WHERE workspace_id = ?3 AND id = ?4",
                    params![
                        truncate_chars(&clean_q, 240),
                        now.unix_secs(),
                        principal.workspace_id.as_str(),
                        wid.as_str(),
                    ],
                )
                .map_err(map_sql_err)?;
            }
        }

        tx.execute(
            "INSERT INTO inbox_items (id, workspace_id, mission_id, worker_id, kind, question, status, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'open', ?7)",
            params![
                inbox_id.as_str(),
                principal.workspace_id.as_str(),
                mission_id.as_str(),
                worker_id.map(WorkerId::as_str),
                kind.as_str(),
                clean_q,
                now.unix_secs(),
            ],
        )
        .map_err(map_sql_err)?;
        insert_event_tx(
            &tx,
            &principal.workspace_id,
            Some(mission_id),
            worker_id,
            principal.actor_type,
            &principal.actor_id,
            "inbox.asked",
            &truncate_chars(&clean_q, 160),
            now,
        )?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "inbox.ask",
            inbox_id.as_str(),
            kind.as_str(),
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;

        Ok(InboxItem {
            id: inbox_id,
            workspace_id: principal.workspace_id.clone(),
            mission_id: mission_id.clone(),
            worker_id: worker_id.cloned(),
            kind,
            question: clean_q,
            reply: None,
            status: InboxStatus::Open,
            created_at: now,
            answered_at: None,
        })
    }

    pub fn list_inbox(
        &self,
        principal: &Principal,
        mission_id: Option<&MissionId>,
        only_open: bool,
    ) -> Result<Vec<InboxItem>, CaptainError> {
        principal.require_scope(Scope::InboxRead)?;
        let conn = self.read_conn();
        let sql = match (mission_id.is_some(), only_open) {
            (true, true) => {
                "SELECT id, workspace_id, mission_id, worker_id, kind, question, reply, status, created_at, answered_at FROM inbox_items WHERE workspace_id = ?1 AND mission_id = ?2 AND status = 'open' ORDER BY created_at DESC LIMIT 200"
            }
            (true, false) => {
                "SELECT id, workspace_id, mission_id, worker_id, kind, question, reply, status, created_at, answered_at FROM inbox_items WHERE workspace_id = ?1 AND mission_id = ?2 ORDER BY created_at DESC LIMIT 200"
            }
            (false, true) => {
                "SELECT id, workspace_id, mission_id, worker_id, kind, question, reply, status, created_at, answered_at FROM inbox_items WHERE workspace_id = ?1 AND status = 'open' ORDER BY created_at DESC LIMIT 200"
            }
            (false, false) => {
                "SELECT id, workspace_id, mission_id, worker_id, kind, question, reply, status, created_at, answered_at FROM inbox_items WHERE workspace_id = ?1 ORDER BY created_at DESC LIMIT 200"
            }
        };
        let mut stmt = conn.prepare_cached(sql).map_err(map_sql_err)?;
        let mut out = Vec::new();
        if let Some(mid) = mission_id {
            let rows = stmt
                .query_map(
                    params![principal.workspace_id.as_str(), mid.as_str()],
                    map_inbox_row,
                )
                .map_err(map_sql_err)?;
            for r in rows {
                out.push(r.map_err(map_sql_err)??);
            }
        } else {
            let rows = stmt
                .query_map(params![principal.workspace_id.as_str()], map_inbox_row)
                .map_err(map_sql_err)?;
            for r in rows {
                out.push(r.map_err(map_sql_err)??);
            }
        }
        Ok(out)
    }

    pub fn reply_inbox(
        &self,
        principal: &Principal,
        inbox_id: &InboxId,
        reply: &str,
    ) -> Result<(InboxItem, Option<WorkerId>), CaptainError> {
        principal.require_scope(Scope::InboxReply)?;
        let clean_reply = sanitize_user_text("reply", reply, 4096)?;
        let now = self.clock.now();

        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;

        let existing: Option<InboxItem> = tx
            .query_row(
                "SELECT id, workspace_id, mission_id, worker_id, kind, question, reply, status, created_at, answered_at FROM inbox_items WHERE workspace_id = ?1 AND id = ?2",
                params![principal.workspace_id.as_str(), inbox_id.as_str()],
                map_inbox_row,
            )
            .optional()
            .map_err(map_sql_err)?
            .transpose()?;
        let Some(mut item) = existing else {
            return Err(CaptainError::new(
                ErrorCode::NotFound,
                format!("Inbox item '{}' not found.", inbox_id.as_str()),
                "Run `helmroom inbox list` to see open inbox items.",
            ));
        };
        if item.status != InboxStatus::Open {
            return Err(CaptainError::new(
                ErrorCode::Conflict,
                format!(
                    "Inbox item '{}' is already {}.",
                    inbox_id.as_str(),
                    item.status.as_str()
                ),
                "Use `captain worker steer` to send additional instructions.",
            ));
        }

        tx.execute(
            "UPDATE inbox_items SET reply = ?1, status = 'answered', answered_at = ?2 WHERE workspace_id = ?3 AND id = ?4",
            params![clean_reply, now.unix_secs(), principal.workspace_id.as_str(), inbox_id.as_str()],
        )
        .map_err(map_sql_err)?;

        let mut resumed_worker = None;
        if let Some(wid) = &item.worker_id {
            let state_raw: Option<String> = tx
                .query_row(
                    "SELECT state FROM workers WHERE workspace_id = ?1 AND id = ?2",
                    params![principal.workspace_id.as_str(), wid.as_str()],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sql_err)?;
            if let Some(sr) = state_raw
                && WorkerState::parse(&sr)? == WorkerState::NeedsHuman
            {
                tx.execute(
                    "UPDATE workers SET state = 'running', last_summary = ?1, updated_at = ?2 WHERE workspace_id = ?3 AND id = ?4",
                    params![
                        format!("resumed with reply: {}", truncate_chars(&clean_reply, 160)),
                        now.unix_secs(),
                        principal.workspace_id.as_str(),
                        wid.as_str(),
                    ],
                )
                .map_err(map_sql_err)?;
                resumed_worker = Some(wid.clone());
            }
        }

        insert_event_tx(
            &tx,
            &principal.workspace_id,
            Some(&item.mission_id),
            item.worker_id.as_ref(),
            principal.actor_type,
            &principal.actor_id,
            "inbox.answered",
            &truncate_chars(&clean_reply, 160),
            now,
        )?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "inbox.reply",
            inbox_id.as_str(),
            "answered inbox item",
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;

        item.reply = Some(clean_reply);
        item.status = InboxStatus::Answered;
        item.answered_at = Some(now);
        Ok((item, resumed_worker))
    }

    pub fn list_events_since(
        &self,
        principal: &Principal,
        since_seq: i64,
        limit: usize,
    ) -> Result<Vec<Event>, CaptainError> {
        principal.require_scope(Scope::MissionRead)?;
        Self::events_on_conn(&self.read_conn(), &principal.workspace_id, since_seq, limit)
    }

    /// A missing cursor means history was pruned or belongs to another workspace.
    /// Sequence numbers are global, so gaps between two retained rows are normal.
    pub fn replay_events(
        &self,
        workspace: &WorkspaceId,
        since_seq: i64,
        limit: usize,
    ) -> Result<Option<Vec<Event>>, CaptainError> {
        let mut conn = self.read_conn();
        let tx = conn.transaction().map_err(map_sql_err)?;
        if since_seq != 0 {
            let retained: bool = tx
                .prepare_cached(
                    "SELECT EXISTS(SELECT 1 FROM events WHERE workspace_id=?1 AND seq=?2)",
                )
                .map_err(map_sql_err)?
                .query_row(params![workspace.as_str(), since_seq], |r| r.get(0))
                .map_err(map_sql_err)?;
            if !retained {
                return Ok(None);
            }
        }
        let page = Self::events_on_conn(&tx, workspace, since_seq, limit)?;
        tx.commit().map_err(map_sql_err)?;
        Ok(Some(page))
    }

    fn events_on_conn(
        conn: &Connection,
        workspace: &WorkspaceId,
        since_seq: i64,
        limit: usize,
    ) -> Result<Vec<Event>, CaptainError> {
        let cap = i64::try_from(limit.min(500)).unwrap_or(500);
        let mut stmt = conn
            .prepare_cached(
                "SELECT seq, workspace_id, mission_id, worker_id, actor_type, actor_id, kind, summary, created_at FROM events WHERE workspace_id = ?1 AND seq > ?2 ORDER BY seq ASC LIMIT ?3",
            )
            .map_err(map_sql_err)?;
        let rows = stmt
            .query_map(params![workspace.as_str(), since_seq, cap], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, String>(7)?,
                    r.get::<_, i64>(8)?,
                ))
            })
            .map_err(map_sql_err)?;
        let mut out = Vec::with_capacity(limit.min(32));
        for row in rows {
            let (seq, ws_raw, mid_raw, wid_raw, actor_type, actor_id, kind, summary, created) =
                row.map_err(map_sql_err)?;
            out.push(Event {
                seq,
                workspace_id: WorkspaceId::parse(&ws_raw)?,
                mission_id: mid_raw.as_deref().map(MissionId::parse).transpose()?,
                worker_id: wid_raw.as_deref().map(WorkerId::parse).transpose()?,
                actor_type,
                actor_id,
                kind,
                summary,
                created_at: Timestamp::from_unix_secs(created),
                run_status: None,
            });
        }
        Ok(out)
    }

    pub fn list_audit(
        &self,
        principal: &Principal,
        limit: usize,
    ) -> Result<Vec<AuditEntry>, CaptainError> {
        principal.require_scope(Scope::AdminAudit)?;
        let cap = i64::try_from(limit.min(500)).unwrap_or(500);
        let conn = self.read_conn();
        let mut stmt = conn
            .prepare_cached(
                "SELECT seq, workspace_id, actor_type, actor_id, action, target_id, summary, created_at FROM audit_log WHERE workspace_id = ?1 ORDER BY seq DESC LIMIT ?2",
            )
            .map_err(map_sql_err)?;
        let rows = stmt
            .query_map(params![principal.workspace_id.as_str(), cap], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, i64>(7)?,
                ))
            })
            .map_err(map_sql_err)?;
        let mut out = Vec::new();
        for row in rows {
            let (seq, ws_raw, actor_type, actor_id, action, target_id, summary, created) =
                row.map_err(map_sql_err)?;
            out.push(AuditEntry {
                seq,
                workspace_id: WorkspaceId::parse(&ws_raw)?,
                actor_type,
                actor_id,
                action,
                target_id,
                summary,
                created_at: Timestamp::from_unix_secs(created),
            });
        }
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn append_event(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: Option<&MissionId>,
        worker_id: Option<&WorkerId>,
        actor_type: ActorType,
        actor_id: &str,
        kind: &str,
        summary: &str,
    ) -> Result<(), CaptainError> {
        self.append_linked_event(
            workspace_id,
            mission_id,
            worker_id,
            actor_type,
            actor_id,
            kind,
            summary,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn append_linked_event(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: Option<&MissionId>,
        worker_id: Option<&WorkerId>,
        actor_type: ActorType,
        actor_id: &str,
        kind: &str,
        summary: &str,
        message_id: Option<&str>,
    ) -> Result<(), CaptainError> {
        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        insert_event_tx(
            &tx,
            workspace_id,
            mission_id,
            worker_id,
            actor_type,
            actor_id,
            kind,
            summary,
            now,
        )?;
        if let Some(id) = message_id {
            let seq = tx.last_insert_rowid();
            self.commit_chat_event(tx, seq, id, None)
        } else {
            tx.commit().map_err(map_sql_err)
        }
    }

    // A publisher on a different connection may see the event as soon as
    // COMMIT returns. Hold the link lock across that boundary so it can never
    // pick the wrong message from a busy room, even with identical timestamps.
    pub(crate) fn commit_chat_event(
        &self,
        tx: rusqlite::Transaction<'_>,
        seq: i64,
        id: &str,
        mirror_id: Option<&str>,
    ) -> Result<(), CaptainError> {
        let mut links = self.live_chat.lock();
        tx.commit().map_err(map_sql_err)?;
        links.insert(seq, (id.to_owned(), mirror_id.map(str::to_owned)));
        if links.len() > 4096 {
            links.pop_first();
        }
        Ok(())
    }

    /// Look up the primary row by its exact ID. The mirrored copy, if present,
    /// has a separate cursor even though both copies share the same body.
    pub fn live_chat_message(
        &self,
        principal: &Principal,
        seq: i64,
    ) -> Result<Option<(ChatMessage, Option<String>)>, CaptainError> {
        if principal.require_scope(Scope::MissionRead).is_err() {
            principal.require_scope(Scope::WorkerRead)?;
        }
        let Some((id, mirror)) = self.live_chat.lock().get(&seq).cloned() else {
            return Ok(None);
        };
        static SQL: LazyLock<String> = LazyLock::new(|| {
            format!("SELECT {CHAT_SELECT_COLS} FROM chat_messages WHERE workspace_id=?1 AND id=?2")
        });
        let conn = self.read_conn();
        let Some(mut msg) = conn
            .prepare_cached(&SQL)
            .map_err(map_sql_err)?
            .query_row(params![principal.workspace_id.as_str(), id], map_chat_row)
            .optional()
            .map_err(map_sql_err)?
            .transpose()?
        else {
            return Ok(None);
        };
        Self::hydrate_chat_cards_on_conn(
            &conn,
            &principal.workspace_id,
            std::slice::from_mut(&mut msg),
        );
        drop(conn);
        self.hydrate_chat_attachments(&mut msg);
        Ok(Some((msg, mirror)))
    }

    pub fn record_audit(
        &self,
        workspace_id: &WorkspaceId,
        actor_type: ActorType,
        actor_id: &str,
        action: &str,
        target_id: &str,
        summary: &str,
    ) -> Result<(), CaptainError> {
        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        insert_audit_tx(
            &tx,
            workspace_id,
            actor_type,
            actor_id,
            action,
            target_id,
            summary,
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;
        Ok(())
    }

    #[must_use]
    pub fn shared_workspace_dir(&self, mission_id: &MissionId) -> PathBuf {
        let base = self
            .db_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        base.join("shared").join(mission_id.as_str())
    }

    #[must_use]
    pub fn runs_dir(&self) -> PathBuf {
        let base = self
            .db_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        base.join("runs")
    }

    pub fn create_agent_run(&self, req: &NewAgentRun) -> Result<PersistentAgentRun, CaptainError> {
        let id = format!("run-{}", &Uuid::new_v4().simple().to_string()[..12]);
        let now = self.clock.now();
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO agent_runs (id, workspace_id, mission_id, worker_id, actor_name, provider, model, program, workdir, reply_dest_json, had_session, steer_message, status, pid, stdout_path, stderr_path, exit_path, started_at, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, 'queued', NULL, '', '', '', NULL, ?13, ?13)",
            params![
                id,
                req.workspace_id.as_str(),
                req.mission_id.as_str(),
                req.worker_id.as_ref().map(WorkerId::as_str),
                req.actor_name,
                req.provider.id(),
                req.model,
                req.program,
                req.workdir,
                req.reply_dest_json,
                i64::from(req.had_session),
                req.steer_message.as_deref(),
                now.unix_secs(),
            ],
        )
        .map_err(map_sql_err)?;
        Ok(PersistentAgentRun {
            id,
            workspace_id: req.workspace_id.clone(),
            mission_id: req.mission_id.clone(),
            worker_id: req.worker_id.clone(),
            actor_name: req.actor_name.clone(),
            provider: req.provider,
            model: req.model.clone(),
            program: req.program.clone(),
            workdir: req.workdir.clone(),
            reply_dest_json: req.reply_dest_json.clone(),
            had_session: req.had_session,
            steer_message: req.steer_message.clone(),
            status: "queued".to_string(),
            pid: None,
            stdout_path: String::new(),
            stderr_path: String::new(),
            exit_path: String::new(),
            started_at: None,
            created_at: now,
            updated_at: now,
        })
    }

    pub fn mark_agent_run_running(
        &self,
        run_id: &str,
        pid: u32,
        stdout_path: &str,
        stderr_path: &str,
        exit_path: &str,
    ) -> Result<(), CaptainError> {
        let now = self.clock.now().unix_secs();
        let conn = self.conn.lock();
        // why: a stop can land between creating the run and starting its process, and it must win
        conn.execute(
            "UPDATE agent_runs SET status = 'running', pid = ?1, stdout_path = ?2, stderr_path = ?3, exit_path = ?4, started_at = COALESCE(started_at, ?5), updated_at = ?5 WHERE id = ?6 AND status <> 'cancelled'",
            params![
                i64::from(pid),
                stdout_path,
                stderr_path,
                exit_path,
                now,
                run_id,
            ],
        )
        .map_err(map_sql_err)?;
        Ok(())
    }

    pub fn finish_agent_run(&self, run_id: &str, status: &str) -> Result<(), CaptainError> {
        let now = self.clock.now().unix_secs();
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE agent_runs SET status = ?1, updated_at = ?2 WHERE id = ?3 AND status <> 'cancelled'",
            params![status, now, run_id],
        )
        .map_err(map_sql_err)?;
        Ok(())
    }

    #[must_use]
    pub fn is_agent_run_cancelled(&self, run_id: &str) -> bool {
        let conn = self.read_conn();
        conn.query_row(
            "SELECT status FROM agent_runs WHERE id = ?1",
            params![run_id],
            |r| r.get::<_, String>(0),
        )
        .is_ok_and(|s| s == "cancelled")
    }

    pub fn cancel_agent_runs_for_workers(
        &self,
        worker_ids: &[WorkerId],
    ) -> Result<Vec<u32>, CaptainError> {
        if worker_ids.is_empty() {
            return Ok(Vec::new());
        }
        let now = self.clock.now().unix_secs();
        let conn = self.conn.lock();
        let mut pids = Vec::new();
        for wid in worker_ids {
            let mut stmt = conn
                .prepare(
                    "SELECT pid FROM agent_runs WHERE worker_id = ?1 AND status IN ('queued', 'running')",
                )
                .map_err(map_sql_err)?;
            let rows = stmt
                .query_map(params![wid.as_str()], |r| r.get::<_, Option<i64>>(0))
                .map_err(map_sql_err)?;
            for row in rows {
                if let Some(pid_i) = row.map_err(map_sql_err)?
                    && let Ok(pid_u) = u32::try_from(pid_i)
                    && pid_u > 0
                {
                    pids.push(pid_u);
                }
            }
            drop(stmt);
            conn.execute(
                "UPDATE agent_runs SET status = 'cancelled', updated_at = ?1 WHERE worker_id = ?2 AND status IN ('queued', 'running')",
                params![now, wid.as_str()],
            )
            .map_err(map_sql_err)?;
        }
        Ok(pids)
    }

    pub fn cancel_agent_runs_for_captain(
        &self,
        mission_id: &MissionId,
    ) -> Result<Vec<u32>, CaptainError> {
        let now = self.clock.now().unix_secs();
        let conn = self.conn.lock();
        let mut pids = Vec::new();
        {
            let mut stmt = conn
                .prepare(
                    "SELECT pid FROM agent_runs WHERE mission_id = ?1 AND worker_id IS NULL AND status IN ('queued', 'running')",
                )
                .map_err(map_sql_err)?;
            let rows = stmt
                .query_map(params![mission_id.as_str()], |r| r.get::<_, Option<i64>>(0))
                .map_err(map_sql_err)?;
            for row in rows {
                if let Some(pid_i) = row.map_err(map_sql_err)?
                    && let Ok(pid_u) = u32::try_from(pid_i)
                    && pid_u > 0
                {
                    pids.push(pid_u);
                }
            }
        }
        conn.execute(
            "UPDATE agent_runs SET status = 'cancelled', updated_at = ?1 WHERE mission_id = ?2 AND worker_id IS NULL AND status IN ('queued', 'running')",
            params![now, mission_id.as_str()],
        )
        .map_err(map_sql_err)?;
        Ok(pids)
    }

    pub fn list_unfinished_agent_runs(&self) -> Result<Vec<PersistentAgentRun>, CaptainError> {
        let conn = self.read_conn();
        let mut stmt = conn
            .prepare_cached(
                "SELECT id, workspace_id, mission_id, worker_id, actor_name, provider, model, program, workdir, reply_dest_json, had_session, steer_message, status, pid, stdout_path, stderr_path, exit_path, started_at, created_at, updated_at FROM agent_runs WHERE status IN ('running', 'queued') ORDER BY created_at ASC LIMIT 256",
            )
            .map_err(map_sql_err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, String>(7)?,
                    r.get::<_, String>(8)?,
                    r.get::<_, String>(9)?,
                    r.get::<_, i64>(10)?,
                    r.get::<_, Option<String>>(11)?,
                    r.get::<_, String>(12)?,
                    r.get::<_, Option<i64>>(13)?,
                    r.get::<_, String>(14)?,
                    r.get::<_, String>(15)?,
                    r.get::<_, String>(16)?,
                    r.get::<_, Option<i64>>(17)?,
                    r.get::<_, i64>(18)?,
                    r.get::<_, i64>(19)?,
                ))
            })
            .map_err(map_sql_err)?;
        let mut out = Vec::new();
        for row in rows {
            let (
                id,
                ws_s,
                mid_s,
                wid_opt,
                actor_name,
                prov_s,
                model,
                program,
                workdir,
                reply_dest_json,
                had_sess_i,
                steer_message,
                status,
                pid_opt,
                stdout_path,
                stderr_path,
                exit_path,
                started_opt,
                created,
                updated,
            ) = row.map_err(map_sql_err)?;
            let Ok(workspace_id) = WorkspaceId::parse(&ws_s) else {
                continue;
            };
            let Ok(mission_id) = MissionId::parse(&mid_s) else {
                continue;
            };
            let worker_id = match wid_opt {
                Some(raw) if !raw.trim().is_empty() => WorkerId::parse(&raw).ok(),
                _ => None,
            };
            let provider = ProviderPlan::parse(&prov_s).unwrap_or(ProviderPlan::Claude);
            let pid = pid_opt
                .and_then(|v| u32::try_from(v).ok())
                .filter(|&v| v > 0);
            out.push(PersistentAgentRun {
                id,
                workspace_id,
                mission_id,
                worker_id,
                actor_name,
                provider,
                model,
                program,
                workdir,
                reply_dest_json,
                had_session: had_sess_i != 0,
                steer_message,
                status,
                pid,
                stdout_path,
                stderr_path,
                exit_path,
                started_at: started_opt.map(Timestamp::from_unix_secs),
                created_at: Timestamp::from_unix_secs(created),
                updated_at: Timestamp::from_unix_secs(updated),
            });
        }
        Ok(out)
    }

    pub fn list_shared_files(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
    ) -> Result<Vec<SharedFileMeta>, CaptainError> {
        let (files, _folders) = self.list_shared_workspace(principal, mission_id)?;
        Ok(files)
    }

    pub fn list_shared_workspace(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
    ) -> Result<(Vec<SharedFileMeta>, Vec<String>), CaptainError> {
        let (files, folders, _total, _truncated) =
            self.list_shared_workspace_with_stats(principal, mission_id)?;
        Ok((files, folders))
    }

    /// Joins files found on disk with their recorded author and readers, looking up only those paths.
    fn attach_shared_file_metadata(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        disk_map: BTreeMap<String, (u64, i64)>,
    ) -> Result<Vec<SharedFileMeta>, CaptainError> {
        if disk_map.is_empty() {
            return Ok(Vec::new());
        }
        let paths: Vec<&str> = disk_map.keys().map(String::as_str).collect();
        let mut authors: BTreeMap<String, (String, i64)> = BTreeMap::new();
        let conn = self.read_conn();
        for chunk in paths.chunks(SHARED_PATH_LOOKUP_CHUNK) {
            let mut stmt = conn
                .prepare_cached(&shared_authors_query(chunk.len()))
                .map_err(map_sql_err)?;
            let rows = stmt
                .query_map(shared_path_params(principal, mission_id, chunk), |r| {
                    Ok((r.get(0)?, (r.get(1)?, r.get(2)?)))
                })
                .map_err(map_sql_err)?;
            for row in rows {
                let (path, author) = row.map_err(map_sql_err)?;
                authors.insert(path, author);
            }
            // Do not displace hot statements with hundreds of partial IN lists.
            if chunk.len() != SHARED_PATH_LOOKUP_CHUNK {
                stmt.discard();
            }
        }
        let mut readers = load_shared_file_readers(&conn, principal, mission_id, &paths)?;
        drop(conn);
        Ok(disk_map
            .into_iter()
            .map(|(path, (size_bytes, disk_mtime))| {
                let (updated_by, updated_at) = authors.remove(&path).map_or_else(
                    || ("agent".to_string(), disk_mtime),
                    |(by, db_ts)| (by, db_ts.max(disk_mtime)),
                );
                SharedFileMeta {
                    read_by: readers.remove(&path).unwrap_or_default(),
                    path,
                    size_bytes,
                    updated_by,
                    updated_at: Timestamp::from_unix_secs(updated_at),
                }
            })
            .collect())
    }

    /// Lists recorded files in path order, for missions whose shared directory is missing from disk.
    fn list_recorded_shared_files(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        limit: Option<usize>,
    ) -> Result<Vec<SharedFileMeta>, CaptainError> {
        let sealed = self.sealed_vault_paths_for_principal(principal, mission_id)?;
        let limit = limit.map_or(-1, |n| i64::try_from(n).unwrap_or(i64::MAX));
        let conn = self.read_conn();
        let mut stmt = conn
            .prepare(
                "SELECT path, size_bytes, updated_by, updated_at FROM shared_files WHERE workspace_id = ?1 AND mission_id = ?2 ORDER BY path ASC LIMIT ?3",
            )
            .map_err(map_sql_err)?;
        let mut files = stmt
            .query_map(
                params![principal.workspace_id.as_str(), mission_id.as_str(), limit],
                |r| {
                    Ok(SharedFileMeta {
                        path: r.get(0)?,
                        size_bytes: u64::try_from(r.get::<_, i64>(1)?).unwrap_or(0),
                        updated_by: r.get(2)?,
                        updated_at: Timestamp::from_unix_secs(r.get(3)?),
                        read_by: Vec::new(),
                    })
                },
            )
            .map_err(map_sql_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(map_sql_err)?;
        files.retain(|f| !inside_sealed_vault(&sealed, &f.path));
        let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        let mut readers = load_shared_file_readers(&conn, principal, mission_id, &paths)?;
        for file in &mut files {
            file.read_by = readers.remove(&file.path).unwrap_or_default();
        }
        Ok(files)
    }

    pub fn list_shared_workspace_preview(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        max_files: usize,
    ) -> Result<(Vec<SharedFileMeta>, Vec<String>), CaptainError> {
        principal.require_scope(Scope::WorkspaceRead)?;
        principal.require_mission_access(mission_id)?;
        let disk_root = self.shared_workspace_dir(mission_id);
        if !disk_root.is_dir() {
            let files = self.list_recorded_shared_files(principal, mission_id, Some(max_files))?;
            return Ok((files, Vec::new()));
        }
        let sealed = self.sealed_vault_paths_for_principal(principal, mission_id)?;
        let (disk_map, folders, _hit_cap) =
            scan_shared_workspace_disk_bounded(&disk_root, max_files, 64, &sealed, None);
        let files = self.attach_shared_file_metadata(principal, mission_id, disk_map)?;
        Ok((files, folders))
    }

    pub fn list_shared_dir_entries(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        raw_dir: &str,
    ) -> Result<(Vec<SharedFileMeta>, Vec<String>), CaptainError> {
        principal.require_scope(Scope::WorkspaceRead)?;
        principal.require_mission_access(mission_id)?;
        let clean_dir = raw_dir.trim().trim_matches('/');
        let validated_prefix = if clean_dir.is_empty() {
            String::new()
        } else {
            let p = validate_shared_rel_path(clean_dir)?;
            self.enforce_sealed_vault_access(principal, mission_id, &p)?;
            p
        };
        let sealed_vaults = self.sealed_vault_paths_for_principal(principal, mission_id)?;
        let disk_root = self.shared_workspace_dir(mission_id);
        if validated_prefix.is_empty() && !disk_root.is_dir() {
            let files = self.list_recorded_shared_files(
                principal,
                mission_id,
                Some(MAX_RECORDED_FILES_WITHOUT_DISK),
            )?;
            return Ok((files, Vec::new()));
        }
        let mut files = BTreeMap::new();
        let mut folders = BTreeSet::new();

        // why: the folder is listed through the workspace's directory handle, so a link cannot make this list a folder outside it
        let entries = match ScopedDir::open(&disk_root).and_then(|dir| dir.list(&validated_prefix))
        {
            Ok(entries) => entries,
            Err(err) if err.is_refusal() => {
                return Err(CaptainError::new(
                    ErrorCode::Forbidden,
                    "Folder escapes the mission shared workspace.",
                    "Use a relative path inside the mission shared directory.",
                ));
            }
            Err(_) => Vec::new(),
        };
        for entry in entries {
            if entry.name.is_empty() || entry.name.starts_with('.') {
                continue;
            }
            let rel = if validated_prefix.is_empty() {
                entry.name
            } else {
                format!("{validated_prefix}/{}", entry.name)
            };
            let Ok(clean_rel) = validate_shared_rel_path(&rel) else {
                continue;
            };
            if sealed_vaults
                .iter()
                .any(|v| helmroom_core::progress::is_path_inside_vault(&clean_rel, v))
            {
                continue;
            }
            if entry.is_dir {
                folders.insert(clean_rel);
            } else {
                files.insert(clean_rel, (entry.len, entry.mtime_secs));
            }
        }
        let files = self.attach_shared_file_metadata(principal, mission_id, files)?;
        Ok((files, folders.into_iter().collect()))
    }

    /// Check access even when a conditional browse will not load the listing.
    /// The shared directory name contains a mission ID but no workspace ID.
    pub fn check_workspace_browse_access(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
    ) -> Result<(), CaptainError> {
        principal.require_scope(Scope::WorkspaceRead)?;
        principal.require_mission_access(mission_id)?;
        let exists: bool = self
            .read_conn()
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM missions WHERE workspace_id = ?1 AND id = ?2)",
            )
            .map_err(map_sql_err)?
            .query_row(
                params![principal.workspace_id.as_str(), mission_id.as_str()],
                |r| r.get(0),
            )
            .map_err(map_sql_err)?;
        if !exists {
            return Err(CaptainError::new(
                ErrorCode::NotFound,
                "Mission not found.",
                "Choose a mission in your workspace.",
            ));
        }
        Ok(())
    }

    pub fn list_shared_workspace_adaptive(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        eager_limit: usize,
    ) -> Result<(Vec<SharedFileMeta>, Vec<String>, usize, bool), CaptainError> {
        // Reserve part of the switch budget for the root and author lookups.
        self.browse_with_budget(
            principal,
            mission_id,
            eager_limit,
            Duration::from_millis(12),
        )
    }

    fn browse_with_budget(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        eager_limit: usize,
        budget: Duration,
    ) -> Result<(Vec<SharedFileMeta>, Vec<String>, usize, bool), CaptainError> {
        principal.require_scope(Scope::WorkspaceRead)?;
        principal.require_mission_access(mission_id)?;
        let disk_root = self.shared_workspace_dir(mission_id);
        if !disk_root.is_dir() {
            let files =
                self.list_recorded_shared_files(principal, mission_id, Some(eager_limit))?;
            let total = if files.len() < eager_limit {
                files.len()
            } else {
                self.count_recorded_shared_files(principal, mission_id)?
            };
            let lazy = total > files.len();
            return Ok((files, Vec::new(), total, lazy));
        }
        // Only an adaptive browse may abandon the tree for a root-only listing.
        let sealed = self.sealed_vault_paths_for_principal(principal, mission_id)?;
        let deadline = Instant::now() + budget;
        let (disk_map, folders, hit_cap) = scan_shared_workspace_disk_bounded(
            &disk_root,
            eager_limit,
            eager_limit,
            &sealed,
            Some(deadline),
        );
        if hit_cap {
            let (root_files, root_folders) =
                self.list_shared_dir_entries(principal, mission_id, "")?;
            let count = root_files.len();
            return Ok((root_files, root_folders, count, true));
        }
        let files = self.attach_shared_file_metadata(principal, mission_id, disk_map)?;
        let total = files.len();
        Ok((files, folders, total, false))
    }

    fn count_recorded_shared_files(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
    ) -> Result<usize, CaptainError> {
        let count: i64 = self
            .read_conn()
            .query_row(
                "SELECT COUNT(*) FROM shared_files WHERE workspace_id = ?1 AND mission_id = ?2",
                params![principal.workspace_id.as_str(), mission_id.as_str()],
                |r| r.get(0),
            )
            .map_err(map_sql_err)?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    pub fn search_shared_workspace(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        raw_query: &str,
        max_matches: usize,
    ) -> Result<(Vec<SharedFileMeta>, Vec<String>, bool), CaptainError> {
        principal.require_scope(Scope::WorkspaceRead)?;
        principal.require_mission_access(mission_id)?;
        let needle = raw_query.trim().to_ascii_lowercase();
        if needle.is_empty() {
            let (files, folders, _total, lazy) =
                self.list_shared_workspace_adaptive(principal, mission_id, 600)?;
            return Ok((files, folders, lazy));
        }
        let sealed_vaults = self.sealed_vault_paths_for_principal(principal, mission_id)?;
        let disk_root = self.shared_workspace_dir(mission_id);
        let mut files = BTreeMap::new();
        let mut folders = BTreeSet::new();
        let mut truncated = false;

        if disk_root.is_dir() {
            let mut visited_entries: usize = 0;
            let mut queue: std::collections::VecDeque<(PathBuf, String, usize)> =
                std::collections::VecDeque::from([(disk_root, String::new(), 0)]);
            while let Some((dir, prefix, depth)) = queue.pop_front() {
                if files.len() >= max_matches || visited_entries >= 150_000 {
                    truncated = true;
                    break;
                }
                let Ok(entries) = fs::read_dir(&dir) else {
                    continue;
                };
                for entry in entries.flatten() {
                    visited_entries += 1;
                    if files.len() >= max_matches || visited_entries >= 150_000 {
                        truncated = true;
                        break;
                    }
                    let file_name = entry.file_name();
                    let Some(name) = file_name.to_str() else {
                        continue;
                    };
                    if name.is_empty() || name.starts_with('.') {
                        continue;
                    }
                    let path = entry.path();
                    let Ok(meta) = fs::symlink_metadata(&path) else {
                        continue;
                    };
                    if meta.file_type().is_symlink() {
                        continue;
                    }
                    let rel = if prefix.is_empty() {
                        name.to_string()
                    } else {
                        format!("{prefix}/{name}")
                    };
                    let Ok(clean_rel) = validate_shared_rel_path(&rel) else {
                        continue;
                    };
                    if sealed_vaults
                        .iter()
                        .any(|v| helmroom_core::progress::is_path_inside_vault(&clean_rel, v))
                    {
                        continue;
                    }
                    if meta.is_dir() {
                        if is_ignored_workspace_dir(name) {
                            continue;
                        }
                        if clean_rel.to_ascii_lowercase().contains(&needle) {
                            folders.insert(clean_rel.clone());
                        }
                        if depth < 48 {
                            queue.push_back((path, clean_rel, depth + 1));
                        }
                    } else if meta.is_file() && clean_rel.to_ascii_lowercase().contains(&needle) {
                        let mtime = meta
                            .modified()
                            .ok()
                            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                            .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
                        files.insert(clean_rel, (meta.len(), mtime));
                    }
                }
            }
        }
        let files = self.attach_shared_file_metadata(principal, mission_id, files)?;
        Ok((files, folders.into_iter().collect(), truncated))
    }

    /// Lists a mission's shared workspace in full, up to `MAX_LISTED_WORKSPACE_FILES` files. A larger workspace
    /// comes back marked as truncated, nearest files first, and is browsed a folder at a time or searched.
    pub fn list_shared_workspace_with_stats(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
    ) -> Result<(Vec<SharedFileMeta>, Vec<String>, usize, bool), CaptainError> {
        self.list_shared_workspace_capped(
            principal,
            mission_id,
            MAX_LISTED_WORKSPACE_FILES,
            MAX_LISTED_WORKSPACE_FOLDERS,
        )
    }

    pub(crate) fn list_shared_workspace_capped(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        max_files: usize,
        max_folders: usize,
    ) -> Result<(Vec<SharedFileMeta>, Vec<String>, usize, bool), CaptainError> {
        principal.require_scope(Scope::WorkspaceRead)?;
        principal.require_mission_access(mission_id)?;
        let sealed_vaults = self.sealed_vault_paths_for_principal(principal, mission_id)?;
        let disk_root = self.shared_workspace_dir(mission_id);
        let (files, folders, truncated) = if disk_root.is_dir() {
            // why: an agent's checkout can hold hundreds of thousands of files, and one listing of all of them took hundreds of megabytes that the process then kept
            let (disk_map, folders, truncated) = scan_shared_workspace_disk_bounded(
                &disk_root,
                max_files,
                max_folders,
                &sealed_vaults,
                None,
            );
            let files = self.attach_shared_file_metadata(principal, mission_id, disk_map)?;
            (files, folders, truncated)
        } else {
            let files = self.list_recorded_shared_files(principal, mission_id, None)?;
            (files, Vec::new(), false)
        };
        let total_files = files.len();
        Ok((files, folders, total_files, truncated))
    }

    pub fn list_shared_folders(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
    ) -> Result<Vec<String>, CaptainError> {
        principal.require_scope(Scope::WorkspaceRead)?;
        principal.require_mission_access(mission_id)?;
        let disk_root = self.shared_workspace_dir(mission_id);
        let (_files, folders) = scan_shared_workspace_disk(&disk_root);
        Ok(folders)
    }

    pub fn create_shared_folder(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        raw_path: &str,
    ) -> Result<Vec<String>, CaptainError> {
        principal.require_scope(Scope::WorkspaceWrite)?;
        principal.require_mission_access(mission_id)?;
        let rel = validate_shared_rel_path(raw_path)?;
        let now = self.clock.now();
        {
            let mut conn = self.conn.lock();
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_sql_err)?;
            verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
            let exists: i64 = tx
                .query_row(
                    "SELECT COUNT(*) FROM missions WHERE workspace_id = ?1 AND id = ?2",
                    params![principal.workspace_id.as_str(), mission_id.as_str()],
                    |r| r.get(0),
                )
                .map_err(map_sql_err)?;
            if exists == 0 {
                return Err(CaptainError::new(
                    ErrorCode::NotFound,
                    format!("Captain '{}' not found.", mission_id.as_str()),
                    "Create a Captain before creating workspace folders.",
                ));
            }
            // why: the folder is made through the workspace's directory handle, so the check and the creation are one step
            let disk_root = self.shared_workspace_dir(mission_id);
            open_shared_workspace_for_write(&disk_root, &rel)?
                .create_dir_all(&rel)
                .map_err(|err| shared_write_error(&rel, "creating shared folder", &err))?;
            insert_event_tx(
                &tx,
                &principal.workspace_id,
                Some(mission_id),
                principal.worker_scope.as_ref(),
                principal.actor_type,
                &principal.actor_id,
                "workspace.updated",
                &format!("created shared folder {rel}"),
                now,
            )?;
            tx.commit().map_err(map_sql_err)?;
        }
        self.list_shared_folders(principal, mission_id)
    }

    pub fn record_shared_file_read(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
        raw_path: &str,
        reader_name: &str,
    ) -> Result<(), CaptainError> {
        let Ok(rel) = validate_shared_rel_path(raw_path) else {
            return Ok(());
        };
        let clean_reader = reader_name.trim();
        if clean_reader.is_empty() {
            return Ok(());
        }
        let now = self.clock.now().unix_secs();
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO shared_file_reads (workspace_id, mission_id, path, reader_name, read_at) VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT(workspace_id, mission_id, path, reader_name) DO UPDATE SET read_at = excluded.read_at",
            params![
                workspace_id.as_str(),
                mission_id.as_str(),
                rel,
                clean_reader,
                now
            ],
        )
        .map_err(map_sql_err)?;
        Ok(())
    }

    pub fn record_disk_file_author(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
        raw_path: &str,
        author_name: &str,
        size_bytes: u64,
        mtime: i64,
    ) -> Result<(), CaptainError> {
        let Ok(rel) = validate_shared_rel_path(raw_path) else {
            return Ok(());
        };
        let clean_author = author_name.trim();
        if clean_author.is_empty() {
            return Ok(());
        }
        let ts = if mtime > 0 {
            mtime
        } else {
            self.clock.now().unix_secs()
        };
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO shared_files (workspace_id, mission_id, path, content, size_bytes, updated_by, updated_at) VALUES (?1, ?2, ?3, '', ?4, ?5, ?6) ON CONFLICT(workspace_id, mission_id, path) DO UPDATE SET size_bytes = excluded.size_bytes, updated_by = excluded.updated_by, updated_at = excluded.updated_at",
            params![
                workspace_id.as_str(),
                mission_id.as_str(),
                rel,
                i64::try_from(size_bytes).unwrap_or(i64::MAX),
                clean_author,
                ts,
            ],
        )
        .map_err(map_sql_err)?;
        Ok(())
    }

    pub fn read_shared_file(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        raw_path: &str,
    ) -> Result<SharedFile, CaptainError> {
        principal.require_scope(Scope::WorkspaceRead)?;
        principal.require_mission_access(mission_id)?;
        let rel = validate_shared_rel_path(raw_path)?;
        self.enforce_sealed_vault_access(principal, mission_id, &rel)?;
        let (db_row, mut read_by) = {
            let conn = self.conn.lock();
            if matches!(principal.actor_type, ActorType::Captain | ActorType::Worker) {
                let reader_name = resolve_principal_display_name(&conn, principal, mission_id);
                let _ = conn.execute(
                    "INSERT INTO shared_file_reads (workspace_id, mission_id, path, reader_name, read_at) VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT(workspace_id, mission_id, path, reader_name) DO UPDATE SET read_at = excluded.read_at",
                    params![
                        principal.workspace_id.as_str(),
                        mission_id.as_str(),
                        rel,
                        reader_name,
                        self.clock.now().unix_secs(),
                    ],
                );
            }
            let row: Option<(String, i64, String, i64)> = conn
                .query_row(
                    "SELECT content, size_bytes, updated_by, updated_at FROM shared_files WHERE workspace_id = ?1 AND mission_id = ?2 AND path = ?3",
                    params![principal.workspace_id.as_str(), mission_id.as_str(), rel],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()
                .map_err(map_sql_err)?;
            let mut r_stmt = conn
                .prepare(
                    "SELECT reader_name FROM shared_file_reads WHERE workspace_id = ?1 AND mission_id = ?2 AND path = ?3 ORDER BY read_at ASC, reader_name ASC",
                )
                .map_err(map_sql_err)?;
            let r_rows = r_stmt
                .query_map(
                    params![principal.workspace_id.as_str(), mission_id.as_str(), rel],
                    |r| r.get::<_, String>(0),
                )
                .map_err(map_sql_err)?;
            let mut readers = Vec::new();
            for r in r_rows {
                readers.push(r.map_err(map_sql_err)?);
            }
            (row, readers)
        };

        let mime_type = infer_shared_file_mime(&rel).to_string();
        let is_binary_ext = is_binary_shared_extension(&rel);
        let disk_root = self.shared_workspace_dir(mission_id);
        if let Some(opened) = open_shared_disk_file(&disk_root, &rel) {
            const MAX_INLINE_TEXT_BYTES: u64 = 4 * 1024 * 1024;
            const MAX_TRUNCATED_TEXT_PREFIX_BYTES: u64 = 256 * 1024;
            let disk_len = opened.len;
            let disk_mtime = opened.mtime_secs();
            let read_failed = |err: std::io::Error| {
                CaptainError::new(
                    ErrorCode::Internal,
                    format!("Failed reading shared file '{rel}': {err}"),
                    "Verify permissions on the shared workspace directory.",
                )
            };
            let (updated_by, updated_at) = match db_row {
                Some((_, _, by, db_ts)) => (by, db_ts.max(disk_mtime)),
                None => ("agent".to_string(), disk_mtime),
            };
            read_by.dedup();
            if is_binary_ext {
                return Ok(SharedFile {
                    mission_id: mission_id.clone(),
                    path: rel,
                    content: String::new(),
                    size_bytes: disk_len,
                    updated_by,
                    updated_at: Timestamp::from_unix_secs(updated_at),
                    read_by,
                    is_binary: true,
                    content_truncated: false,
                    mime_type,
                });
            }
            if disk_len > MAX_INLINE_TEXT_BYTES {
                let buf = opened
                    .read_prefix(MAX_TRUNCATED_TEXT_PREFIX_BYTES)
                    .map_err(read_failed)?;
                if let Some(prefix) = decode_utf8_prefix(&buf) {
                    return Ok(SharedFile {
                        mission_id: mission_id.clone(),
                        path: rel,
                        content: prefix,
                        size_bytes: disk_len,
                        updated_by,
                        updated_at: Timestamp::from_unix_secs(updated_at),
                        read_by,
                        is_binary: false,
                        content_truncated: true,
                        mime_type,
                    });
                }
                return Ok(SharedFile {
                    mission_id: mission_id.clone(),
                    path: rel,
                    content: String::new(),
                    size_bytes: disk_len,
                    updated_by,
                    updated_at: Timestamp::from_unix_secs(updated_at),
                    read_by,
                    is_binary: true,
                    content_truncated: false,
                    mime_type,
                });
            }
            // why: the size limit was checked on this same handle, so a file swapped in later cannot be read past it
            let bytes = opened
                .read_prefix(MAX_INLINE_TEXT_BYTES)
                .map_err(read_failed)?;
            match String::from_utf8(bytes) {
                Ok(content) => {
                    return Ok(SharedFile {
                        mission_id: mission_id.clone(),
                        path: rel,
                        size_bytes: u64::try_from(content.len()).unwrap_or(disk_len),
                        content,
                        updated_by,
                        updated_at: Timestamp::from_unix_secs(updated_at),
                        read_by,
                        is_binary: false,
                        content_truncated: false,
                        mime_type,
                    });
                }
                Err(_) => {
                    return Ok(SharedFile {
                        mission_id: mission_id.clone(),
                        path: rel,
                        content: String::new(),
                        size_bytes: disk_len,
                        updated_by,
                        updated_at: Timestamp::from_unix_secs(updated_at),
                        read_by,
                        is_binary: true,
                        content_truncated: false,
                        mime_type,
                    });
                }
            }
        }

        let Some((content, sz, updated_by, updated_at)) = db_row else {
            return Err(shared_file_absent_error(&disk_root, &rel));
        };
        read_by.dedup();
        Ok(SharedFile {
            mission_id: mission_id.clone(),
            path: rel,
            content,
            size_bytes: u64::try_from(sz.max(0)).unwrap_or(0),
            updated_by,
            updated_at: Timestamp::from_unix_secs(updated_at),
            read_by,
            is_binary: false,
            content_truncated: false,
            mime_type,
        })
    }

    pub fn read_shared_file_bytes(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        raw_path: &str,
    ) -> Result<(Vec<u8>, String), CaptainError> {
        const MAX_RAW_BYTES: u64 = 64 * 1024 * 1024;
        principal.require_scope(Scope::WorkspaceRead)?;
        principal.require_mission_access(mission_id)?;
        let rel = validate_shared_rel_path(raw_path)?;
        self.enforce_sealed_vault_access(principal, mission_id, &rel)?;
        let mime_type = infer_shared_file_mime(&rel).to_string();

        let disk_root = self.shared_workspace_dir(mission_id);
        if let Some(opened) = open_shared_disk_file(&disk_root, &rel) {
            if opened.len > MAX_RAW_BYTES {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    format!("Shared file '{rel}' exceeds 64 MB asset preview limit."),
                    "Open large artifacts directly from the shared workspace folder.",
                ));
            }
            let bytes = opened.read_prefix(MAX_RAW_BYTES).map_err(|err| {
                CaptainError::new(
                    ErrorCode::Internal,
                    format!("Failed reading shared file '{rel}': {err}"),
                    "Verify permissions on the shared workspace directory.",
                )
            })?;
            return Ok((bytes, mime_type));
        }

        let conn = self.read_conn();
        let db_content: Option<String> = conn
            .query_row(
                "SELECT content FROM shared_files WHERE workspace_id = ?1 AND mission_id = ?2 AND path = ?3",
                params![principal.workspace_id.as_str(), mission_id.as_str(), rel],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_sql_err)?;
        drop(conn);
        let Some(content) = db_content else {
            return Err(shared_file_absent_error(&disk_root, &rel));
        };
        Ok((content.into_bytes(), mime_type))
    }

    pub fn resolve_shared_disk_file(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        raw_path: &str,
    ) -> Result<(PathBuf, String, u64, u128), CaptainError> {
        principal.require_scope(Scope::WorkspaceRead)?;
        principal.require_mission_access(mission_id)?;
        let rel = validate_shared_rel_path(raw_path)?;
        self.enforce_sealed_vault_access(principal, mission_id, &rel)?;
        let disk_root = self.shared_workspace_dir(mission_id);
        let not_found = |what: &str| {
            CaptainError::new(
                ErrorCode::NotFound,
                format!("Shared file '{rel}' {what}."),
                "List files in the mission shared workspace first.",
            )
        };
        let escapes = || {
            CaptainError::new(
                ErrorCode::Forbidden,
                "Path escapes the mission shared workspace.",
                "Use a relative path inside the mission shared directory.",
            )
        };
        let scoped = ScopedDir::open(&disk_root).map_err(|_| not_found("not found on disk"))?;
        let opened = scoped.open_regular(&rel).map_err(|err| match err {
            ScopedFsError::Escape | ScopedFsError::InvalidPath => escapes(),
            ScopedFsError::Symlink | ScopedFsError::NotRegular => {
                not_found("is not a regular file")
            }
            _ => not_found("not found on disk"),
        })?;
        // why: transcoders and PDF renderers are separate programs and need a path; it is the real path of the file just opened and checked
        let real_file = scoped.real_path(&rel).map_err(|err| {
            if err.is_refusal() {
                escapes()
            } else {
                not_found("not found on disk")
            }
        })?;
        Ok((real_file, rel, opened.len, opened.mtime_nanos()))
    }

    pub fn open_shared_file_for_download(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        raw_path: &str,
    ) -> Result<OpenSharedFileDownload, CaptainError> {
        principal.require_scope(Scope::WorkspaceRead)?;
        principal.require_mission_access(mission_id)?;
        let rel = validate_shared_rel_path(raw_path)?;
        self.enforce_sealed_vault_access(principal, mission_id, &rel)?;
        let mime_type = infer_shared_file_mime(&rel).to_string();

        let disk_root = self.shared_workspace_dir(mission_id);
        if let Some(opened) = open_shared_disk_file(&disk_root, &rel) {
            return Ok(OpenSharedFileDownload::Disk {
                file: opened.file,
                total_len: opened.len,
                mime_type,
            });
        }

        let (bytes, mime) = self.read_shared_file_bytes(principal, mission_id, raw_path)?;
        Ok(OpenSharedFileDownload::Memory {
            bytes,
            mime_type: mime,
        })
    }

    /// The same authorized source as a download, with a scoped canonical
    /// cache identity. Recorded text without a disk file isn't a raster image.
    pub fn open_shared_image(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        raw_path: &str,
    ) -> Result<Option<SharedImageSource>, CaptainError> {
        let OpenSharedFileDownload::Disk {
            file, total_len, ..
        } = self.open_shared_file_for_download(principal, mission_id, raw_path)?
        else {
            return Ok(None);
        };
        let root = self.shared_workspace_dir(mission_id);
        let rel = validate_shared_rel_path(raw_path)?;
        let path = ScopedDir::open(&root)
            .and_then(|dir| dir.real_path(&rel))
            .map_err(|_| shared_file_absent_error(&root, &rel))?;
        Ok(Some(SharedImageSource {
            path,
            file,
            total_len,
        }))
    }

    pub fn read_shared_file_range(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        raw_path: &str,
        range_header: Option<&str>,
    ) -> Result<SharedFileRangeChunk, CaptainError> {
        principal.require_scope(Scope::WorkspaceRead)?;
        principal.require_mission_access(mission_id)?;
        let rel = validate_shared_rel_path(raw_path)?;
        self.enforce_sealed_vault_access(principal, mission_id, &rel)?;
        let mime_type = infer_shared_file_mime(&rel).to_string();

        let disk_root = self.shared_workspace_dir(mission_id);
        if let Some(opened) = open_shared_disk_file(&disk_root, &rel) {
            return read_open_file_range(opened.file, opened.len, &rel, &mime_type, range_header);
        }

        let (bytes, mime) = self.read_shared_file_bytes(principal, mission_id, raw_path)?;
        let total_len = u64::try_from(bytes.len()).unwrap_or(0);
        if let Some(raw_range) = range_header {
            let Some((start, end)) = parse_http_byte_range(raw_range, total_len) else {
                return Ok(SharedFileRangeChunk {
                    bytes: Vec::new(),
                    mime_type: mime,
                    total_len,
                    range: None,
                    unsatisfiable: true,
                });
            };
            let s = usize::try_from(start).unwrap_or(0);
            let e = usize::try_from(end).unwrap_or(0);
            return Ok(SharedFileRangeChunk {
                bytes: bytes[s..=e].to_vec(),
                mime_type: mime,
                total_len,
                range: Some((start, end)),
                unsatisfiable: false,
            });
        }
        Ok(SharedFileRangeChunk {
            bytes,
            mime_type: mime,
            total_len,
            range: None,
            unsatisfiable: false,
        })
    }

    pub fn write_shared_file(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        raw_path: &str,
        content: &str,
    ) -> Result<SharedFile, CaptainError> {
        principal.require_scope(Scope::WorkspaceWrite)?;
        principal.require_mission_access(mission_id)?;
        let rel = validate_shared_rel_path(raw_path)?;
        self.enforce_sealed_vault_access(principal, mission_id, &rel)?;
        if content.len() > 262_144 {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                "Shared workspace file exceeds 256 KB limit.",
                "Keep shared workspace notes and artifacts concise (under 256 KB).",
            ));
        }
        let now = self.clock.now();
        let size_bytes = u64::try_from(content.len()).unwrap_or(0);

        {
            let conn = self.conn.lock();
            verify_principal_alive_tx(&conn, principal, now.unix_secs())?;
            let exists: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM missions WHERE workspace_id = ?1 AND id = ?2",
                    params![principal.workspace_id.as_str(), mission_id.as_str()],
                    |r| r.get(0),
                )
                .map_err(map_sql_err)?;
            if exists == 0 {
                return Err(CaptainError::new(
                    ErrorCode::NotFound,
                    format!("Captain '{}' not found.", mission_id.as_str()),
                    "Create a Captain before writing shared workspace files.",
                ));
            }
        }
        let disk_root = self.shared_workspace_dir(mission_id);
        open_shared_workspace_for_write(&disk_root, &rel)?
            .write(&rel, content.as_bytes())
            .map_err(|err| shared_write_error(&rel, "writing shared file to disk", &err))?;

        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        let exists: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM missions WHERE workspace_id = ?1 AND id = ?2",
                params![principal.workspace_id.as_str(), mission_id.as_str()],
                |r| r.get(0),
            )
            .map_err(map_sql_err)?;
        if exists == 0 {
            return Err(CaptainError::new(
                ErrorCode::NotFound,
                format!("Captain '{}' not found.", mission_id.as_str()),
                "Create a Captain before writing shared workspace files.",
            ));
        }
        let author_name = resolve_principal_display_name(&tx, principal, mission_id);
        tx.execute(
            "INSERT INTO shared_files (workspace_id, mission_id, path, content, size_bytes, updated_by, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) ON CONFLICT(workspace_id, mission_id, path) DO UPDATE SET content = excluded.content, size_bytes = excluded.size_bytes, updated_by = excluded.updated_by, updated_at = excluded.updated_at",
            params![
                principal.workspace_id.as_str(),
                mission_id.as_str(),
                rel,
                content,
                i64::try_from(size_bytes).unwrap_or(i64::MAX),
                author_name,
                now.unix_secs(),
            ],
        )
        .map_err(map_sql_err)?;
        insert_event_tx(
            &tx,
            &principal.workspace_id,
            Some(mission_id),
            principal.worker_scope.as_ref(),
            principal.actor_type,
            &principal.actor_id,
            "workspace.updated",
            &format!("updated shared file {rel}"),
            now,
        )?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "workspace.write",
            &format!("{}:{rel}", mission_id.as_str()),
            &format!("{size_bytes} bytes"),
            now,
        )?;
        let mut r_stmt = tx
            .prepare(
                "SELECT reader_name FROM shared_file_reads WHERE workspace_id = ?1 AND mission_id = ?2 AND path = ?3 ORDER BY read_at ASC, reader_name ASC",
            )
            .map_err(map_sql_err)?;
        let read_by: Vec<String> = r_stmt
            .query_map(
                params![principal.workspace_id.as_str(), mission_id.as_str(), rel],
                |r| r.get::<_, String>(0),
            )
            .map_err(map_sql_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(map_sql_err)?;
        drop(r_stmt);
        tx.commit().map_err(map_sql_err)?;

        let mime_type = infer_shared_file_mime(&rel).to_string();
        Ok(SharedFile {
            mission_id: mission_id.clone(),
            path: rel,
            content: content.to_string(),
            size_bytes,
            updated_by: author_name,
            updated_at: now,
            read_by,
            is_binary: false,
            content_truncated: false,
            mime_type,
        })
    }

    pub fn upload_shared_attachment(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        filename: &str,
        mime_hint: Option<&str>,
        bytes: &[u8],
    ) -> Result<ChatAttachment, CaptainError> {
        principal.require_scope(Scope::WorkspaceWrite)?;
        principal.require_mission_access(mission_id)?;
        if bytes.len() > MAX_ATTACHMENT_UPLOAD_BYTES {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                "Attachment exceeds 25 MiB upload limit.",
                "Attach a file of 25 MiB or smaller.",
            ));
        }
        let now = self.clock.now();
        {
            let conn = self.conn.lock();
            verify_principal_alive_tx(&conn, principal, now.unix_secs())?;
            let exists: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM missions WHERE workspace_id = ?1 AND id = ?2",
                    params![principal.workspace_id.as_str(), mission_id.as_str()],
                    |r| r.get(0),
                )
                .map_err(map_sql_err)?;
            if exists == 0 {
                return Err(CaptainError::new(
                    ErrorCode::NotFound,
                    format!("Captain '{}' not found.", mission_id.as_str()),
                    "Create a Captain before uploading workspace attachments.",
                ));
            }
        }

        let clean_name = sanitize_attachment_filename(filename, mime_hint);
        let short_hex = random_hex(4)?;
        let raw_rel = format!(
            "attachments/{}-{short_hex}-{clean_name}",
            now.format_compact_utc()
        );
        let rel = validate_shared_rel_path(&raw_rel)?;

        let disk_root = self.shared_workspace_dir(mission_id);
        fs::create_dir_all(&disk_root).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed preparing attachments directory: {err}"),
                "Verify permissions on --data-dir.",
            )
        })?;
        let root_meta = fs::symlink_metadata(&disk_root).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed inspecting shared workspace root: {err}"),
                "Verify permissions on --data-dir.",
            )
        })?;
        if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
            return Err(CaptainError::new(
                ErrorCode::WorktreeEscape,
                "Mission shared workspace root cannot be a symlink.",
                "Ensure the shared workspace directory is a regular directory.",
            ));
        }
        let scoped = ScopedDir::open(&disk_root).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed opening shared workspace root: {err}"),
                "Verify permissions on --data-dir.",
            )
        })?;
        // why: an upload takes no link at all, creates `attachments` from the workspace handle, and refuses to replace an existing file, so a planted link can neither redirect nor receive it
        scoped
            .write_strict(&rel, bytes, true, None)
            .map_err(|err| match err {
                ScopedFsError::Symlink | ScopedFsError::NotDirectory => CaptainError::new(
                    ErrorCode::WorktreeEscape,
                    "Attachments directory cannot be a symlink.",
                    "Ensure <shared_dir>/attachments is a regular directory.",
                ),
                ScopedFsError::Escape | ScopedFsError::InvalidPath => CaptainError::new(
                    ErrorCode::WorktreeEscape,
                    "Uploaded attachment escaped the mission shared workspace.",
                    "Verify the shared workspace directory has no symlinks.",
                ),
                other => CaptainError::new(
                    ErrorCode::Internal,
                    format!("Failed writing attachment to disk: {other}"),
                    "Verify disk space and permissions on --data-dir.",
                ),
            })?;
        let real_file = scoped.real_root().join(&rel);

        let size_bytes = u64::try_from(bytes.len()).unwrap_or(0);
        let mime_type = infer_attachment_mime(&rel, mime_hint);

        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        let exists: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM missions WHERE workspace_id = ?1 AND id = ?2",
                params![principal.workspace_id.as_str(), mission_id.as_str()],
                |r| r.get(0),
            )
            .map_err(map_sql_err)?;
        if exists == 0 {
            let _ = scoped.remove_file_strict(&rel);
            return Err(CaptainError::new(
                ErrorCode::NotFound,
                format!("Captain '{}' not found.", mission_id.as_str()),
                "Create a Captain before uploading workspace attachments.",
            ));
        }
        let author_name = resolve_principal_display_name(&tx, principal, mission_id);
        tx.execute(
            "INSERT INTO shared_files (workspace_id, mission_id, path, content, size_bytes, updated_by, updated_at) VALUES (?1, ?2, ?3, '', ?4, ?5, ?6) ON CONFLICT(workspace_id, mission_id, path) DO UPDATE SET size_bytes = excluded.size_bytes, updated_by = excluded.updated_by, updated_at = excluded.updated_at",
            params![
                principal.workspace_id.as_str(),
                mission_id.as_str(),
                rel,
                i64::try_from(size_bytes).unwrap_or(i64::MAX),
                author_name,
                now.unix_secs(),
            ],
        )
        .map_err(map_sql_err)?;
        insert_event_tx(
            &tx,
            &principal.workspace_id,
            Some(mission_id),
            principal.worker_scope.as_ref(),
            principal.actor_type,
            &principal.actor_id,
            "workspace.updated",
            &format!("uploaded attachment {rel}"),
            now,
        )?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "workspace.upload",
            &format!("{}:{rel}", mission_id.as_str()),
            &format!("{size_bytes} bytes ({mime_type})"),
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;

        Ok(ChatAttachment {
            rel_path: rel,
            name: clean_name,
            mime_type,
            size_bytes,
            abs_path: real_file.display().to_string(),
        })
    }

    fn resolve_chat_attachments_for_mission(
        &self,
        mission_id: &MissionId,
        raw_paths: &[String],
    ) -> Result<Vec<ChatAttachment>, CaptainError> {
        if raw_paths.is_empty() {
            return Ok(Vec::new());
        }
        if raw_paths.len() > MAX_CHAT_ATTACHMENTS {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("A chat message supports at most {MAX_CHAT_ATTACHMENTS} attachments."),
                format!("Attach {MAX_CHAT_ATTACHMENTS} or fewer files per message."),
            ));
        }
        let disk_root = self.shared_workspace_dir(mission_id);
        let scoped = ScopedDir::open(&disk_root).map_err(|_| {
            CaptainError::new(
                ErrorCode::NotFound,
                "Mission shared workspace has no uploaded attachments yet.",
                "Upload attachments via POST /v1/missions/{id}/workspace/upload before attaching them to chat.",
            )
        })?;
        let mut seen = BTreeSet::new();
        let mut out = Vec::with_capacity(raw_paths.len());
        for raw_path in raw_paths {
            let rel = validate_shared_rel_path(raw_path)?;
            if !seen.insert(rel.clone()) {
                continue;
            }
            let escapes = || {
                CaptainError::new(
                    ErrorCode::WorktreeEscape,
                    format!("Attachment '{rel}' escapes the mission shared workspace."),
                    "Use relative paths inside the mission shared workspace.",
                )
            };
            let opened = scoped.open_regular(&rel).map_err(|err| match err {
                ScopedFsError::Symlink => CaptainError::new(
                    ErrorCode::WorktreeEscape,
                    format!("Attachment '{rel}' cannot be a symlink."),
                    "Attach regular files inside the mission shared workspace.",
                ),
                ScopedFsError::NotRegular => CaptainError::new(
                    ErrorCode::InvalidInput,
                    format!("Attachment '{rel}' is not a regular file."),
                    "Attach individual files rather than directories.",
                ),
                ScopedFsError::Escape | ScopedFsError::InvalidPath => escapes(),
                ScopedFsError::NotFound | ScopedFsError::NotDirectory => CaptainError::new(
                    ErrorCode::NotFound,
                    format!("Attachment '{rel}' not found in shared workspace."),
                    "Upload the file to the mission shared workspace before sending it in chat.",
                ),
                other => CaptainError::new(
                    ErrorCode::Internal,
                    format!("Failed resolving attachment '{rel}': {other}"),
                    "Verify permissions on the shared workspace directory.",
                ),
            })?;
            let real_file = scoped.real_path(&rel).map_err(|err| {
                if err.is_refusal() {
                    escapes()
                } else {
                    CaptainError::new(
                        ErrorCode::Internal,
                        format!("Failed resolving attachment '{rel}': {err}"),
                        "Verify permissions on the shared workspace directory.",
                    )
                }
            })?;
            out.push(ChatAttachment {
                name: extract_attachment_display_name(&rel),
                mime_type: infer_attachment_mime(&rel, None),
                size_bytes: opened.len,
                abs_path: real_file.display().to_string(),
                rel_path: rel,
            });
        }
        Ok(out)
    }

    fn hydrate_chat_attachments(&self, msg: &mut ChatMessage) {
        if msg.attachments.is_empty() {
            return;
        }
        let disk_root = self.shared_workspace_dir(&msg.mission_id);
        let mut scoped: Option<Option<ScopedDir>> = None;
        for att in &mut msg.attachments {
            if att.abs_path.is_empty() {
                // why: the path shown to an agent must not be one a link leads out of the workspace
                let real = scoped
                    .get_or_insert_with(|| ScopedDir::open(&disk_root).ok())
                    .as_ref()
                    .and_then(|dir| dir.real_path(&att.rel_path).ok());
                att.abs_path = real
                    .unwrap_or_else(|| disk_root.join(&att.rel_path))
                    .display()
                    .to_string();
            }
        }
    }

    pub fn send_chat_message(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        target_worker_id: Option<&WorkerId>,
        from_worker_id: Option<&WorkerId>,
        from_mission_id: Option<&MissionId>,
        body: &str,
    ) -> Result<ChatMessage, CaptainError> {
        self.send_chat_message_with_attachments(
            principal,
            mission_id,
            target_worker_id,
            from_worker_id,
            from_mission_id,
            body,
            &[],
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn send_chat_message_with_attachments(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        target_worker_id: Option<&WorkerId>,
        from_worker_id: Option<&WorkerId>,
        from_mission_id: Option<&MissionId>,
        body: &str,
        attachment_paths: &[String],
    ) -> Result<ChatMessage, CaptainError> {
        principal.require_scope(Scope::ChatSend)?;
        if attachment_paths.len() > MAX_CHAT_ATTACHMENTS {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("A chat message supports at most {MAX_CHAT_ATTACHMENTS} attachments."),
                format!("Attach {MAX_CHAT_ATTACHMENTS} or fewer files per message."),
            ));
        }
        let clean_body =
            sanitize_chat_body(body, !attachment_paths.is_empty(), MAX_MESSAGE_BODY_BYTES)?;
        let effective_from_mission_pre = match principal.actor_type {
            ActorType::Captain | ActorType::Worker => {
                principal.mission_scope.as_ref().or(from_mission_id)
            }
            _ => from_mission_id,
        };
        let storage_mission_id = effective_from_mission_pre.unwrap_or(mission_id);
        let attachments =
            self.resolve_chat_attachments_for_mission(storage_mission_id, attachment_paths)?;
        let attachments_json = serde_json::to_string(&attachments).map_err(map_json_err)?;
        let now = self.clock.now();
        let msg_id = format!("chat-{}", &Uuid::new_v4().simple().to_string()[..10]);

        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;

        let mission_row: Option<(String, String)> = tx
            .query_row(
                "SELECT captain_name, status FROM missions WHERE workspace_id = ?1 AND id = ?2",
                params![principal.workspace_id.as_str(), mission_id.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(map_sql_err)?;
        let Some((target_cap_name, status_str)) = mission_row else {
            return Err(CaptainError::new(
                ErrorCode::NotFound,
                format!("Captain '{}' not found.", mission_id.as_str()),
                "Check active Captains first.",
            ));
        };
        if MissionStatus::parse(&status_str)? != MissionStatus::Active {
            return Err(CaptainError::new(
                ErrorCode::Conflict,
                "Target Captain is archived and cannot receive chat messages.",
                "Select an active Captain.",
            ));
        }

        let target_node =
            load_chat_node_tx(&tx, &principal.workspace_id, mission_id, target_worker_id)?;

        let effective_from_worker = match principal.actor_type {
            ActorType::Worker => principal.worker_scope.as_ref().or(from_worker_id),
            _ => from_worker_id,
        };
        let effective_from_mission = match principal.actor_type {
            ActorType::Captain | ActorType::Worker => {
                principal.mission_scope.as_ref().or(from_mission_id)
            }
            _ => from_mission_id,
        };

        let (relation, sender_name, sender_role, mirror_sender_room) = if principal.actor_type
            == ActorType::Operator
            && effective_from_worker.is_none()
            && effective_from_mission.is_none()
        {
            (
                ChatRelation::HumanDirect,
                "You".to_string(),
                "human".to_string(),
                None,
            )
        } else if principal.actor_type == ActorType::ExternalAgent
            && effective_from_worker.is_none()
            && effective_from_mission.is_none()
        {
            (
                ChatRelation::ExternalDirect,
                principal.actor_id.clone(),
                "agent".to_string(),
                None,
            )
        } else {
            let src_mid = effective_from_mission.unwrap_or(mission_id);
            let sender_node =
                load_chat_node_tx(&tx, &principal.workspace_id, src_mid, effective_from_worker)?;
            let rel = match validate_node_chat_route(&sender_node, &target_node) {
                Ok(r) => r,
                Err(err) => {
                    insert_audit_tx(
                        &tx,
                        &principal.workspace_id,
                        principal.actor_type,
                        &principal.actor_id,
                        "chat.message_denied",
                        target_worker_id.map_or(mission_id.as_str(), WorkerId::as_str),
                        &err.message,
                        now,
                    )?;
                    tx.commit().map_err(map_sql_err)?;
                    return Err(err);
                }
            };
            let (s_name, s_role) = if let Some(swid) = &sender_node.worker_id {
                let wn: String = tx
                        .query_row(
                            "SELECT CASE WHEN name <> '' THEN name ELSE title END FROM workers WHERE workspace_id = ?1 AND id = ?2",
                            params![principal.workspace_id.as_str(), swid.as_str()],
                            |r| r.get(0),
                        )
                        .map_err(map_sql_err)?;
                (wn, "worker".to_string())
            } else {
                let cn: String = tx
                    .query_row(
                        "SELECT captain_name FROM missions WHERE workspace_id = ?1 AND id = ?2",
                        params![principal.workspace_id.as_str(), src_mid.as_str()],
                        |r| r.get(0),
                    )
                    .unwrap_or_else(|_| target_cap_name.clone());
                (cn, "captain".to_string())
            };
            let mirror = if sender_node.mission_id == target_node.mission_id
                && sender_node.worker_id != target_node.worker_id
            {
                Some((sender_node.mission_id, sender_node.worker_id))
            } else if rel == ChatRelation::PeerCaptain {
                Some((sender_node.mission_id, None))
            } else {
                None
            };
            (rel, s_name, s_role, mirror)
        };

        let target_name: String = if let Some(twid) = target_worker_id {
            tx.query_row(
                "SELECT CASE WHEN name <> '' THEN name ELSE title END FROM workers WHERE workspace_id = ?1 AND id = ?2",
                params![principal.workspace_id.as_str(), twid.as_str()],
                |r| r.get(0),
            )
            .unwrap_or(target_cap_name)
        } else {
            target_cap_name
        };

        tx.execute(
            "INSERT INTO chat_messages (id, workspace_id, mission_id, room_worker_id, from_worker_id, from_mission_id, to_worker_id, to_mission_id, sender_name, sender_role, recipient_name, relation, body, created_at, attachments_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                msg_id,
                principal.workspace_id.as_str(),
                mission_id.as_str(),
                target_worker_id.map(WorkerId::as_str),
                effective_from_worker.map(WorkerId::as_str),
                effective_from_mission.map(MissionId::as_str),
                target_worker_id.map(WorkerId::as_str),
                mission_id.as_str(),
                sender_name,
                sender_role,
                target_name,
                relation.as_str(),
                clean_body,
                now.unix_secs(),
                attachments_json,
            ],
        )
        .map_err(map_sql_err)?;

        let mirror_id = mirror_sender_room
            .as_ref()
            .map(|_| format!("chat-{}", &Uuid::new_v4().simple().to_string()[..10]));
        if let Some((mirror_mid, mirror_wid)) = mirror_sender_room {
            tx.execute(
                "INSERT INTO chat_messages (id, workspace_id, mission_id, room_worker_id, from_worker_id, from_mission_id, to_worker_id, to_mission_id, sender_name, sender_role, recipient_name, relation, body, created_at, attachments_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
                params![
                    mirror_id,
                    principal.workspace_id.as_str(),
                    mirror_mid.as_str(),
                    mirror_wid.as_ref().map(WorkerId::as_str),
                    effective_from_worker.map(WorkerId::as_str),
                    effective_from_mission.map(MissionId::as_str),
                    target_worker_id.map(WorkerId::as_str),
                    mission_id.as_str(),
                    sender_name,
                    sender_role,
                    target_name,
                    relation.as_str(),
                    clean_body,
                    now.unix_secs(),
                    attachments_json,
                ],
            )
            .map_err(map_sql_err)?;
        }

        tx.execute(
            "UPDATE missions SET updated_at = ?1 WHERE workspace_id = ?2 AND id = ?3",
            params![
                now.unix_secs(),
                principal.workspace_id.as_str(),
                mission_id.as_str()
            ],
        )
        .map_err(map_sql_err)?;
        let summary_text = if clean_body.is_empty() && !attachments.is_empty() {
            let names: Vec<&str> = attachments.iter().map(|a| a.name.as_str()).collect();
            format!(
                "[attached {} {}: {}]",
                attachments.len(),
                if attachments.len() == 1 {
                    "file"
                } else {
                    "files"
                },
                names.join(", ")
            )
        } else {
            clean_body.clone()
        };
        insert_event_tx(
            &tx,
            &principal.workspace_id,
            Some(mission_id),
            target_worker_id,
            principal.actor_type,
            &principal.actor_id,
            "chat.message",
            &format!(
                "{sender_name} -> {target_name}: {}",
                truncate_chars(&summary_text, 120)
            ),
            now,
        )?;
        let seq = tx.last_insert_rowid();
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "chat.send",
            target_worker_id.map_or(mission_id.as_str(), WorkerId::as_str),
            &format!("relation={}", relation.as_str()),
            now,
        )?;
        self.commit_chat_event(tx, seq, &msg_id, mirror_id.as_deref())?;

        Ok(ChatMessage {
            id: msg_id,
            workspace_id: principal.workspace_id.clone(),
            mission_id: mission_id.clone(),
            room_worker_id: target_worker_id.cloned(),
            from_worker_id: effective_from_worker.cloned(),
            from_mission_id: effective_from_mission.cloned(),
            to_worker_id: target_worker_id.cloned(),
            to_mission_id: Some(mission_id.clone()),
            sender_name,
            sender_role,
            recipient_name: target_name,
            relation,
            body: clean_body,
            attachments,
            card: None,
            created_at: now,
        })
    }

    pub fn append_chat_reply(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
        room_worker_id: Option<&WorkerId>,
        sender_name: &str,
        sender_role: &str,
        body: &str,
    ) -> Result<ChatMessage, CaptainError> {
        let now = self.clock.now();
        let msg_id = format!("chat-{}", &Uuid::new_v4().simple().to_string()[..10]);
        let clean_body = sanitize_user_text("body", body, MAX_MESSAGE_BODY_BYTES)?;
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        tx.execute(
            "INSERT INTO chat_messages (id, workspace_id, mission_id, room_worker_id, from_worker_id, from_mission_id, to_worker_id, to_mission_id, sender_name, sender_role, recipient_name, relation, body, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, NULL, ?7, ?8, 'You', 'agent_reply', ?9, ?10)",
            params![
                msg_id,
                workspace_id.as_str(),
                mission_id.as_str(),
                room_worker_id.map(WorkerId::as_str),
                room_worker_id.map(WorkerId::as_str),
                mission_id.as_str(),
                sender_name,
                sender_role,
                clean_body,
                now.unix_secs(),
            ],
        )
        .map_err(map_sql_err)?;
        insert_event_tx(
            &tx,
            workspace_id,
            Some(mission_id),
            room_worker_id,
            if room_worker_id.is_some() {
                ActorType::Worker
            } else {
                ActorType::Captain
            },
            sender_name,
            "chat.reply",
            &format!("{sender_name}: {}", truncate_chars(&clean_body, 120)),
            now,
        )?;
        let seq = tx.last_insert_rowid();
        self.commit_chat_event(tx, seq, &msg_id, None)?;
        Ok(ChatMessage {
            id: msg_id,
            workspace_id: workspace_id.clone(),
            mission_id: mission_id.clone(),
            room_worker_id: room_worker_id.cloned(),
            from_worker_id: room_worker_id.cloned(),
            from_mission_id: Some(mission_id.clone()),
            to_worker_id: None,
            to_mission_id: None,
            sender_name: sender_name.to_string(),
            sender_role: sender_role.to_string(),
            recipient_name: "You".to_string(),
            relation: ChatRelation::AgentReply,
            body: clean_body,
            attachments: Vec::new(),
            card: None,
            created_at: now,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn append_agent_routed_reply(
        &self,
        workspace_id: &WorkspaceId,
        from_mission_id: &MissionId,
        from_worker_id: &WorkerId,
        sender_name: &str,
        to_mission_id: &MissionId,
        to_worker_id: Option<&WorkerId>,
        recipient_name: &str,
        relation: ChatRelation,
        body: &str,
    ) -> Result<ChatMessage, CaptainError> {
        let now = self.clock.now();
        let target_msg_id = format!("chat-{}", &Uuid::new_v4().simple().to_string()[..10]);
        let sender_msg_id = format!("chat-{}", &Uuid::new_v4().simple().to_string()[..10]);
        let clean_body = sanitize_user_text("body", body, MAX_MESSAGE_BODY_BYTES)?;
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        tx.execute(
            "INSERT INTO chat_messages (id, workspace_id, mission_id, room_worker_id, from_worker_id, from_mission_id, to_worker_id, to_mission_id, sender_name, sender_role, recipient_name, relation, body, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'worker', ?10, ?11, ?12, ?13)",
            params![
                target_msg_id,
                workspace_id.as_str(),
                to_mission_id.as_str(),
                to_worker_id.map(WorkerId::as_str),
                from_worker_id.as_str(),
                from_mission_id.as_str(),
                to_worker_id.map(WorkerId::as_str),
                to_mission_id.as_str(),
                sender_name,
                recipient_name,
                relation.as_str(),
                clean_body,
                now.unix_secs(),
            ],
        )
        .map_err(map_sql_err)?;
        tx.execute(
            "INSERT INTO chat_messages (id, workspace_id, mission_id, room_worker_id, from_worker_id, from_mission_id, to_worker_id, to_mission_id, sender_name, sender_role, recipient_name, relation, body, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'worker', ?10, ?11, ?12, ?13)",
            params![
                sender_msg_id,
                workspace_id.as_str(),
                from_mission_id.as_str(),
                from_worker_id.as_str(),
                from_worker_id.as_str(),
                from_mission_id.as_str(),
                to_worker_id.map(WorkerId::as_str),
                to_mission_id.as_str(),
                sender_name,
                recipient_name,
                relation.as_str(),
                clean_body,
                now.unix_secs(),
            ],
        )
        .map_err(map_sql_err)?;
        insert_event_tx(
            &tx,
            workspace_id,
            Some(to_mission_id),
            to_worker_id,
            ActorType::Worker,
            sender_name,
            "chat.message",
            &format!(
                "{sender_name} -> {recipient_name}: {}",
                truncate_chars(&clean_body, 120)
            ),
            now,
        )?;
        let seq = tx.last_insert_rowid();
        self.commit_chat_event(tx, seq, &target_msg_id, Some(&sender_msg_id))?;
        Ok(ChatMessage {
            id: target_msg_id,
            workspace_id: workspace_id.clone(),
            mission_id: to_mission_id.clone(),
            room_worker_id: to_worker_id.cloned(),
            from_worker_id: Some(from_worker_id.clone()),
            from_mission_id: Some(from_mission_id.clone()),
            to_worker_id: to_worker_id.cloned(),
            to_mission_id: Some(to_mission_id.clone()),
            sender_name: sender_name.to_string(),
            sender_role: "worker".to_string(),
            recipient_name: recipient_name.to_string(),
            relation,
            body: clean_body,
            attachments: Vec::new(),
            card: None,
            created_at: now,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn append_captain_routed_reply(
        &self,
        workspace_id: &WorkspaceId,
        from_mission_id: &MissionId,
        sender_name: &str,
        to_mission_id: &MissionId,
        to_worker_id: Option<&WorkerId>,
        recipient_name: &str,
        relation: ChatRelation,
        body: &str,
    ) -> Result<ChatMessage, CaptainError> {
        let now = self.clock.now();
        let target_msg_id = format!("chat-{}", &Uuid::new_v4().simple().to_string()[..10]);
        let sender_msg_id = format!("chat-{}", &Uuid::new_v4().simple().to_string()[..10]);
        let clean_body = sanitize_user_text("body", body, MAX_MESSAGE_BODY_BYTES)?;
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        tx.execute(
            "INSERT INTO chat_messages (id, workspace_id, mission_id, room_worker_id, from_worker_id, from_mission_id, to_worker_id, to_mission_id, sender_name, sender_role, recipient_name, relation, body, created_at) VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?6, ?7, ?8, 'captain', ?9, ?10, ?11, ?12)",
            params![
                target_msg_id,
                workspace_id.as_str(),
                to_mission_id.as_str(),
                to_worker_id.map(WorkerId::as_str),
                from_mission_id.as_str(),
                to_worker_id.map(WorkerId::as_str),
                to_mission_id.as_str(),
                sender_name,
                recipient_name,
                relation.as_str(),
                clean_body,
                now.unix_secs(),
            ],
        )
        .map_err(map_sql_err)?;
        tx.execute(
            "INSERT INTO chat_messages (id, workspace_id, mission_id, room_worker_id, from_worker_id, from_mission_id, to_worker_id, to_mission_id, sender_name, sender_role, recipient_name, relation, body, created_at) VALUES (?1, ?2, ?3, NULL, NULL, ?4, ?5, ?6, ?7, 'captain', ?8, ?9, ?10, ?11)",
            params![
                sender_msg_id,
                workspace_id.as_str(),
                from_mission_id.as_str(),
                from_mission_id.as_str(),
                to_worker_id.map(WorkerId::as_str),
                to_mission_id.as_str(),
                sender_name,
                recipient_name,
                relation.as_str(),
                clean_body,
                now.unix_secs(),
            ],
        )
        .map_err(map_sql_err)?;
        insert_event_tx(
            &tx,
            workspace_id,
            Some(to_mission_id),
            to_worker_id,
            ActorType::Captain,
            sender_name,
            "chat.message",
            &format!(
                "{sender_name} -> {recipient_name}: {}",
                truncate_chars(&clean_body, 120)
            ),
            now,
        )?;
        let seq = tx.last_insert_rowid();
        self.commit_chat_event(tx, seq, &target_msg_id, Some(&sender_msg_id))?;
        Ok(ChatMessage {
            id: target_msg_id,
            workspace_id: workspace_id.clone(),
            mission_id: to_mission_id.clone(),
            room_worker_id: to_worker_id.cloned(),
            from_worker_id: None,
            from_mission_id: Some(from_mission_id.clone()),
            to_worker_id: to_worker_id.cloned(),
            to_mission_id: Some(to_mission_id.clone()),
            sender_name: sender_name.to_string(),
            sender_role: "captain".to_string(),
            recipient_name: recipient_name.to_string(),
            relation,
            body: clean_body,
            attachments: Vec::new(),
            card: None,
            created_at: now,
        })
    }

    pub fn list_pair_chat_messages(
        &self,
        principal: &Principal,
        mission_a: &MissionId,
        worker_a: Option<&WorkerId>,
        mission_b: &MissionId,
        worker_b: Option<&WorkerId>,
    ) -> Result<Vec<ChatMessage>, CaptainError> {
        if principal.require_scope(Scope::MissionRead).is_err() {
            principal.require_scope(Scope::WorkerRead)?;
        }
        let wa = worker_a.map_or("", WorkerId::as_str);
        let wb = worker_b.map_or("", WorkerId::as_str);
        let conn = self.read_conn();
        let sql = format!(
            "SELECT {CHAT_SELECT_COLS} FROM chat_messages
             WHERE workspace_id = ?1
               AND (
                 (relation IN ('parent_child', 'sibling', 'peer_captain')
                  AND (
                    (COALESCE(from_mission_id, mission_id) = ?2 AND COALESCE(from_worker_id, '') = ?3
                     AND COALESCE(to_mission_id, mission_id) = ?4 AND COALESCE(to_worker_id, '') = ?5
                     AND mission_id = ?4 AND COALESCE(room_worker_id, '') = ?5)
                    OR
                    (COALESCE(from_mission_id, mission_id) = ?4 AND COALESCE(from_worker_id, '') = ?5
                     AND COALESCE(to_mission_id, mission_id) = ?2 AND COALESCE(to_worker_id, '') = ?3
                     AND mission_id = ?2 AND COALESCE(room_worker_id, '') = ?3)
                  ))
                 OR
                 (relation = 'admin_interject'
                  AND (
                    (COALESCE(from_mission_id, '') = ?2 AND COALESCE(from_worker_id, '') = ?3
                     AND COALESCE(to_mission_id, '') = ?4 AND COALESCE(to_worker_id, '') = ?5
                     AND mission_id = ?2 AND COALESCE(room_worker_id, '') = ?3)
                    OR
                    (COALESCE(from_mission_id, '') = ?4 AND COALESCE(from_worker_id, '') = ?5
                     AND COALESCE(to_mission_id, '') = ?2 AND COALESCE(to_worker_id, '') = ?3
                     AND mission_id = ?4 AND COALESCE(room_worker_id, '') = ?5)
                  ))
               )
             ORDER BY created_at DESC, rowid DESC LIMIT 300"
        );
        let mut stmt = conn.prepare(&sql).map_err(map_sql_err)?;
        let rows = stmt
            .query_map(
                params![
                    principal.workspace_id.as_str(),
                    mission_a.as_str(),
                    wa,
                    mission_b.as_str(),
                    wb,
                ],
                map_chat_row,
            )
            .map_err(map_sql_err)?;
        let mut out = Vec::new();
        for r in rows {
            let mut msg = r.map_err(map_sql_err)??;
            self.hydrate_chat_attachments(&mut msg);
            out.push(msg);
        }
        out.reverse();
        Ok(out)
    }

    pub fn send_admin_pair_interject(
        &self,
        principal: &Principal,
        mission_a: &MissionId,
        worker_a: Option<&WorkerId>,
        mission_b: &MissionId,
        worker_b: Option<&WorkerId>,
        body: &str,
    ) -> Result<(ChatMessage, String, String), CaptainError> {
        if principal.actor_type != ActorType::Operator {
            return Err(CaptainError::new(
                ErrorCode::Forbidden,
                "Only the human operator may send an Admin interjection into an agent conversation.",
                "Sign in as the operator in the Captain UI.",
            ));
        }
        principal.require_scope(Scope::ChatSend)?;
        let clean_body = sanitize_user_text("body", body, MAX_MESSAGE_BODY_BYTES)?;
        let now = self.clock.now();
        let msg_a_id = format!("chat-{}", &Uuid::new_v4().simple().to_string()[..10]);
        let msg_b_id = format!("chat-{}", &Uuid::new_v4().simple().to_string()[..10]);

        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;

        let resolve_name = |mid: &MissionId,
                            wid: Option<&WorkerId>|
         -> Result<String, CaptainError> {
            if let Some(w) = wid {
                tx.query_row(
                    "SELECT CASE WHEN name <> '' THEN name ELSE title END FROM workers WHERE workspace_id = ?1 AND mission_id = ?2 AND id = ?3",
                    params![principal.workspace_id.as_str(), mid.as_str(), w.as_str()],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sql_err)?
                .ok_or_else(|| {
                    CaptainError::new(
                        ErrorCode::NotFound,
                        format!("Crewmate '{}' not found.", w.as_str()),
                        "Select an active crewmate conversation.",
                    )
                })
            } else {
                tx.query_row(
                    "SELECT captain_name FROM missions WHERE workspace_id = ?1 AND id = ?2",
                    params![principal.workspace_id.as_str(), mid.as_str()],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sql_err)?
                .ok_or_else(|| {
                    CaptainError::new(
                        ErrorCode::NotFound,
                        format!("Captain '{}' not found.", mid.as_str()),
                        "Select an active Captain conversation.",
                    )
                })
            }
        };

        let name_a = resolve_name(mission_a, worker_a)?;
        let name_b = resolve_name(mission_b, worker_b)?;
        let both_label = format!("{name_a} & {name_b}");

        tx.execute(
            "INSERT INTO chat_messages (id, workspace_id, mission_id, room_worker_id, from_worker_id, from_mission_id, to_worker_id, to_mission_id, sender_name, sender_role, recipient_name, relation, body, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'You', 'admin', ?9, 'admin_interject', ?10, ?11)",
            params![
                msg_a_id,
                principal.workspace_id.as_str(),
                mission_a.as_str(),
                worker_a.map(WorkerId::as_str),
                worker_a.map(WorkerId::as_str),
                mission_a.as_str(),
                worker_b.map(WorkerId::as_str),
                mission_b.as_str(),
                both_label,
                clean_body,
                now.unix_secs(),
            ],
        )
        .map_err(map_sql_err)?;

        if mission_a != mission_b || worker_a != worker_b {
            tx.execute(
                "INSERT INTO chat_messages (id, workspace_id, mission_id, room_worker_id, from_worker_id, from_mission_id, to_worker_id, to_mission_id, sender_name, sender_role, recipient_name, relation, body, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'You', 'admin', ?9, 'admin_interject', ?10, ?11)",
                params![
                    msg_b_id,
                    principal.workspace_id.as_str(),
                    mission_b.as_str(),
                    worker_b.map(WorkerId::as_str),
                    worker_a.map(WorkerId::as_str),
                    mission_a.as_str(),
                    worker_b.map(WorkerId::as_str),
                    mission_b.as_str(),
                    both_label,
                    clean_body,
                    now.unix_secs(),
                ],
            )
            .map_err(map_sql_err)?;
        }

        insert_event_tx(
            &tx,
            &principal.workspace_id,
            Some(mission_a),
            worker_a,
            ActorType::Operator,
            &principal.actor_id,
            "chat.message",
            &format!(
                "Admin -> {both_label}: {}",
                truncate_chars(&clean_body, 120)
            ),
            now,
        )?;
        let seq = tx.last_insert_rowid();
        self.commit_chat_event(
            tx,
            seq,
            &msg_a_id,
            (mission_a != mission_b || worker_a != worker_b).then_some(msg_b_id.as_str()),
        )?;

        let msg = ChatMessage {
            id: msg_a_id,
            workspace_id: principal.workspace_id.clone(),
            mission_id: mission_a.clone(),
            room_worker_id: worker_a.cloned(),
            from_worker_id: worker_a.cloned(),
            from_mission_id: Some(mission_a.clone()),
            to_worker_id: worker_b.cloned(),
            to_mission_id: Some(mission_b.clone()),
            sender_name: "You".to_string(),
            sender_role: "admin".to_string(),
            recipient_name: both_label,
            relation: ChatRelation::AdminInterject,
            body: clean_body,
            attachments: Vec::new(),
            card: None,
            created_at: now,
        };
        Ok((msg, name_a, name_b))
    }

    pub fn list_chat_messages(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        room_worker_id: Option<&WorkerId>,
    ) -> Result<Vec<ChatMessage>, CaptainError> {
        self.list_chat_messages_page(principal, mission_id, room_worker_id, Some(300), None)
            .map(|(msgs, _)| msgs)
    }

    pub fn list_chat_messages_page(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        room_worker_id: Option<&WorkerId>,
        limit: Option<usize>,
        before_id: Option<&str>,
    ) -> Result<(Vec<ChatMessage>, bool), CaptainError> {
        self.chat_page(
            principal,
            mission_id,
            room_worker_id,
            limit,
            before_id,
            false,
        )
    }

    /// Fetch the oldest unread entries first so a backlog can be consumed without gaps.
    pub fn list_chat_messages_after(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        room_worker_id: Option<&WorkerId>,
        limit: Option<usize>,
        after_id: &str,
    ) -> Result<(Vec<ChatMessage>, bool), CaptainError> {
        self.chat_page(
            principal,
            mission_id,
            room_worker_id,
            limit,
            Some(after_id),
            true,
        )
    }

    fn chat_page(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        room_worker_id: Option<&WorkerId>,
        limit: Option<usize>,
        cursor: Option<&str>,
        forward: bool,
    ) -> Result<(Vec<ChatMessage>, bool), CaptainError> {
        if principal.require_scope(Scope::MissionRead).is_err() {
            principal.require_scope(Scope::WorkerRead)?;
        }
        let take = limit.unwrap_or(120).clamp(1, 300);
        let ws = principal.workspace_id.as_str();
        let mid = mission_id.as_str();
        let room = room_worker_id.map(WorkerId::as_str);
        let mut conn = self.read_conn();
        // Keep the cursor, result, lookahead and cards on one WAL snapshot.
        let tx = conn.transaction().map_err(map_sql_err)?;
        let (timestamp, rowid) = if let Some(id) = cursor.map(str::trim).filter(|s| !s.is_empty()) {
            let found = tx
                .prepare_cached(
                    "SELECT created_at, rowid FROM chat_messages WHERE workspace_id=?1
                 AND mission_id=?2 AND room_worker_id IS ?3 AND id=?4",
                )
                .map_err(map_sql_err)?
                .query_row(params![ws, mid, room, id], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
                })
                .optional()
                .map_err(map_sql_err)?;
            let Some(pair) = found else {
                return Ok((Vec::new(), false));
            };
            pair
        } else if forward {
            (i64::MIN, i64::MIN)
        } else {
            (i64::MAX, i64::MAX)
        };

        static QUERIES: LazyLock<[(String, String); 2]> = LazyLock::new(|| {
            [("<","DESC"), (">","ASC")].map(|(op,order)| {
                let filter = format!("FROM chat_messages WHERE workspace_id=?1 AND mission_id=?2
                    AND room_worker_id IS ?3 AND (created_at,rowid) {op} (?4,?5)");
                (format!("SELECT {CHAT_SELECT_COLS}, rowid {filter} ORDER BY created_at {order},rowid {order} LIMIT ?6"),
                 format!("SELECT EXISTS(SELECT 1 {filter})"))
            })
        });
        let (page, more) = &QUERIES[usize::from(forward)];
        let mut out = Vec::with_capacity(take.min(64));
        let mut last_rowid = rowid;
        {
            let mut stmt = tx.prepare_cached(page).map_err(map_sql_err)?;
            let mut rows = stmt
                .query(params![
                    ws,
                    mid,
                    room,
                    timestamp,
                    rowid,
                    i64::try_from(take).unwrap_or(300)
                ])
                .map_err(map_sql_err)?;
            while let Some(row) = rows.next().map_err(map_sql_err)? {
                last_rowid = row.get(15).map_err(map_sql_err)?;
                out.push(map_chat_row(row).map_err(map_sql_err)??);
            }
        }
        // idx_chat_room covers the existence check. Never read a 301st message body.
        let has_more = if let Some(last) = out.last().filter(|_| out.len() == take) {
            tx.prepare_cached(more)
                .map_err(map_sql_err)?
                .query_row(
                    params![ws, mid, room, last.created_at.unix_secs(), last_rowid],
                    |r| r.get(0),
                )
                .map_err(map_sql_err)?
        } else {
            false
        };
        Self::hydrate_chat_cards_on_conn(&tx, &principal.workspace_id, &mut out);
        tx.commit().map_err(map_sql_err)?;
        drop(conn);
        for msg in &mut out {
            self.hydrate_chat_attachments(msg);
        }
        if !forward {
            out.reverse();
        }
        Ok((out, has_more))
    }

    /// Returns recent agent-to-agent messages with each body cut to 240 characters.
    pub fn list_recent_workspace_signals(
        &self,
        principal: &Principal,
        limit: i64,
    ) -> Result<Vec<ChatMessage>, CaptainError> {
        principal.require_scope(Scope::MissionRead)?;
        let capped = limit.clamp(1, 120);
        let conn = self.read_conn();
        // why: callers show a one-line preview, so a poll must not load up to 1 MiB per message
        let cols = CHAT_SELECT_COLS.replace(" body,", " substr(body, 1, 240) AS body,");
        let sql = format!(
            "SELECT {cols} FROM chat_messages WHERE workspace_id = ?1 AND relation IN ('parent_child', 'sibling', 'peer_captain') AND ((to_mission_id IS NULL) OR (mission_id = to_mission_id AND COALESCE(room_worker_id, '') = COALESCE(to_worker_id, ''))) ORDER BY created_at DESC, rowid DESC LIMIT ?2"
        );
        let mut stmt = conn.prepare(&sql).map_err(map_sql_err)?;
        let rows = stmt
            .query_map(
                params![principal.workspace_id.as_str(), capped],
                map_chat_row,
            )
            .map_err(map_sql_err)?;
        let mut out = Vec::new();
        for r in rows {
            let mut msg = r.map_err(map_sql_err)??;
            self.hydrate_chat_attachments(&mut msg);
            out.push(msg);
        }
        out.reverse();
        Ok(out)
    }

    pub fn set_chat_message_timestamp(
        &self,
        workspace_id: &WorkspaceId,
        msg_id: &str,
        created_at: Timestamp,
    ) -> Result<(), CaptainError> {
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE chat_messages SET created_at = ?1 WHERE workspace_id = ?2 AND id = ?3",
            params![created_at.unix_secs(), workspace_id.as_str(), msg_id],
        )
        .map_err(map_sql_err)?;
        Ok(())
    }
}

fn shared_authors_query(count: usize) -> String {
    format!(
        "SELECT path, updated_by, updated_at FROM shared_files WHERE workspace_id = ? AND mission_id = ? AND path IN ({})",
        sql_placeholders(count)
    )
}

fn sql_placeholders(count: usize) -> String {
    vec!["?"; count].join(", ")
}

fn shared_path_params<'a>(
    principal: &'a Principal,
    mission_id: &'a MissionId,
    paths: &'a [&'a str],
) -> rusqlite::ParamsFromIter<impl Iterator<Item = &'a str>> {
    params_from_iter(
        [principal.workspace_id.as_str(), mission_id.as_str()]
            .into_iter()
            .chain(paths.iter().copied()),
    )
}

fn load_shared_file_readers(
    conn: &Connection,
    principal: &Principal,
    mission_id: &MissionId,
    paths: &[&str],
) -> Result<BTreeMap<String, Vec<String>>, CaptainError> {
    let mut readers: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for chunk in paths.chunks(SHARED_PATH_LOOKUP_CHUNK) {
        let mut stmt = conn
            .prepare_cached(&format!(
                "SELECT path, reader_name FROM shared_file_reads WHERE workspace_id = ? AND mission_id = ? AND path IN ({}) ORDER BY read_at ASC, reader_name ASC",
                sql_placeholders(chunk.len())
            ))
            .map_err(map_sql_err)?;
        let rows = stmt
            .query_map(shared_path_params(principal, mission_id, chunk), |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(map_sql_err)?;
        for row in rows {
            let (path, reader) = row.map_err(map_sql_err)?;
            readers.entry(path).or_default().push(reader);
        }
        // Do not displace hot statements with hundreds of partial IN lists.
        if chunk.len() != SHARED_PATH_LOOKUP_CHUNK {
            stmt.discard();
        }
    }
    Ok(readers)
}

fn apply_speed_pragmas(conn: &Connection, cache_kib: i64) -> Result<(), CaptainError> {
    conn.pragma_update(None, "busy_timeout", BUSY_TIMEOUT_MS)
        .map_err(map_sql_err)?;
    conn.pragma_update(None, "cache_size", -cache_kib)
        .map_err(map_sql_err)?;
    conn.pragma_update(None, "temp_store", "MEMORY")
        .map_err(map_sql_err)?;
    conn.pragma_update(None, "mmap_size", MMAP_BYTES)
        .map_err(map_sql_err)
}

fn load_chat_node_tx(
    tx: &rusqlite::Transaction<'_>,
    workspace_id: &WorkspaceId,
    mission_id: &MissionId,
    worker_id: Option<&WorkerId>,
) -> Result<ChatNodeRef, CaptainError> {
    if let Some(wid) = worker_id {
        let row: Option<(String, Option<String>, i64)> = tx
            .query_row(
                "SELECT mission_id, parent_worker_id, depth FROM workers WHERE workspace_id = ?1 AND id = ?2",
                params![workspace_id.as_str(), wid.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(map_sql_err)?;
        let Some((mid_s, parent_s, depth_i)) = row else {
            return Err(CaptainError::new(
                ErrorCode::NotFound,
                format!("Worker '{}' not found.", wid.as_str()),
                "Check active workers in this Captain's crew.",
            ));
        };
        Ok(ChatNodeRef {
            mission_id: MissionId::parse(&mid_s)?,
            worker_id: Some(wid.clone()),
            parent_worker_id: parent_s.as_deref().map(WorkerId::parse).transpose()?,
            depth: u32::try_from(depth_i.max(1)).unwrap_or(1),
        })
    } else {
        Ok(ChatNodeRef {
            mission_id: mission_id.clone(),
            worker_id: None,
            parent_worker_id: None,
            depth: 0,
        })
    }
}

pub(crate) fn verify_principal_alive_tx(
    tx: &Connection,
    principal: &Principal,
    now_secs: i64,
) -> Result<(), CaptainError> {
    if let Some(token_id) = &principal.token_id {
        let row: Option<(Option<i64>, Option<i64>)> = tx
            .query_row(
                "SELECT expires_at, revoked_at FROM auth_tokens WHERE id = ?1 AND workspace_id = ?2",
                params![token_id, principal.workspace_id.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(map_sql_err)?;
        match row {
            Some((exp, None)) if exp.is_none_or(|e| e > now_secs) => Ok(()),
            _ => Err(CaptainError::new(
                ErrorCode::Unauthorized,
                "Bearer token has been revoked or expired.",
                "Mint a fresh scoped token from Helmroom Settings or `helmroomd`.",
            )),
        }
    } else {
        Ok(())
    }
}

/// Closes questions nobody can answer any more: those of one crewmate, or of a whole mission.
fn dismiss_open_inbox_items_tx(
    tx: &rusqlite::Transaction<'_>,
    workspace_id: &WorkspaceId,
    mission_id: &MissionId,
    worker_id: Option<&WorkerId>,
    now: Timestamp,
) -> Result<(), CaptainError> {
    tx.execute(
        "UPDATE inbox_items SET status = 'dismissed', answered_at = ?1 WHERE workspace_id = ?2 AND mission_id = ?3 AND (?4 IS NULL OR worker_id = ?4) AND status = 'open'",
        params![
            now.unix_secs(),
            workspace_id.as_str(),
            mission_id.as_str(),
            worker_id.map(WorkerId::as_str)
        ],
    )
    .map_err(map_sql_err)?;
    Ok(())
}

/// Opens a shared workspace for a write, creating its folder first.
fn open_shared_workspace_for_write(disk_root: &Path, rel: &str) -> Result<ScopedDir, CaptainError> {
    ScopedDir::create(disk_root).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed resolving shared workspace path '{rel}': {err}"),
            "Verify permissions on --data-dir.",
        )
    })
}

/// Turns a refused or failed workspace write into the error callers show.
// why: agents write to this directory freely, so a link they made must not turn a workspace write into a write anywhere on disk
fn shared_write_error(rel: &str, action: &str, err: &ScopedFsError) -> CaptainError {
    if err.is_refusal() {
        CaptainError::new(
            ErrorCode::WorktreeEscape,
            format!("Shared path '{rel}' leaves the shared workspace through a symlink."),
            "Write to a regular file or folder inside the shared workspace.",
        )
    } else {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed {action}: {err}"),
            "Verify disk space and permissions on --data-dir.",
        )
    }
}

fn recompute_overlaps_tx(
    tx: &rusqlite::Transaction<'_>,
    workspace_id: &WorkspaceId,
    mission_id: &MissionId,
) -> Result<std::collections::BTreeMap<WorkerId, Vec<WorkerId>>, CaptainError> {
    let mut rows_data: Vec<(WorkerId, WorkerState, Vec<String>)> = Vec::new();
    {
        let mut stmt = tx
            .prepare(
                "SELECT id, state, touched_files_json FROM workers WHERE workspace_id = ?1 AND mission_id = ?2",
            )
            .map_err(map_sql_err)?;
        let rows = stmt
            .query_map(params![workspace_id.as_str(), mission_id.as_str()], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(map_sql_err)?;
        for r in rows {
            let (id_s, state_s, files_s) = r.map_err(map_sql_err)?;
            let files: Vec<String> = serde_json::from_str(&files_s).unwrap_or_default();
            rows_data.push((
                WorkerId::parse(&id_s)?,
                WorkerState::parse(&state_s)?,
                files,
            ));
        }
    }

    let borrowed: Vec<(WorkerId, WorkerState, &[String])> = rows_data
        .iter()
        .map(|(id, st, files)| (id.clone(), *st, files.as_slice()))
        .collect();
    let overlaps = detect_file_overlaps(&borrowed);

    for (wid, _, _) in &rows_data {
        let peers = overlaps.get(wid).cloned().unwrap_or_default();
        let encoded = serde_json::to_string(&peers).map_err(map_json_err)?;
        tx.execute(
            "UPDATE workers SET overlap_with_json = ?1 WHERE workspace_id = ?2 AND id = ?3",
            params![encoded, workspace_id.as_str(), wid.as_str()],
        )
        .map_err(map_sql_err)?;
    }
    Ok(overlaps)
}

fn fetch_worker_tx(
    tx: &rusqlite::Transaction<'_>,
    workspace_id: &WorkspaceId,
    worker_id: &WorkerId,
) -> Result<Worker, CaptainError> {
    let sql =
        format!("SELECT {WORKER_SELECT_COLS} FROM workers WHERE workspace_id = ?1 AND id = ?2");
    let row = tx
        .query_row(
            &sql,
            params![workspace_id.as_str(), worker_id.as_str()],
            map_worker_row,
        )
        .optional()
        .map_err(map_sql_err)?;
    match row {
        Some(w) => w,
        None => Err(CaptainError::new(
            ErrorCode::NotFound,
            format!("Crewmate '{}' not found.", worker_id.as_str()),
            "Run `helmroom crewmate list` to see valid crewmate IDs.",
        )),
    }
}

fn load_and_authorize_worker_subtree_tx(
    tx: &rusqlite::Transaction<'_>,
    principal: &Principal,
    target_worker_id: &WorkerId,
    now: Timestamp,
) -> Result<(Worker, Vec<Worker>), CaptainError> {
    let target = fetch_worker_tx(tx, &principal.workspace_id, target_worker_id)?;
    let sql = format!(
        "SELECT {WORKER_SELECT_COLS} FROM workers WHERE workspace_id = ?1 AND mission_id = ?2 ORDER BY depth ASC, created_at ASC"
    );
    let mut stmt = tx.prepare(&sql).map_err(map_sql_err)?;
    let rows = stmt
        .query_map(
            params![principal.workspace_id.as_str(), target.mission_id.as_str()],
            map_worker_row,
        )
        .map_err(map_sql_err)?;
    let mut mission_workers = Vec::new();
    for r in rows {
        mission_workers.push(r.map_err(map_sql_err)??);
    }
    drop(stmt);

    let mut by_id: BTreeMap<WorkerId, Worker> = BTreeMap::new();
    let mut children_by_parent: BTreeMap<WorkerId, Vec<WorkerId>> = BTreeMap::new();
    for w in mission_workers {
        if let Some(ref pid) = w.parent_worker_id {
            children_by_parent
                .entry(pid.clone())
                .or_default()
                .push(w.id.clone());
        }
        by_id.insert(w.id.clone(), w);
    }

    let mut ancestors = Vec::new();
    let mut seen_anc = BTreeSet::new();
    let mut cur_parent = target.parent_worker_id.clone();
    while let Some(pid) = cur_parent {
        if !seen_anc.insert(pid.clone()) {
            break;
        }
        ancestors.push(pid.clone());
        cur_parent = by_id.get(&pid).and_then(|w| w.parent_worker_id.clone());
    }

    if let Err(err) =
        principal.require_descendant_control(&target.mission_id, &target.id, &ancestors)
    {
        insert_audit_tx(
            tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "worker.stop_denied",
            target.id.as_str(),
            &err.message,
            now,
        )?;
        return Err(err);
    }

    let mut subtree = Vec::new();
    let mut queue = std::collections::VecDeque::from([target.id.clone()]);
    let mut seen_sub = BTreeSet::new();
    while let Some(cur_id) = queue.pop_front() {
        if !seen_sub.insert(cur_id.clone()) {
            continue;
        }
        if let Some(w) = by_id.get(&cur_id) {
            subtree.push(w.clone());
        }
        if let Some(kids) = children_by_parent.get(&cur_id) {
            for kid in kids {
                queue.push_back(kid.clone());
            }
        }
    }
    subtree.sort_by(|a, b| {
        b.depth
            .cmp(&a.depth)
            .then_with(|| b.created_at.cmp(&a.created_at))
    });
    Ok((target, subtree))
}

fn revoke_worker_tokens_tx(
    tx: &rusqlite::Transaction<'_>,
    workspace_id: &WorkspaceId,
    worker_ids: &[WorkerId],
    now_secs: i64,
) -> Result<(), CaptainError> {
    for wid in worker_ids {
        tx.execute(
            "UPDATE auth_tokens SET revoked_at = ?1 WHERE workspace_id = ?2 AND worker_scope = ?3 AND revoked_at IS NULL",
            params![now_secs, workspace_id.as_str(), wid.as_str()],
        )
        .map_err(map_sql_err)?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn insert_event_tx(
    tx: &rusqlite::Transaction<'_>,
    workspace_id: &WorkspaceId,
    mission_id: Option<&MissionId>,
    worker_id: Option<&WorkerId>,
    actor_type: ActorType,
    actor_id: &str,
    kind: &str,
    summary: &str,
    now: Timestamp,
) -> Result<(), CaptainError> {
    tx.execute(
        "INSERT INTO events (workspace_id, mission_id, worker_id, actor_type, actor_id, kind, summary, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            workspace_id.as_str(),
            mission_id.map(MissionId::as_str),
            worker_id.map(WorkerId::as_str),
            actor_type.as_str(),
            actor_id,
            kind,
            truncate_chars(summary, 512),
            now.unix_secs(),
        ],
    )
    .map_err(map_sql_err)?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn insert_audit_tx(
    tx: &rusqlite::Transaction<'_>,
    workspace_id: &WorkspaceId,
    actor_type: ActorType,
    actor_id: &str,
    action: &str,
    target_id: &str,
    summary: &str,
    now: Timestamp,
) -> Result<(), CaptainError> {
    tx.execute(
        "INSERT INTO audit_log (workspace_id, actor_type, actor_id, action, target_id, summary, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            workspace_id.as_str(),
            actor_type.as_str(),
            actor_id,
            action,
            target_id,
            truncate_chars(summary, 512),
            now.unix_secs(),
        ],
    )
    .map_err(map_sql_err)?;
    Ok(())
}

fn record_rate_failure_tx(
    tx: &rusqlite::Transaction<'_>,
    bucket_key: &str,
    now: i64,
) -> Result<(), CaptainError> {
    let existing: Option<(i64, i64)> = tx
        .query_row(
            "SELECT failures, window_start FROM login_rate_limits WHERE bucket_key = ?1",
            params![bucket_key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(map_sql_err)?;
    let (failures, window_start) = match existing {
        Some((f, ws)) if now.saturating_sub(ws) <= RATE_WINDOW_SECS => (f.saturating_add(1), ws),
        _ => (1, now),
    };
    let locked_until = if failures >= RATE_MAX_FAILURES {
        let shift = u32::try_from(failures.saturating_sub(RATE_MAX_FAILURES).min(6)).unwrap_or(6);
        let backoff = RATE_BASE_LOCKOUT_SECS
            .saturating_mul(1i64 << shift)
            .min(RATE_MAX_LOCKOUT_SECS);
        now.saturating_add(backoff)
    } else {
        0
    };
    tx.execute(
        "INSERT INTO login_rate_limits (bucket_key, failures, window_start, locked_until) VALUES (?1, ?2, ?3, ?4) ON CONFLICT(bucket_key) DO UPDATE SET failures = excluded.failures, window_start = excluded.window_start, locked_until = excluded.locked_until",
        params![bucket_key, failures, window_start, locked_until],
    )
    .map_err(map_sql_err)?;
    Ok(())
}

fn vacuum_into_locked(conn: &Connection, dest: &Path) -> Result<(), CaptainError> {
    if dest.exists() {
        let _ = fs::remove_file(dest);
    }
    let dest_str = dest.to_string_lossy();
    let escaped = dest_str.replace('\'', "''");
    conn.execute_batch(&format!("VACUUM INTO '{escaped}';"))
        .map_err(map_sql_err)?;
    set_file_mode_0600(dest)?;
    Ok(())
}

fn sanitize_handle(raw: &str) -> Result<String, CaptainError> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.len() < 2 || trimmed.len() > 48 {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            "Handle must be 2..=48 characters.",
            "Choose a lowercase handle using letters, digits, '.', '_', or '-'.",
        ));
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            "Handle contains disallowed characters.",
            "Use lowercase ASCII letters, digits, '.', '_', or '-'.",
        ));
    }
    Ok(trimmed)
}

fn parse_project_worker_defaults(
    workspace_id: &WorkspaceId,
    default_provider: Option<String>,
    default_model: Option<String>,
    default_reasoning: Option<&str>,
    allow_agent_override: Option<i64>,
    max_concurrent_workers: Option<i64>,
    global: &WorkerDefaults,
) -> Option<WorkerDefaults> {
    let prov_raw = default_provider?.trim().to_string();
    if prov_raw.is_empty() {
        return None;
    }
    let provider = ProviderPlan::parse(&prov_raw).ok()?;
    let model = default_model
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default_model_for(provider).id.to_string());
    let reasoning = default_reasoning
        .and_then(|raw| ReasoningEffort::parse(raw).ok())
        .unwrap_or_else(|| lookup_model(provider, &model).default_effort);
    let allow_override = allow_agent_override.map_or(global.allow_agent_override, |v| v != 0);
    let max_concurrent = helmroom_core::types::normalize_max_concurrent_workers(
        max_concurrent_workers
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(global.max_concurrent_workers),
    );
    Some(WorkerDefaults {
        workspace_id: workspace_id.clone(),
        default_provider: provider,
        default_model: model,
        default_reasoning: reasoning,
        allow_agent_override: allow_override,
        max_concurrent_workers: max_concurrent,
    })
}

fn load_project_parent_map_tx(
    tx: &rusqlite::Transaction<'_>,
    workspace_id: &WorkspaceId,
) -> Result<BTreeMap<String, Option<String>>, CaptainError> {
    let mut stmt = tx
        .prepare("SELECT id, parent_project_id FROM projects WHERE workspace_id = ?1")
        .map_err(map_sql_err)?;
    let rows = stmt
        .query_map(params![workspace_id.as_str()], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
        })
        .map_err(map_sql_err)?;
    let mut map = BTreeMap::new();
    for row in rows {
        let (id, parent) = row.map_err(map_sql_err)?;
        map.insert(id, parent);
    }
    Ok(map)
}

fn validate_project_tree_invariants(
    parent_map: &BTreeMap<String, Option<String>>,
) -> Result<(), CaptainError> {
    for node_id in parent_map.keys() {
        let mut visited = BTreeSet::new();
        visited.insert(node_id.as_str());
        let mut depth: usize = 1;
        let mut cur = node_id.as_str();
        while let Some(Some(parent_id)) = parent_map.get(cur) {
            if !visited.insert(parent_id.as_str()) {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    "Cannot nest a project inside itself or one of its own sub-projects.",
                    "Choose a different parent project or move the project to top-level.",
                ));
            }
            depth += 1;
            if depth > MAX_PROJECT_NESTING_DEPTH {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    format!(
                        "Projects can be nested at most {MAX_PROJECT_NESTING_DEPTH} levels deep."
                    ),
                    "Move the project or its sub-projects higher in the hierarchy first.",
                ));
            }
            cur = parent_id.as_str();
        }
    }
    Ok(())
}

fn load_project_by_id_tx(
    tx: &rusqlite::Transaction<'_>,
    workspace_id: &WorkspaceId,
    project_id: &ProjectId,
) -> Result<Project, CaptainError> {
    let global = load_worker_defaults_tx(tx, workspace_id)?;
    let row = tx
        .query_row(
            "SELECT id, workspace_id, name, slug, description, workspace_dir, default_provider, default_model, default_reasoning, allow_agent_override, max_concurrent_workers, created_at, updated_at, parent_project_id, sort_order, sandbox_profile_id FROM projects WHERE workspace_id = ?1 AND id = ?2",
            params![workspace_id.as_str(), project_id.as_str()],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, Option<String>>(7)?,
                    r.get::<_, Option<String>>(8)?,
                    r.get::<_, Option<i64>>(9)?,
                    r.get::<_, Option<i64>>(10)?,
                    r.get::<_, i64>(11)?,
                    r.get::<_, i64>(12)?,
                    r.get::<_, Option<String>>(13)?,
                    r.get::<_, i64>(14).unwrap_or(0),
 r.get::<_, Option<String>>(15).unwrap_or(None),
                ))
            },
        )
        .optional()
        .map_err(map_sql_err)?;
    let Some((
        id_s,
        ws_s,
        name,
        slug,
        description,
        workspace_dir,
        def_prov,
        def_model,
        def_reas,
        allow_i,
        max_c_i,
        created,
        updated,
        parent_s,
        sort_order,
        sandbox_s,
    )) = row
    else {
        return Err(CaptainError::new(
            ErrorCode::NotFound,
            format!("Project '{}' not found.", project_id.as_str()),
            "Check the project ID.",
        ));
    };
    let ws = WorkspaceId::parse(&ws_s)?;
    let worker_defaults = parse_project_worker_defaults(
        &ws,
        def_prov,
        def_model,
        def_reas.as_deref(),
        allow_i,
        max_c_i,
        &global,
    );
    Ok(Project {
        id: ProjectId::parse(&id_s)?,
        workspace_id: ws,
        name,
        slug,
        description,
        workspace_dir,
        parent_project_id: parent_s.as_deref().map(ProjectId::parse).transpose()?,
        sort_order,
        worker_defaults,
        sandbox_profile_id: parse_stored_sandbox_profile_id(sandbox_s.as_deref()),
        created_at: Timestamp::from_unix_secs(created),
        updated_at: Timestamp::from_unix_secs(updated),
    })
}

fn load_project_worker_defaults_tx(
    tx: &rusqlite::Transaction<'_>,
    workspace_id: &WorkspaceId,
    project_id: Option<&str>,
) -> Result<WorkerDefaults, CaptainError> {
    let global = load_worker_defaults_tx(tx, workspace_id)?;
    let Some(pid) = project_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(global);
    };
    let row = tx
        .query_row(
            "SELECT default_provider, default_model, default_reasoning, allow_agent_override, max_concurrent_workers FROM projects WHERE workspace_id = ?1 AND id = ?2",
            params![workspace_id.as_str(), pid],
            |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                    r.get::<_, Option<i64>>(4)?,
                ))
            },
        )
        .optional()
        .map_err(map_sql_err)?;
    if let Some((def_prov, def_model, def_reas, allow_i, max_c_i)) = row
        && let Some(project_defaults) = parse_project_worker_defaults(
            workspace_id,
            def_prov,
            def_model,
            def_reas.as_deref(),
            allow_i,
            max_c_i,
            &global,
        )
    {
        return Ok(project_defaults);
    }
    Ok(global)
}

fn load_mission_worker_defaults_tx(
    tx: &rusqlite::Transaction<'_>,
    workspace_id: &WorkspaceId,
    mission_id: &MissionId,
) -> Result<WorkerDefaults, CaptainError> {
    let project_id: Option<String> = tx
        .query_row(
            "SELECT project_id FROM missions WHERE workspace_id = ?1 AND id = ?2",
            params![workspace_id.as_str(), mission_id.as_str()],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()
        .map_err(map_sql_err)?
        .flatten();
    load_project_worker_defaults_tx(tx, workspace_id, project_id.as_deref())
}

fn load_worker_defaults_tx(
    tx: &rusqlite::Transaction<'_>,
    workspace_id: &WorkspaceId,
) -> Result<WorkerDefaults, CaptainError> {
    let row: Option<(String, String, String, i64, i64)> = tx
        .query_row(
            "SELECT default_provider, default_model, default_reasoning, allow_agent_override, max_concurrent_workers FROM workspace_settings WHERE workspace_id = ?1",
            params![workspace_id.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()
        .map_err(map_sql_err)?;
    if let Some((prov_s, model_s, reas_s, allow_i, max_c_i)) = row {
        let provider = ProviderPlan::parse(&prov_s).unwrap_or(ProviderPlan::Codex);
        let model = if model_s.trim().is_empty() {
            default_model_for(provider).id.to_string()
        } else {
            model_s
        };
        let reasoning = ReasoningEffort::parse(&reas_s)
            .unwrap_or_else(|_| lookup_model(provider, &model).default_effort);
        let max_concurrent = helmroom_core::types::normalize_max_concurrent_workers(
            u32::try_from(max_c_i).unwrap_or(helmroom_core::types::DEFAULT_MAX_CONCURRENT_WORKERS),
        );
        Ok(WorkerDefaults {
            workspace_id: workspace_id.clone(),
            default_provider: provider,
            default_model: model,
            default_reasoning: reasoning,
            allow_agent_override: allow_i != 0,
            max_concurrent_workers: max_concurrent,
        })
    } else {
        Ok(WorkerDefaults {
            workspace_id: workspace_id.clone(),
            default_provider: ProviderPlan::Codex,
            default_model: default_model_for(ProviderPlan::Codex).id.to_string(),
            default_reasoning: ReasoningEffort::Medium,
            allow_agent_override: true,
            max_concurrent_workers: helmroom_core::types::DEFAULT_MAX_CONCURRENT_WORKERS,
        })
    }
}

fn slugify_name(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "project".to_string()
    } else {
        trimmed.chars().take(48).collect()
    }
}

fn is_windows_drive_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
}

fn sanitize_cli_command(raw: &str) -> Result<String, CaptainError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.len() > 256 {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            "CLI command exceeds 256 characters.",
            "Specify a single executable name (for example `claude-acc1`) or path.",
        ));
    }
    if trimmed.contains("..") {
        return Err(CaptainError::new(
            ErrorCode::WorktreeEscape,
            "CLI command must not contain '..' segments.",
            "Use an executable name on PATH or a normalized absolute / ~/-prefixed path.",
        ));
    }
    let allow_path_spaces = is_windows_drive_path(trimmed) && !trimmed.contains(" -");
    let valid_chars = trimmed.chars().enumerate().all(|(idx, c)| {
        c.is_ascii_alphanumeric()
            || matches!(c, '.' | '_' | '-' | '/' | '\\' | '@' | ':' | '+')
            || (idx == 0 && c == '~')
            || (allow_path_spaces && c == ' ')
    });
    if !valid_chars || trimmed.starts_with('-') {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            "CLI command must be a single executable name or path without spaces or shell operators.",
            "Examples: `claude-acc1`, `/usr/local/bin/claude-acc1`, `C:\\Users\\you\\AppData\\Roaming\\npm\\claude.cmd`, or `~/.local/bin/claude-acc1`.",
        ));
    }
    Ok(trimmed.to_string())
}

fn normalize_auth_method(plan: ProviderPlan, raw: &str, has_secret: bool) -> String {
    let clean = raw.trim().to_ascii_lowercase();
    match clean.as_str() {
        "setup_token" | "device_oauth" | "browser_oauth" | "headless_oauth" | "oauth_pkce"
        | "api_key" | "workspace_key" | "agy_cli" | "grok_cli" | "cli_wrapper" | "local" => clean,
        _ => match plan {
            ProviderPlan::Claude => {
                if has_secret {
                    "setup_token".to_string()
                } else {
                    "local".to_string()
                }
            }
            ProviderPlan::Codex => "local".to_string(),
            ProviderPlan::Grok => "grok_cli".to_string(),
            ProviderPlan::Gemini | ProviderPlan::OpenCode => {
                if has_secret {
                    "api_key".to_string()
                } else {
                    "local".to_string()
                }
            }
            ProviderPlan::OpenCodeGo => {
                if has_secret {
                    "workspace_key".to_string()
                } else {
                    "local".to_string()
                }
            }
            ProviderPlan::OpenRouter => {
                if has_secret {
                    "api_key".to_string()
                } else {
                    "local".to_string()
                }
            }
        },
    }
}

pub fn extract_workspace_ref(plan: ProviderPlan, raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if plan == ProviderPlan::OpenCodeGo
        && let Some(idx) = trimmed.find("wrk_")
    {
        let token: String = trimmed[idx..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .take(64)
            .collect();
        if token.len() > 4 {
            return token;
        }
    }
    trimmed.chars().take(128).collect()
}

fn default_env_var_for_method(plan: ProviderPlan, method: &str, has_secret: bool) -> &'static str {
    match plan {
        ProviderPlan::Claude => {
            if method == "setup_token" || has_secret {
                "CLAUDE_CODE_OAUTH_TOKEN"
            } else {
                "CLAUDE_CONFIG_DIR"
            }
        }
        ProviderPlan::Codex => "CODEX_HOME",
        ProviderPlan::Gemini => {
            if method == "api_key" || has_secret {
                "GEMINI_API_KEY"
            } else {
                "GEMINI_CLI_HOME"
            }
        }
        ProviderPlan::Grok => "GROK_HOME",
        ProviderPlan::OpenCode => {
            if method == "api_key" || has_secret {
                "OPENCODE_API_KEY"
            } else {
                "OPENCODE_CONFIG_DIR"
            }
        }
        ProviderPlan::OpenCodeGo => {
            if method == "workspace_key" || method == "api_key" || has_secret {
                "OPENCODE_API_KEY"
            } else {
                "OPENCODE_CONFIG_DIR"
            }
        }
        ProviderPlan::OpenRouter => "OPENROUTER_API_KEY",
    }
}

fn demo_account_spec(plan: ProviderPlan) -> (&'static str, &'static str, &'static str) {
    match plan {
        ProviderPlan::Claude => ("setup_token", "", "CLAUDE_CODE_OAUTH_TOKEN"),
        ProviderPlan::Codex => (
            "device_oauth",
            "~/.captain/profiles/codex/demo-1",
            "CODEX_HOME",
        ),
        ProviderPlan::Gemini => (
            "browser_oauth",
            "~/.captain/profiles/gemini/demo-1",
            "GEMINI_CLI_HOME",
        ),
        ProviderPlan::Grok => (
            "browser_oauth",
            "~/.helmroom/profiles/grok/demo-1",
            "GROK_HOME",
        ),
        ProviderPlan::OpenCode => ("api_key", "", "OPENCODE_API_KEY"),
        ProviderPlan::OpenCodeGo => ("workspace_key", "", "OPENCODE_API_KEY"),
        ProviderPlan::OpenRouter => ("api_key", "", "OPENROUTER_API_KEY"),
    }
}

fn map_account_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<Result<ProviderAccount, CaptainError>> {
    let id_s: String = r.get(0)?;
    let ws_s: String = r.get(1)?;
    let prov_s: String = r.get(2)?;
    let label: String = r.get(3)?;
    let config_dir: String = r.get(4)?;
    let env_var_name: String = r.get(5)?;
    let secret_value: String = r.get(6)?;
    let enabled: i64 = r.get(7)?;
    let is_default: i64 = r.get(8)?;
    let five_h: Option<i64> = r.get(9)?;
    let five_h_resets: String = r.get(10)?;
    let weekly: Option<i64> = r.get(11)?;
    let weekly_resets: String = r.get(12)?;
    let credit_bal: Option<i64> = r.get(13)?;
    let tok_5h: i64 = r.get(14)?;
    let tok_7d: i64 = r.get(15)?;
    let cache_pct: i64 = r.get(16)?;
    let cost_micros: i64 = r.get(17)?;
    let status_note: String = r.get(18)?;
    let last_probed: Option<i64> = r.get(19)?;
    let created: i64 = r.get(20)?;
    let updated: i64 = r.get(21)?;
    let auth_method: String = r.get(22)?;
    let workspace_ref: String = r.get(23)?;
    let buckets_json: String = r.get(24).unwrap_or_else(|_| "[]".to_string());
    let cli_command: String = r.get(25).unwrap_or_default();
    let usage_buckets: Vec<UsageBucket> = serde_json::from_str(&buckets_json).unwrap_or_default();
    Ok((|| {
        Ok(ProviderAccount {
            id: AccountId::parse(&id_s)?,
            workspace_id: WorkspaceId::parse(&ws_s)?,
            provider: ProviderPlan::parse(&prov_s)?,
            label,
            auth_method,
            workspace_ref,
            cli_command,
            config_dir,
            env_var_name,
            has_secret: !secret_value.trim().is_empty(),
            enabled: enabled != 0,
            is_default: is_default != 0,
            five_hour_left_pct: five_h.map(|v| u8::try_from(v.clamp(0, 100)).unwrap_or(0)),
            five_hour_resets_at: five_h_resets,
            weekly_left_pct: weekly.map(|v| u8::try_from(v.clamp(0, 100)).unwrap_or(0)),
            weekly_resets_at: weekly_resets,
            credit_balance_micros: credit_bal,
            local_tokens_5h: u64::try_from(tok_5h.max(0)).unwrap_or(0),
            local_tokens_7d: u64::try_from(tok_7d.max(0)).unwrap_or(0),
            cache_hit_pct: u8::try_from(cache_pct.clamp(0, 100)).unwrap_or(0),
            estimated_cost_micros: u64::try_from(cost_micros.max(0)).unwrap_or(0),
            status_note,
            usage_buckets,
            last_probed_at: last_probed.map(Timestamp::from_unix_secs),
            created_at: Timestamp::from_unix_secs(created),
            updated_at: Timestamp::from_unix_secs(updated),
        })
    })())
}

fn pool_account_buckets(plan: ProviderPlan, accounts: &[ProviderAccount]) -> Vec<UsageBucket> {
    if accounts.is_empty() {
        return Vec::new();
    }
    let mut order: Vec<String> = Vec::new();
    let mut labels: BTreeMap<String, String> = BTreeMap::new();
    let mut pcts: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut resets: BTreeMap<String, String> = BTreeMap::new();
    let mut details: BTreeMap<String, String> = BTreeMap::new();

    for acc in accounts {
        for b in &acc.usage_buckets {
            if !labels.contains_key(&b.id) {
                order.push(b.id.clone());
                labels.insert(b.id.clone(), b.label.clone());
            }
            if let Some(p) = b.left_pct {
                pcts.entry(b.id.clone()).or_default().push(p);
            }
            if !b.resets_at.is_empty() && !resets.contains_key(&b.id) {
                resets.insert(b.id.clone(), b.resets_at.clone());
            }
            if !b.detail.is_empty() && !details.contains_key(&b.id) {
                details.insert(b.id.clone(), b.detail.clone());
            }
        }
    }

    if !order.is_empty() {
        return order
            .into_iter()
            .map(|id| {
                let left_pct = pcts.get(&id).and_then(|vals| {
                    if vals.is_empty() {
                        None
                    } else {
                        let sum: u32 = vals.iter().map(|&v| u32::from(v)).sum();
                        let cnt = u32::try_from(vals.len()).unwrap_or(1);
                        Some(u8::try_from((sum / cnt).min(100)).unwrap_or(100))
                    }
                });
                UsageBucket {
                    label: labels.remove(&id).unwrap_or_else(|| id.clone()),
                    resets_at: resets.remove(&id).unwrap_or_default(),
                    detail: details.remove(&id).unwrap_or_default(),
                    id,
                    left_pct,
                }
            })
            .collect();
    }

    match plan {
        ProviderPlan::OpenRouter => {
            let bal_sum: Option<i64> = accounts
                .iter()
                .filter_map(|a| a.credit_balance_micros)
                .reduce(i64::saturating_add);
            let weekly_vals: Vec<u8> = accounts.iter().filter_map(|a| a.weekly_left_pct).collect();
            let pct = if weekly_vals.is_empty() {
                None
            } else {
                let sum: u32 = weekly_vals.iter().map(|&v| u32::from(v)).sum();
                let cnt = u32::try_from(weekly_vals.len()).unwrap_or(1);
                Some(u8::try_from((sum / cnt).min(100)).unwrap_or(100))
            };
            let detail = bal_sum.map_or_else(
                || "Pay-as-you-go".to_string(),
                |micros| {
                    let cents = (micros.max(0) + 5_000) / 10_000;
                    format!("${}.{:02} left · Pay-as-you-go", cents / 100, cents % 100)
                },
            );
            vec![UsageBucket {
                id: "credits".to_string(),
                label: "Prepaid credits".to_string(),
                left_pct: pct,
                resets_at: String::new(),
                detail,
            }]
        }
        ProviderPlan::OpenCode => vec![UsageBucket {
            id: "console-credits".to_string(),
            label: "Console credits".to_string(),
            left_pct: None,
            resets_at: String::new(),
            detail: accounts
                .first()
                .map(|a| a.status_note.clone())
                .unwrap_or_else(|| "Pay-as-you-go".to_string()),
        }],
        _ => Vec::new(),
    }
}

fn read_cache_telemetry(
    r: &rusqlite::Row<'_>,
    first_col: usize,
) -> rusqlite::Result<PromptCacheTelemetry> {
    let ttl: Option<i64> = r.get(first_col)?;
    let read_tokens: i64 = r.get(first_col + 2)?;
    let write_tokens: i64 = r.get(first_col + 3)?;
    let input_tokens: i64 = r.get(first_col + 4)?;
    Ok(PromptCacheTelemetry {
        ttl_secs: ttl.and_then(|t| u32::try_from(t).ok()).filter(|t| *t > 0),
        touched_at: r.get(first_col + 1)?,
        read_tokens: u64::try_from(read_tokens.max(0)).unwrap_or(0),
        write_tokens: u64::try_from(write_tokens.max(0)).unwrap_or(0),
        input_tokens: u64::try_from(input_tokens.max(0)).unwrap_or(0),
    })
}

// IDs, enum names and JSON are parsed before the row is advanced. Borrow
// them from SQLite instead of first allocating an intermediate String.
fn row_text<'a>(row: &'a rusqlite::Row<'_>, column: usize) -> rusqlite::Result<&'a str> {
    let value = row.get_ref(column)?;
    value.as_str().map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(column, value.data_type(), Box::new(err))
    })
}

pub(crate) fn map_mission_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<Result<Mission, CaptainError>> {
    let id_s = row_text(r, 0)?;
    let ws_s = row_text(r, 1)?;
    let proj_s: Option<String> = r.get(2)?;
    let acc_s: Option<String> = r.get(3)?;
    let captain_name: String = r.get(4)?;
    let captain_avatar: String = r.get(5)?;
    let title: String = r.get(6)?;
    let goal: String = r.get(7)?;
    let repo_path: String = r.get(8)?;
    let target_branch: String = r.get(9)?;
    let prov_s = row_text(r, 10)?;
    let raw_model: String = r.get(11)?;
    let raw_reasoning = row_text(r, 12)?;
    let input_tokens: i64 = r.get(13)?;
    let output_tokens: i64 = r.get(14)?;
    let reasoning_tokens: i64 = r.get(15)?;
    let cache_read_tokens: i64 = r.get(16)?;
    let cache_write_tokens: i64 = r.get(17)?;
    let estimated_cost_micros: i64 = r.get(18)?;
    let session_id: Option<String> = r.get(19)?;
    let status_s = row_text(r, 20)?;
    let created: i64 = r.get(21)?;
    let updated: i64 = r.get(22)?;
    let briefing_version: i64 = r.get(23).unwrap_or(0);
    let context_tokens: i64 = r.get(24).unwrap_or(0);
    let sort_order: i64 = r.get(25).unwrap_or(0);
    let cache = read_cache_telemetry(r, 26)?;
    let sandbox_s: Option<String> = r.get(31)?;
    let policy_json = row_text(r, 32)?;
    let is_local: bool = r.get(33)?;
    let hillclimb_i: i64 = r.get(34).unwrap_or(0);
    Ok((|| {
        let captain_provider = ProviderPlan::parse(prov_s)?;
        let captain_model = if raw_model.trim().is_empty() {
            default_model_for(captain_provider).id.to_string()
        } else {
            raw_model
        };
        let spec = lookup_model(captain_provider, &captain_model);
        let captain_reasoning =
            ReasoningEffort::parse(raw_reasoning).unwrap_or(spec.default_effort);
        Ok(Mission {
            id: MissionId::parse(id_s)?,
            workspace_id: WorkspaceId::parse(ws_s)?,
            project_id: proj_s.as_deref().map(ProjectId::parse).transpose()?,
            account_id: acc_s.as_deref().map(AccountId::parse).transpose()?,
            captain_name,
            captain_avatar,
            title,
            goal,
            repo_path,
            target_branch,
            captain_provider,
            captain_model,
            captain_reasoning,
            usage: TokenUsage {
                input_tokens: u64::try_from(input_tokens.max(0)).unwrap_or(0),
                output_tokens: u64::try_from(output_tokens.max(0)).unwrap_or(0),
                reasoning_tokens: u64::try_from(reasoning_tokens.max(0)).unwrap_or(0),
                cache_read_tokens: u64::try_from(cache_read_tokens.max(0)).unwrap_or(0),
                cache_write_tokens: u64::try_from(cache_write_tokens.max(0)).unwrap_or(0),
                context_tokens: u64::try_from(context_tokens.max(0)).unwrap_or(0),
                context_limit: spec.context_window,
                estimated_cost_micros: u64::try_from(estimated_cost_micros.max(0)).unwrap_or(0),
            },
            captain_session_id: session_id,
            briefing_version,
            sort_order,
            cache_ttl_secs: cache.ttl_secs,
            cache_touched_at: cache.touched_at,
            last_turn_cache_read_tokens: cache.read_tokens,
            last_turn_cache_write_tokens: cache.write_tokens,
            last_turn_input_tokens: cache.input_tokens,
            sandbox_profile_id: parse_stored_sandbox_profile_id(sandbox_s.as_deref()),
            sandbox_policy: crate::sandbox::decode_policy(
                policy_json,
                sandbox_s.as_deref(),
                is_local,
            )?,
            hillclimb_enabled: hillclimb_i != 0,
            status: MissionStatus::parse(status_s)?,
            created_at: Timestamp::from_unix_secs(created),
            updated_at: Timestamp::from_unix_secs(updated),
        })
    })())
}

/// Orders a worker list by depth, then age. When there are more workers than `limit`, the ones kept are
/// those still in play, shallowest first, and then the most recently finished.
fn order_listed_workers(workers: &mut Vec<Worker>, limit: usize) {
    if workers.len() > limit {
        workers.sort_by(|a, b| {
            retention_rank(a)
                .cmp(&retention_rank(b))
                .then(a.created_at.cmp(&b.created_at))
                .then_with(|| a.id.as_str().cmp(b.id.as_str()))
        });
        workers.truncate(limit);
    }
    workers.sort_by(|a, b| {
        a.depth
            .cmp(&b.depth)
            .then(a.created_at.cmp(&b.created_at))
            .then_with(|| a.id.as_str().cmp(b.id.as_str()))
    });
}

fn retention_rank(worker: &Worker) -> (u8, i64) {
    if matches!(
        worker.state,
        WorkerState::Merged | WorkerState::Aborted | WorkerState::Failed
    ) {
        (1, worker.updated_at.unix_secs().saturating_neg())
    } else {
        (0, i64::from(worker.depth))
    }
}

fn map_worker_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Result<Worker, CaptainError>> {
    let id_s = row_text(r, 0)?;
    let ws_s = row_text(r, 1)?;
    let mid_s = row_text(r, 2)?;
    let parent_s: Option<String> = r.get(3)?;
    let acc_s: Option<String> = r.get(4)?;
    let depth_i: i64 = r.get(5)?;
    let raw_name: String = r.get(6)?;
    let avatar: String = r.get(7)?;
    let title: String = r.get(8)?;
    let prompt: String = r.get(9)?;
    let prov_s = row_text(r, 10)?;
    let raw_model: String = r.get(11)?;
    let raw_reasoning = row_text(r, 12)?;
    let input_tokens: i64 = r.get(13)?;
    let output_tokens: i64 = r.get(14)?;
    let reasoning_tokens: i64 = r.get(15)?;
    let cache_read_tokens: i64 = r.get(16)?;
    let cache_write_tokens: i64 = r.get(17)?;
    let estimated_cost_micros: i64 = r.get(18)?;
    let branch: String = r.get(19)?;
    let worktree_path: String = r.get(20)?;
    let session_id: Option<String> = r.get(21)?;
    let state_s = row_text(r, 22)?;
    let files_changed: i64 = r.get(23)?;
    let lines_added: i64 = r.get(24)?;
    let lines_removed: i64 = r.get(25)?;
    let touched_json = row_text(r, 26)?;
    let overlap_json = row_text(r, 27)?;
    let last_summary: String = r.get(28)?;
    let created: i64 = r.get(29)?;
    let updated: i64 = r.get(30)?;
    let briefing_version: i64 = r.get(31).unwrap_or(0);
    let context_tokens: i64 = r.get(32).unwrap_or(0);
    let cache = read_cache_telemetry(r, 33)?;
    let sandbox_s: Option<String> = r.get(38).unwrap_or(None);
    let role_s = row_text(r, 39).unwrap_or("general");
    Ok((|| {
        let touched_files: Vec<String> = serde_json::from_str(touched_json).unwrap_or_default();
        let overlap_with: Vec<WorkerId> = serde_json::from_str(overlap_json).unwrap_or_default();
        let name = if raw_name.trim().is_empty() {
            title.clone()
        } else {
            raw_name
        };
        let provider = ProviderPlan::parse(prov_s)?;
        let model = if raw_model.trim().is_empty() {
            default_model_for(provider).id.to_string()
        } else {
            raw_model
        };
        let spec = lookup_model(provider, &model);
        let reasoning_effort = ReasoningEffort::parse(raw_reasoning).unwrap_or(spec.default_effort);
        Ok(Worker {
            id: WorkerId::parse(id_s)?,
            workspace_id: WorkspaceId::parse(ws_s)?,
            mission_id: MissionId::parse(mid_s)?,
            parent_worker_id: parent_s.as_deref().map(WorkerId::parse).transpose()?,
            account_id: acc_s.as_deref().map(AccountId::parse).transpose()?,
            depth: u32::try_from(depth_i.max(1)).unwrap_or(1),
            name,
            avatar,
            title,
            role: WorkerRole::parse(role_s).unwrap_or_default(),
            prompt,
            provider,
            model,
            reasoning_effort,
            usage: TokenUsage {
                input_tokens: u64::try_from(input_tokens.max(0)).unwrap_or(0),
                output_tokens: u64::try_from(output_tokens.max(0)).unwrap_or(0),
                reasoning_tokens: u64::try_from(reasoning_tokens.max(0)).unwrap_or(0),
                cache_read_tokens: u64::try_from(cache_read_tokens.max(0)).unwrap_or(0),
                cache_write_tokens: u64::try_from(cache_write_tokens.max(0)).unwrap_or(0),
                context_tokens: u64::try_from(context_tokens.max(0)).unwrap_or(0),
                context_limit: spec.context_window,
                estimated_cost_micros: u64::try_from(estimated_cost_micros.max(0)).unwrap_or(0),
            },
            branch,
            worktree_path,
            session_id,
            briefing_version,
            cache_ttl_secs: cache.ttl_secs,
            cache_touched_at: cache.touched_at,
            last_turn_cache_read_tokens: cache.read_tokens,
            last_turn_cache_write_tokens: cache.write_tokens,
            last_turn_input_tokens: cache.input_tokens,
            sandbox_profile_id: parse_stored_sandbox_profile_id(sandbox_s.as_deref()),
            state: WorkerState::parse(state_s)?,
            files_changed: u32::try_from(files_changed.max(0)).unwrap_or(0),
            lines_added: u32::try_from(lines_added.max(0)).unwrap_or(0),
            lines_removed: u32::try_from(lines_removed.max(0)).unwrap_or(0),
            touched_files,
            overlap_with,
            last_summary,
            created_at: Timestamp::from_unix_secs(created),
            updated_at: Timestamp::from_unix_secs(updated),
        })
    })())
}

pub(crate) fn map_chat_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<Result<ChatMessage, CaptainError>> {
    let id: String = r.get(0)?;
    let ws_s = row_text(r, 1)?;
    let mid_s = row_text(r, 2)?;
    let room_wid: Option<String> = r.get(3)?;
    let from_wid: Option<String> = r.get(4)?;
    let from_mid: Option<String> = r.get(5)?;
    let to_wid: Option<String> = r.get(6)?;
    let to_mid: Option<String> = r.get(7)?;
    let sender_name: String = r.get(8)?;
    let sender_role: String = r.get(9)?;
    let recipient_name: String = r.get(10)?;
    let rel_s = row_text(r, 11)?;
    let body: String = r.get(12)?;
    let created: i64 = r.get(13)?;
    let attachments_json = row_text(r, 14).unwrap_or("[]");
    Ok((|| {
        let attachments: Vec<ChatAttachment> = if attachments_json == "[]" {
            Vec::new()
        } else {
            serde_json::from_str(attachments_json).unwrap_or_default()
        };
        Ok(ChatMessage {
            id,
            workspace_id: WorkspaceId::parse(ws_s)?,
            mission_id: MissionId::parse(mid_s)?,
            room_worker_id: room_wid.as_deref().map(WorkerId::parse).transpose()?,
            from_worker_id: from_wid.as_deref().map(WorkerId::parse).transpose()?,
            from_mission_id: from_mid.as_deref().map(MissionId::parse).transpose()?,
            to_worker_id: to_wid.as_deref().map(WorkerId::parse).transpose()?,
            to_mission_id: to_mid.as_deref().map(MissionId::parse).transpose()?,
            sender_name,
            sender_role,
            recipient_name,
            relation: ChatRelation::parse(rel_s)?,
            body,
            attachments,
            card: None,
            created_at: Timestamp::from_unix_secs(created),
        })
    })())
}

fn table_has_column(conn: &Connection, table: &str, column: &str) -> Result<bool, CaptainError> {
    let sql = format!("PRAGMA table_info({table})");
    let mut stmt = conn.prepare(&sql).map_err(map_sql_err)?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(1))
        .map_err(map_sql_err)?;
    for row in rows {
        if row.map_err(map_sql_err)? == column {
            return Ok(true);
        }
    }
    Ok(false)
}

fn map_inbox_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Result<InboxItem, CaptainError>> {
    let id_s: String = r.get(0)?;
    let ws_s: String = r.get(1)?;
    let mid_s: String = r.get(2)?;
    let wid_s: Option<String> = r.get(3)?;
    let kind_s: String = r.get(4)?;
    let question: String = r.get(5)?;
    let reply: Option<String> = r.get(6)?;
    let status_s: String = r.get(7)?;
    let created: i64 = r.get(8)?;
    let answered: Option<i64> = r.get(9)?;
    Ok((|| {
        Ok(InboxItem {
            id: InboxId::parse(&id_s)?,
            workspace_id: WorkspaceId::parse(&ws_s)?,
            mission_id: MissionId::parse(&mid_s)?,
            worker_id: wid_s.as_deref().map(WorkerId::parse).transpose()?,
            kind: InboxKind::parse(&kind_s)?,
            question,
            reply,
            status: InboxStatus::parse(&status_s)?,
            created_at: Timestamp::from_unix_secs(created),
            answered_at: answered.map(Timestamp::from_unix_secs),
        })
    })())
}

pub(crate) fn truncate_chars(raw: &str, max_chars: usize) -> String {
    raw.chars().take(max_chars).collect()
}

pub(crate) fn is_unique_violation(err: &rusqlite::Error) -> bool {
    matches!(
        err,
        rusqlite::Error::SqliteFailure(code, _)
            if code.code == rusqlite::ErrorCode::ConstraintViolation
    )
}

/// Reads a stored sandbox assignment; a value that no longer parses counts as none.
pub(crate) fn parse_stored_sandbox_profile_id(raw: Option<&str>) -> Option<SandboxProfileId> {
    raw.and_then(|value| SandboxProfileId::parse(value).ok())
}

pub(crate) fn map_sql_err(err: impl std::fmt::Display) -> CaptainError {
    CaptainError::new(
        ErrorCode::Internal,
        format!("Storage operation failed: {err}"),
        "Run `helmroomd doctor` to inspect database health and permissions.",
    )
}

fn map_json_err(err: impl std::fmt::Display) -> CaptainError {
    CaptainError::new(
        ErrorCode::Internal,
        format!("JSON serialization failed: {err}"),
        "Run `helmroomd doctor` to verify stored records.",
    )
}

fn copy_dir_recursive_skip_volatile(src: &Path, dst: &Path) -> Result<(), CaptainError> {
    if !src.is_dir() {
        return Ok(());
    }
    fs::create_dir_all(dst).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!(
                "Failed creating migrated directory {}: {err}",
                dst.display()
            ),
            "Check write permissions in the Helmroom data directory.",
        )
    })?;
    let entries = fs::read_dir(src).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed reading legacy directory {}: {err}", src.display()),
            "Check read permissions on the legacy Captain data directory.",
        )
    })?;
    for entry_res in entries {
        let entry = entry_res.map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed inspecting legacy directory entry: {err}"),
                "Check read permissions on the legacy Captain data directory.",
            )
        })?;
        let name = entry.file_name();
        if let Some(name_str) = name.to_str()
            && (matches!(
                name_str,
                "runs"
                    | "target"
                    | "node_modules"
                    | ".next"
                    | ".turbo"
                    | ".venv"
                    | "__pycache__"
                    | ".cache"
            ) || name_str.ends_with(".pid"))
        {
            continue;
        }
        let src_path = entry.path();
        let dst_path = dst.join(&name);
        let file_type = entry.file_type().map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed reading file type for {}: {err}", src_path.display()),
                "Check read permissions on the legacy Captain data directory.",
            )
        })?;
        if file_type.is_dir() {
            copy_dir_recursive_skip_volatile(&src_path, &dst_path)?;
        } else if file_type.is_file() {
            if !dst_path.exists() {
                fs::copy(&src_path, &dst_path).map_err(|err| {
                    CaptainError::new(
                        ErrorCode::Internal,
                        format!(
                            "Failed copying {} to {}: {err}",
                            src_path.display(),
                            dst_path.display()
                        ),
                        "Check disk space and permissions in the Helmroom data directory.",
                    )
                })?;
                if let Ok(meta) = fs::metadata(&src_path) {
                    let _ = fs::set_permissions(&dst_path, meta.permissions());
                }
            }
        } else if file_type.is_symlink() {
            #[cfg(unix)]
            if !dst_path.exists()
                && let Ok(link_target) = fs::read_link(&src_path)
            {
                let _ = std::os::unix::fs::symlink(link_target, &dst_path);
            }
        }
    }
    Ok(())
}

pub fn maybe_migrate_legacy_captain_data_dir(target_data_dir: &Path) -> Result<bool, CaptainError> {
    if target_data_dir.file_name() != Some(std::ffi::OsStr::new("org.agentoss.helmroom")) {
        return Ok(false);
    }
    let target_db = target_data_dir.join("helmroom.db");
    if target_db.exists() {
        return Ok(false);
    }
    let Some(parent) = target_data_dir.parent() else {
        return Ok(false);
    };
    let legacy_dir = parent.join("org.agentoss.captain");
    let legacy_db = legacy_dir.join("captain.db");
    if !legacy_db.is_file() {
        return Ok(false);
    }

    fs::create_dir_all(target_data_dir).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!(
                "Failed creating Helmroom data directory {}: {err}",
                target_data_dir.display()
            ),
            "Check write permissions under your local application data folder.",
        )
    })?;
    set_dir_mode_0700(target_data_dir)?;

    let stage_dir = target_data_dir.join(".legacy-captain-migration-stage");
    let _ = fs::remove_dir_all(&stage_dir);
    fs::create_dir_all(&stage_dir).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed creating migration staging directory: {err}"),
            "Check disk space and write permissions in the Helmroom data directory.",
        )
    })?;
    set_dir_mode_0700(&stage_dir)?;

    let staged_db = stage_dir.join("captain.db");
    let migrate_db_res = (|| -> Result<(), CaptainError> {
        fs::copy(&legacy_db, &staged_db).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed staging legacy captain.db: {err}"),
                "Verify read permissions on org.agentoss.captain/captain.db.",
            )
        })?;
        for suffix in ["-wal", "-shm"] {
            let legacy_sidecar = legacy_dir.join(format!("captain.db{suffix}"));
            if legacy_sidecar.is_file() {
                let staged_sidecar = stage_dir.join(format!("captain.db{suffix}"));
                fs::copy(&legacy_sidecar, &staged_sidecar).map_err(|err| {
                    CaptainError::new(
                        ErrorCode::Internal,
                        format!("Failed staging legacy captain.db{suffix}: {err}"),
                        "Verify read permissions on org.agentoss.captain.",
                    )
                })?;
            }
        }

        let tmp_db = target_data_dir.join("helmroom.db.migrate.tmp");
        let _ = fs::remove_file(&tmp_db);
        // why: open only the staged copy so legacy org.agentoss.captain stays byte-for-byte untouched while WAL frames fold cleanly into helmroom.db
        let staged_conn = Connection::open(&staged_db).map_err(map_sql_err)?;
        vacuum_into_locked(&staged_conn, &tmp_db)?;
        drop(staged_conn);
        set_file_mode_0600(&tmp_db)?;
        fs::rename(&tmp_db, &target_db).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed committing migrated helmroom.db: {err}"),
                "Check write permissions in the Helmroom data directory.",
            )
        })?;
        Ok(())
    })();
    let _ = fs::remove_dir_all(&stage_dir);
    migrate_db_res?;

    for subdir in ["shared", "skills", "profiles"] {
        let src = legacy_dir.join(subdir);
        if src.is_dir() {
            copy_dir_recursive_skip_volatile(&src, &target_data_dir.join(subdir))?;
        }
    }
    for file_name in ["auth.token", "daemon.json"] {
        let src = legacy_dir.join(file_name);
        let dst = target_data_dir.join(file_name);
        if src.is_file() && !dst.exists() {
            fs::copy(&src, &dst).map_err(|err| {
                CaptainError::new(
                    ErrorCode::Internal,
                    format!("Failed copying legacy {file_name}: {err}"),
                    "Check permissions in the Helmroom data directory.",
                )
            })?;
            if file_name == "auth.token" {
                set_file_mode_0600(&dst)?;
            }
        }
    }

    Ok(true)
}

#[cfg(unix)]
pub(crate) fn set_dir_mode_0700(path: &Path) -> Result<(), CaptainError> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed setting 0700 on directory: {err}"),
            "Check ownership of --data-dir.",
        )
    })
}

#[cfg(not(unix))]
pub(crate) fn set_dir_mode_0700(_path: &Path) -> Result<(), CaptainError> {
    Ok(())
}

#[cfg(unix)]
fn set_file_mode_0600(path: &Path) -> Result<(), CaptainError> {
    use std::os::unix::fs::PermissionsExt;
    if path.exists() {
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed setting 0600 on database file: {err}"),
                "Check file ownership in --data-dir.",
            )
        })?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn set_file_mode_0600(_path: &Path) -> Result<(), CaptainError> {
    Ok(())
}

pub(crate) fn resolve_principal_display_name(
    conn: &Connection,
    principal: &Principal,
    mission_id: &MissionId,
) -> String {
    if let Some(wid) = principal.worker_scope.as_ref()
        && let Ok(name) = conn.query_row(
            "SELECT CASE WHEN name <> '' THEN name ELSE title END FROM workers WHERE workspace_id = ?1 AND id = ?2",
            params![principal.workspace_id.as_str(), wid.as_str()],
            |r| r.get::<_, String>(0),
        )
        && !name.trim().is_empty()
    {
        return name;
    }
    if principal.actor_type == ActorType::Captain
        && let Ok(name) = conn.query_row(
            "SELECT captain_name FROM missions WHERE workspace_id = ?1 AND id = ?2",
            params![principal.workspace_id.as_str(), mission_id.as_str()],
            |r| r.get::<_, String>(0),
        )
        && !name.trim().is_empty()
    {
        return name;
    }
    principal.actor_id.clone()
}

#[derive(Debug)]
pub struct SharedImageSource {
    /// Cache identity only. Read the checked handle, never reopen the path.
    pub path: PathBuf,
    pub file: fs::File,
    pub total_len: u64,
}

#[derive(Debug)]
pub enum OpenSharedFileDownload {
    Disk {
        file: fs::File,
        total_len: u64,
        mime_type: String,
    },
    Memory {
        bytes: Vec<u8>,
        mime_type: String,
    },
}

#[derive(Debug, Clone)]
pub struct SharedFileRangeChunk {
    pub bytes: Vec<u8>,
    pub mime_type: String,
    pub total_len: u64,
    pub range: Option<(u64, u64)>,
    pub unsatisfiable: bool,
}

pub fn open_disk_file_for_stream(
    canon_file: &Path,
    display_name: &str,
    mime_type: &str,
) -> Result<OpenSharedFileDownload, CaptainError> {
    let not_found = |err: std::io::Error| {
        CaptainError::new(
            ErrorCode::NotFound,
            format!("File '{display_name}' not found: {err}"),
            "Verify the file still exists on disk.",
        )
    };
    let file = fs::File::open(canon_file).map_err(not_found)?;
    let total_len = file.metadata().map_err(not_found)?.len();
    Ok(OpenSharedFileDownload::Disk {
        file,
        total_len,
        mime_type: mime_type.to_string(),
    })
}

pub fn read_disk_file_range(
    canon_file: &Path,
    display_name: &str,
    mime_type: &str,
    range_header: Option<&str>,
) -> Result<SharedFileRangeChunk, CaptainError> {
    let not_found = |err: std::io::Error| {
        CaptainError::new(
            ErrorCode::NotFound,
            format!("File '{display_name}' not found: {err}"),
            "Verify the file still exists on disk.",
        )
    };
    let file = fs::File::open(canon_file).map_err(not_found)?;
    let total_len = file.metadata().map_err(not_found)?.len();
    read_open_file_range(file, total_len, display_name, mime_type, range_header)
}

/// Serves a whole file or one byte range from a handle that is already open.
// why: the caller checked this handle, so nothing can be swapped in between the check and the read
fn read_open_file_range(
    mut file: fs::File,
    total_len: u64,
    display_name: &str,
    mime_type: &str,
    range_header: Option<&str>,
) -> Result<SharedFileRangeChunk, CaptainError> {
    use std::io::{Read, Seek, SeekFrom};

    const MAX_NON_RANGE_BYTES: u64 = 64 * 1024 * 1024;
    const MAX_RANGE_CHUNK_BYTES: u64 = 4 * 1024 * 1024;

    let failed = |what: &str, err: std::io::Error| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Failed {what} '{display_name}': {err}"),
            "Verify permissions on the shared workspace directory.",
        )
    };
    if let Some(raw_range) = range_header {
        if total_len == 0 {
            return Ok(SharedFileRangeChunk {
                bytes: Vec::new(),
                mime_type: mime_type.to_string(),
                total_len: 0,
                range: None,
                unsatisfiable: true,
            });
        }
        let Some((start, requested_end)) = parse_http_byte_range(raw_range, total_len) else {
            return Ok(SharedFileRangeChunk {
                bytes: Vec::new(),
                mime_type: mime_type.to_string(),
                total_len,
                range: None,
                unsatisfiable: true,
            });
        };
        let max_end = start
            .saturating_add(MAX_RANGE_CHUNK_BYTES)
            .saturating_sub(1);
        let end = requested_end.min(max_end).min(total_len.saturating_sub(1));
        let len = usize::try_from(end.saturating_sub(start).saturating_add(1)).unwrap_or(0);
        file.seek(SeekFrom::Start(start))
            .map_err(|err| failed("seeking", err))?;
        let mut buf = vec![0u8; len];
        file.read_exact(&mut buf)
            .map_err(|err| failed("reading", err))?;
        return Ok(SharedFileRangeChunk {
            bytes: buf,
            mime_type: mime_type.to_string(),
            total_len,
            range: Some((start, end)),
            unsatisfiable: false,
        });
    }
    if total_len > MAX_NON_RANGE_BYTES {
        let end = MAX_RANGE_CHUNK_BYTES
            .saturating_sub(1)
            .min(total_len.saturating_sub(1));
        let len = usize::try_from(end.saturating_add(1)).unwrap_or(0);
        let mut buf = vec![0u8; len];
        file.read_exact(&mut buf)
            .map_err(|err| failed("reading", err))?;
        return Ok(SharedFileRangeChunk {
            bytes: buf,
            mime_type: mime_type.to_string(),
            total_len,
            range: Some((0, end)),
            unsatisfiable: false,
        });
    }
    let mut bytes = Vec::with_capacity(usize::try_from(total_len).unwrap_or(0));
    // why: the file can grow after its length was read, and the reply must not grow with it
    file.take(MAX_NON_RANGE_BYTES)
        .read_to_end(&mut bytes)
        .map_err(|err| failed("reading", err))?;
    Ok(SharedFileRangeChunk {
        total_len: u64::try_from(bytes.len()).unwrap_or(total_len),
        bytes,
        mime_type: mime_type.to_string(),
        range: None,
        unsatisfiable: false,
    })
}

/// Opens a regular file of a shared workspace through the workspace's directory handle.
/// `None` means the file is not on disk as a regular file inside the workspace, so only a recorded copy can answer.
fn open_shared_disk_file(disk_root: &Path, rel: &str) -> Option<OpenedFile> {
    ScopedDir::open(disk_root).ok()?.open_regular(rel).ok()
}

/// The error for a shared path that has no file to read: a folder is there, or nothing is.
fn shared_file_absent_error(disk_root: &Path, rel: &str) -> CaptainError {
    // why: a folder is a real place in the workspace, and "not found" sent its reader looking for a file that was never missing
    if ScopedDir::open(disk_root).is_ok_and(|dir| dir.is_dir(rel)) {
        return CaptainError::new(
            ErrorCode::InvalidInput,
            format!("'{rel}' is a folder in the shared workspace, not a file."),
            "List the mission shared workspace and read a file inside this folder.",
        );
    }
    CaptainError::new(
        ErrorCode::NotFound,
        format!("Shared file '{rel}' not found."),
        "List files in the mission shared workspace first.",
    )
}

pub fn parse_http_byte_range(header_val: &str, total_len: u64) -> Option<(u64, u64)> {
    if total_len == 0 {
        return None;
    }
    let spec = header_val.trim().strip_prefix("bytes=")?;
    let first = spec.split(',').next()?.trim();
    let (start_raw, end_raw) = first.split_once('-')?;
    let start_s = start_raw.trim();
    let end_s = end_raw.trim();
    if start_s.is_empty() {
        let suffix = end_s.parse::<u64>().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = total_len.saturating_sub(suffix);
        return Some((start, total_len.saturating_sub(1)));
    }
    let start = start_s.parse::<u64>().ok()?;
    if start >= total_len {
        return None;
    }
    let end = if end_s.is_empty() {
        total_len.saturating_sub(1)
    } else {
        let parsed = end_s.parse::<u64>().ok()?;
        if parsed < start {
            return None;
        }
        parsed.min(total_len.saturating_sub(1))
    };
    Some((start, end))
}

fn infer_shared_file_mime(rel_path: &str) -> &'static str {
    let lower = rel_path.to_ascii_lowercase();
    if lower.ends_with(".svg") {
        "image/svg+xml"
    } else if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg"
    } else if lower.ends_with(".webp") {
        "image/webp"
    } else if lower.ends_with(".gif") {
        "image/gif"
    } else if lower.ends_with(".avif") {
        "image/avif"
    } else if lower.ends_with(".ico") {
        "image/x-icon"
    } else if lower.ends_with(".bmp") {
        "image/bmp"
    } else if lower.ends_with(".mp4") || lower.ends_with(".m4v") {
        "video/mp4"
    } else if lower.ends_with(".webm") {
        "video/webm"
    } else if lower.ends_with(".mov") {
        "video/quicktime"
    } else if lower.ends_with(".ogv") {
        "video/ogg"
    } else if lower.ends_with(".mp3") {
        "audio/mpeg"
    } else if lower.ends_with(".wav") {
        "audio/wav"
    } else if lower.ends_with(".ogg") || lower.ends_with(".oga") {
        "audio/ogg"
    } else if lower.ends_with(".m4a") || lower.ends_with(".aac") {
        "audio/mp4"
    } else if lower.ends_with(".flac") {
        "audio/flac"
    } else if lower.ends_with(".opus") {
        "audio/opus"
    } else if lower.ends_with(".html") || lower.ends_with(".htm") {
        "text/html; charset=utf-8"
    } else if lower.ends_with(".css") {
        "text/css; charset=utf-8"
    } else if lower.ends_with(".js") || lower.ends_with(".mjs") {
        "text/javascript; charset=utf-8"
    } else if lower.ends_with(".json") {
        "application/json; charset=utf-8"
    } else if lower.ends_with(".md") || lower.ends_with(".markdown") {
        "text/markdown; charset=utf-8"
    } else if lower.ends_with(".txt") || lower.ends_with(".log") {
        "text/plain; charset=utf-8"
    } else if lower.ends_with(".csv") {
        "text/csv; charset=utf-8"
    } else if lower.ends_with(".tsv") {
        "text/tab-separated-values; charset=utf-8"
    } else if lower.ends_with(".xlsx") {
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
    } else if lower.ends_with(".xls") {
        "application/vnd.ms-excel"
    } else if lower.ends_with(".ods") {
        "application/vnd.oasis.opendocument.spreadsheet"
    } else if lower.ends_with(".docx") {
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
    } else if lower.ends_with(".zip") {
        "application/zip"
    } else if lower.ends_with(".xml") {
        "application/xml; charset=utf-8"
    } else if lower.ends_with(".pdf") {
        "application/pdf"
    } else {
        "application/octet-stream"
    }
}

fn sanitize_mime_hint(mime_hint: Option<&str>) -> Option<String> {
    let raw = mime_hint?.split(';').next()?.trim().to_ascii_lowercase();
    if raw.is_empty() || raw == "application/octet-stream" || raw.len() > 100 {
        return None;
    }
    let (kind, sub) = raw.split_once('/')?;
    let valid_part = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
    };
    if valid_part(kind) && valid_part(sub) {
        Some(format!("{kind}/{sub}"))
    } else {
        None
    }
}

fn infer_attachment_mime(rel_path: &str, mime_hint: Option<&str>) -> String {
    let base = infer_shared_file_mime(rel_path)
        .split(';')
        .next()
        .unwrap_or("application/octet-stream")
        .trim();
    if base != "application/octet-stream" {
        return base.to_string();
    }
    let lower = rel_path.to_ascii_lowercase();
    if lower.ends_with(".yaml") || lower.ends_with(".yml") {
        return "text/yaml".to_string();
    }
    if lower.ends_with(".toml") {
        return "application/toml".to_string();
    }
    if lower.ends_with(".zip") {
        return "application/zip".to_string();
    }
    if lower.ends_with(".gz") || lower.ends_with(".tgz") {
        return "application/gzip".to_string();
    }
    if lower.ends_with(".tar") {
        return "application/x-tar".to_string();
    }
    if lower.ends_with(".rs")
        || lower.ends_with(".ts")
        || lower.ends_with(".tsx")
        || lower.ends_with(".py")
        || lower.ends_with(".go")
        || lower.ends_with(".sh")
        || lower.ends_with(".sql")
        || lower.ends_with(".c")
        || lower.ends_with(".h")
        || lower.ends_with(".cpp")
        || lower.ends_with(".java")
        || lower.ends_with(".diff")
        || lower.ends_with(".patch")
    {
        return "text/plain".to_string();
    }
    sanitize_mime_hint(mime_hint).unwrap_or_else(|| "application/octet-stream".to_string())
}

fn decode_utf8_prefix(bytes: &[u8]) -> Option<String> {
    if bytes.contains(&0) {
        return None;
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => Some(s.to_string()),
        Err(err) => {
            // why: a fixed byte prefix cut can land mid-codepoint (1..=3 trailing bytes); accept valid UTF-8 up to that boundary while rejecting true binary data
            if err.error_len().is_none() && err.valid_up_to() > 0 {
                std::str::from_utf8(&bytes[..err.valid_up_to()])
                    .ok()
                    .map(ToOwned::to_owned)
            } else {
                None
            }
        }
    }
}

fn is_binary_shared_extension(rel_path: &str) -> bool {
    let lower = rel_path.to_ascii_lowercase();
    lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".webp")
        || lower.ends_with(".gif")
        || lower.ends_with(".avif")
        || lower.ends_with(".ico")
        || lower.ends_with(".bmp")
        || lower.ends_with(".mp4")
        || lower.ends_with(".m4v")
        || lower.ends_with(".webm")
        || lower.ends_with(".mov")
        || lower.ends_with(".ogv")
        || lower.ends_with(".mp3")
        || lower.ends_with(".wav")
        || lower.ends_with(".ogg")
        || lower.ends_with(".oga")
        || lower.ends_with(".m4a")
        || lower.ends_with(".aac")
        || lower.ends_with(".flac")
        || lower.ends_with(".opus")
        || lower.ends_with(".pdf")
        || lower.ends_with(".xlsx")
        || lower.ends_with(".xls")
        || lower.ends_with(".ods")
        || lower.ends_with(".docx")
        || lower.ends_with(".zip")
}

pub(crate) fn is_ignored_workspace_dir(name: &str) -> bool {
    matches!(
        name,
        "target"
            | "node_modules"
            | "__pycache__"
            | "venv"
            | "dist"
            | "build"
            | "out"
            | "vendor"
            | "coverage"
            | "pkg"
            | "Pods"
            | "DerivedData"
    ) || name.ends_with(".git")
        || name.ends_with("-venv")
        || name.ends_with("_venv")
}

fn inside_sealed_vault(sealed: &[String], path: &str) -> bool {
    sealed
        .iter()
        .any(|vault| helmroom_core::progress::is_path_inside_vault(path, vault))
}

fn workspace_file_stats(entry: &cap_std::fs::DirEntry) -> Option<(u64, i64)> {
    // DirEntry::metadata does not follow a symlink swapped in after file_type.
    let meta = entry.metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.into_std().duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
    Some((meta.len(), mtime))
}

fn scan_shared_workspace_disk_bounded(
    root: &Path,
    max_files: usize,
    max_folders: usize,
    sealed: &[String],
    deadline: Option<Instant>,
) -> (BTreeMap<String, (u64, i64)>, Vec<String>, bool) {
    const MAX_BROWSE_ENTRIES: usize = 1_500;
    let expired = || deadline.is_some_and(|end| Instant::now() >= end);
    let mut out = BTreeMap::new();
    let mut folders = BTreeSet::new();
    let Ok(root) = ScopedDir::open(root) else {
        return (out, Vec::new(), false);
    };
    let mut visited = 0;
    let mut opened = 0;
    let mut deferred = Vec::new();
    let mut queue = std::collections::VecDeque::from([(String::new(), 0)]);
    while let Some((prefix, depth)) = queue.pop_front() {
        if expired() {
            return (out, Vec::new(), true);
        }
        let Ok(entries) = root.entries_strict(&prefix) else {
            continue;
        };
        opened += 1;
        for entry in entries {
            // Count hidden, ignored and unreadable entries too.
            visited += 1;
            if deadline.is_some() && (visited >= MAX_BROWSE_ENTRIES || expired()) {
                return (out, Vec::new(), true);
            }
            let Ok(entry) = entry else { continue };
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            if name.is_empty() || name.starts_with('.') {
                continue;
            }
            let Ok(mut kind) = entry.file_type() else {
                continue;
            };
            // A filesystem may omit d_type. Only then pay for a type lookup.
            if kind == cap_std::fs::FileType::unknown() {
                let Ok(meta) = entry.metadata() else { continue };
                kind = meta.file_type();
            }
            if kind.is_symlink() || (kind.is_dir() && is_ignored_workspace_dir(name)) {
                continue;
            }
            let rel = if prefix.is_empty() {
                name.to_string()
            } else {
                format!("{prefix}/{name}")
            };
            let Ok(path) = validate_shared_rel_path(&rel) else {
                continue;
            };
            if inside_sealed_vault(sealed, &path) {
                continue;
            }
            if kind.is_dir() {
                if folders.len() >= max_folders {
                    return (out, folders.into_iter().collect(), true);
                }
                folders.insert(path);
                if depth < 64 {
                    queue.push_back((rel, depth + 1));
                }
            } else if kind.is_file() {
                if out.len() + deferred.len() >= max_files {
                    return (out, folders.into_iter().collect(), true);
                }
                // Most large trees hit the cap without needing any file stats.
                // Each DirEntry keeps its parent open, so bound retained handles.
                if deadline.is_some() && opened <= 32 {
                    deferred.push((path, entry));
                } else if let Some(stats) = workspace_file_stats(&entry) {
                    out.insert(path, stats);
                }
            }
        }
    }
    for (path, entry) in deferred {
        if expired() {
            return (out, Vec::new(), true);
        }
        if let Some(stats) = workspace_file_stats(&entry) {
            out.insert(path, stats);
        }
    }
    (out, folders.into_iter().collect(), expired())
}

pub fn scan_shared_workspace_disk(root: &Path) -> (BTreeMap<String, (u64, i64)>, Vec<String>) {
    let (files, folders, _truncated) = scan_shared_workspace_disk_stats(root);
    (files, folders)
}

pub fn scan_shared_workspace_disk_stats(
    root: &Path,
) -> (BTreeMap<String, (u64, i64)>, Vec<String>, bool) {
    let mut out = BTreeMap::new();
    let mut folders = BTreeSet::new();
    if !root.is_dir() {
        return (out, Vec::new(), false);
    }
    // why: breadth-first scan with build-artifact pruning exposes all real workspace files with no artificial file count cap while skipping generated dependency trees and symlinks
    let mut queue: std::collections::VecDeque<(PathBuf, String, usize)> =
        std::collections::VecDeque::from([(root.to_path_buf(), String::new(), 0)]);
    while let Some((dir, prefix, depth)) = queue.pop_front() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            if name.is_empty() || name.starts_with('.') {
                continue;
            }
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            let rel = if prefix.is_empty() {
                name.to_string()
            } else {
                format!("{prefix}/{name}")
            };
            if meta.is_dir() {
                if is_ignored_workspace_dir(name) {
                    continue;
                }
                if let Ok(clean_dir) = validate_shared_rel_path(&rel) {
                    folders.insert(clean_dir);
                    if depth < 64 {
                        queue.push_back((path, rel, depth + 1));
                    }
                }
            } else if meta.is_file()
                && let Ok(clean_rel) = validate_shared_rel_path(&rel)
            {
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
                out.insert(clean_rel, (meta.len(), mtime));
            }
        }
    }
    (out, folders.into_iter().collect(), false)
}

#[cfg(test)]
mod mission_update_tests {
    use super::*;

    #[test]
    fn update_mission_moves_projects_preserves_session_and_validates_inputs()
    -> Result<(), Box<dyn std::error::Error>> {
        let tmp = tempfile::tempdir()?;
        let store = CaptainStore::open(tmp.path().join("captain.db"))?;
        let ws = WorkspaceId::default_workspace();
        let op = Principal::operator(ws.clone(), "operator");

        let proj_a = store.create_project(
            &op,
            &CreateProjectRequest {
                name: "Alpha".to_string(),
                description: String::new(),
                workspace_dir: String::new(),

                parent_project_id: None,
                sandbox_profile_id: None,
            },
        )?;
        let proj_b = store.create_project(
            &op,
            &CreateProjectRequest {
                name: "Beta".to_string(),
                description: String::new(),
                workspace_dir: String::new(),

                parent_project_id: None,
                sandbox_profile_id: None,
            },
        )?;

        let mission = store.create_mission_full(
            &op,
            Some(&proj_a.id),
            None,
            Some("Vega"),
            Some("nova"),
            "",
            "",
            "",
            "",
            ProviderPlan::Claude,
            None,
            None,
        )?;
        store.set_captain_session(&ws, &mission.id, "sess-store-keep-99")?;

        let moved = store.update_mission(&op, &mission.id, Some(Some(&proj_b.id)), None, None)?;
        assert_eq!(moved.project_id.as_ref(), Some(&proj_b.id));
        assert_eq!(
            moved.captain_session_id.as_deref(),
            Some("sess-store-keep-99")
        );
        assert_eq!(moved.captain_name, "Vega");
        assert_eq!(moved.captain_avatar, "nova");

        let renamed =
            store.update_mission(&op, &mission.id, None, Some("Polaris"), Some("emoji:🏴‍☠️"))?;
        assert_eq!(renamed.project_id.as_ref(), Some(&proj_b.id));
        assert_eq!(renamed.captain_name, "Polaris");
        assert_eq!(renamed.title, "Polaris");
        assert_eq!(renamed.captain_avatar, "emoji:🏴‍☠️");

        let unassigned = store.update_mission(&op, &mission.id, Some(None), None, None)?;
        assert_eq!(unassigned.project_id, None);
        assert_eq!(
            unassigned.captain_session_id.as_deref(),
            Some("sess-store-keep-99")
        );

        let missing_pid = ProjectId::parse("p-missing123")?;
        let missing_err =
            store.update_mission(&op, &mission.id, Some(Some(&missing_pid)), None, None);
        assert!(matches!(
            missing_err,
            Err(err) if err.code == ErrorCode::NotFound
        ));

        let cap = Principal::captain(ws, "tok-cap", mission.id.clone());
        let cap_err = store.update_mission(&cap, &mission.id, Some(Some(&proj_a.id)), None, None);
        assert!(matches!(
            cap_err,
            Err(err) if err.code == ErrorCode::Forbidden
        ));

        Ok(())
    }

    #[test]
    fn reorder_missions_persists_across_reopen_appends_unlisted_and_validates_inputs()
    -> Result<(), Box<dyn std::error::Error>> {
        let tmp = tempfile::tempdir()?;
        let db_path = tmp.path().join("captain.db");
        let store = CaptainStore::open(&db_path)?;
        let ws = WorkspaceId::default_workspace();
        let op = Principal::operator(ws.clone(), "operator");
        let other_ws = WorkspaceId::parse("ws-isolated")?;
        let other_op = Principal::operator(other_ws, "other-op");

        let proj_a = store.create_project(
            &op,
            &CreateProjectRequest {
                name: "Alpha".to_string(),
                description: String::new(),
                workspace_dir: String::new(),

                parent_project_id: None,
                sandbox_profile_id: None,
            },
        )?;
        let proj_b = store.create_project(
            &op,
            &CreateProjectRequest {
                name: "Beta".to_string(),
                description: String::new(),
                workspace_dir: String::new(),

                parent_project_id: None,
                sandbox_profile_id: None,
            },
        )?;

        let m1 = store.create_mission_full(
            &op,
            Some(&proj_a.id),
            None,
            Some("One"),
            Some("nova"),
            "",
            "",
            "",
            "",
            ProviderPlan::Claude,
            None,
            None,
        )?;
        let m2 = store.create_mission_full(
            &op,
            Some(&proj_a.id),
            None,
            Some("Two"),
            Some("atlas"),
            "",
            "",
            "",
            "",
            ProviderPlan::Claude,
            None,
            None,
        )?;
        let m3 = store.create_mission_full(
            &op,
            Some(&proj_a.id),
            None,
            Some("Three"),
            Some("orbit"),
            "",
            "",
            "",
            "",
            ProviderPlan::Claude,
            None,
            None,
        )?;
        let b1 = store.create_mission_full(
            &op,
            Some(&proj_b.id),
            None,
            Some("BetaOne"),
            Some("beacon"),
            "",
            "",
            "",
            "",
            ProviderPlan::Claude,
            None,
            None,
        )?;
        let foreign = store.create_mission_full(
            &other_op,
            None,
            None,
            Some("Foreign"),
            Some("nova"),
            "",
            "",
            "",
            "",
            ProviderPlan::Claude,
            None,
            None,
        )?;
        assert_eq!(m1.sort_order, 0);
        assert_eq!(m2.sort_order, 1);
        assert_eq!(m3.sort_order, 2);
        assert_eq!(b1.sort_order, 3);

        store.set_captain_session(&ws, &m2.id, "sess-keep-reorder")?;

        let after_partial = store.reorder_missions(
            &op,
            &ReorderMissionsRequest {
                project_id: Some(proj_a.id.clone()),
                mission_ids: vec![m3.id.clone()],
            },
        )?;
        let proj_a_ids: Vec<&str> = after_partial
            .iter()
            .filter(|m| m.project_id.as_ref() == Some(&proj_a.id))
            .map(|m| m.id.as_str())
            .collect();
        assert_eq!(
            proj_a_ids,
            vec![m3.id.as_str(), m1.id.as_str(), m2.id.as_str()]
        );

        let after_cross = store.reorder_missions(
            &op,
            &ReorderMissionsRequest {
                project_id: Some(proj_b.id.clone()),
                mission_ids: vec![m2.id.clone(), b1.id.clone()],
            },
        )?;
        let proj_b_missions: Vec<&Mission> = after_cross
            .iter()
            .filter(|m| m.project_id.as_ref() == Some(&proj_b.id))
            .collect();
        assert_eq!(
            proj_b_missions
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            vec![m2.id.as_str(), b1.id.as_str()]
        );
        assert_eq!(
            proj_b_missions[0].captain_session_id.as_deref(),
            Some("sess-keep-reorder")
        );

        let empty_err = store.reorder_missions(
            &op,
            &ReorderMissionsRequest {
                project_id: Some(proj_a.id.clone()),
                mission_ids: vec![],
            },
        );
        assert!(matches!(empty_err, Err(e) if e.code == ErrorCode::InvalidInput));

        let dup_err = store.reorder_missions(
            &op,
            &ReorderMissionsRequest {
                project_id: Some(proj_a.id.clone()),
                mission_ids: vec![m1.id.clone(), m1.id.clone()],
            },
        );
        assert!(matches!(dup_err, Err(e) if e.code == ErrorCode::InvalidInput));

        let missing_mid_err = store.reorder_missions(
            &op,
            &ReorderMissionsRequest {
                project_id: None,
                mission_ids: vec![MissionId::parse("m-missing999")?],
            },
        );
        assert!(matches!(missing_mid_err, Err(e) if e.code == ErrorCode::NotFound));

        let missing_pid_err = store.reorder_missions(
            &op,
            &ReorderMissionsRequest {
                project_id: Some(ProjectId::parse("p-missing999")?),
                mission_ids: vec![m1.id.clone()],
            },
        );
        assert!(matches!(missing_pid_err, Err(e) if e.code == ErrorCode::NotFound));

        let foreign_err = store.reorder_missions(
            &op,
            &ReorderMissionsRequest {
                project_id: Some(proj_a.id.clone()),
                mission_ids: vec![foreign.id],
            },
        );
        assert!(matches!(foreign_err, Err(e) if e.code == ErrorCode::NotFound));

        let cap = Principal::captain(ws, "tok-cap", m1.id.clone());
        let cap_err = store.reorder_missions(
            &cap,
            &ReorderMissionsRequest {
                project_id: Some(proj_a.id.clone()),
                mission_ids: vec![m1.id.clone()],
            },
        );
        assert!(matches!(cap_err, Err(e) if e.code == ErrorCode::Forbidden));

        drop(store);
        let reopened = CaptainStore::open(&db_path)?;
        let listed = reopened.list_missions(&op)?;
        let proj_a_after: Vec<&str> = listed
            .iter()
            .filter(|m| m.project_id.as_ref() == Some(&proj_a.id))
            .map(|m| m.id.as_str())
            .collect();
        let proj_b_after: Vec<&str> = listed
            .iter()
            .filter(|m| m.project_id.as_ref() == Some(&proj_b.id))
            .map(|m| m.id.as_str())
            .collect();
        assert_eq!(proj_a_after, vec![m3.id.as_str(), m1.id.as_str()]);
        assert_eq!(proj_b_after, vec![m2.id.as_str(), b1.id.as_str()]);

        Ok(())
    }

    #[test]
    fn projects_rename_reorder_nesting_invariants_and_delete_promotion()
    -> Result<(), Box<dyn std::error::Error>> {
        let tmp = tempfile::tempdir()?;
        let db_path = tmp.path().join("captain.db");
        let store = CaptainStore::open(&db_path)?;
        let ws = WorkspaceId::default_workspace();
        let op = Principal::operator(ws, "operator");

        let p1 = store.create_project(
            &op,
            &CreateProjectRequest {
                name: "Root A".to_string(),
                description: String::new(),
                workspace_dir: String::new(),
                parent_project_id: None,
                sandbox_profile_id: None,
            },
        )?;
        let p2 = store.create_project(
            &op,
            &CreateProjectRequest {
                name: "Root B".to_string(),
                description: String::new(),
                workspace_dir: String::new(),
                parent_project_id: None,
                sandbox_profile_id: None,
            },
        )?;
        let c1 = store.create_project(
            &op,
            &CreateProjectRequest {
                name: "Level 2".to_string(),
                description: String::new(),
                workspace_dir: String::new(),
                parent_project_id: Some(p1.id.clone()),
                sandbox_profile_id: None,
            },
        )?;
        let c2 = store.create_project(
            &op,
            &CreateProjectRequest {
                name: "Level 3".to_string(),
                description: String::new(),
                workspace_dir: String::new(),
                parent_project_id: Some(c1.id.clone()),
                sandbox_profile_id: None,
            },
        )?;
        let c3 = store.create_project(
            &op,
            &CreateProjectRequest {
                name: "Level 4".to_string(),
                description: String::new(),
                workspace_dir: String::new(),
                parent_project_id: Some(c2.id.clone()),
                sandbox_profile_id: None,
            },
        )?;

        let depth5_err = store.create_project(
            &op,
            &CreateProjectRequest {
                name: "Level 5 Rejected".to_string(),
                description: String::new(),
                workspace_dir: String::new(),
                parent_project_id: Some(c3.id),
                sandbox_profile_id: None,
            },
        );
        assert!(matches!(depth5_err, Err(e) if e.code == ErrorCode::InvalidInput));

        let self_cycle = store.update_project(
            &op,
            &p1.id,
            &UpdateProjectRequest {
                name: None,
                description: None,
                parent_project_id: Some(Some(p1.id.clone())),
                sandbox_profile_id: None,
            },
        );
        assert!(matches!(self_cycle, Err(e) if e.code == ErrorCode::InvalidInput));

        let desc_cycle = store.update_project(
            &op,
            &p1.id,
            &UpdateProjectRequest {
                name: None,
                description: None,
                parent_project_id: Some(Some(c2.id.clone())),
                sandbox_profile_id: None,
            },
        );
        assert!(matches!(desc_cycle, Err(e) if e.code == ErrorCode::InvalidInput));

        let subtree_too_deep = store.reorder_projects(
            &op,
            &ReorderProjectsRequest {
                parent_project_id: Some(p2.id.clone()),
                project_ids: vec![p1.id.clone()],
            },
        );
        assert!(matches!(subtree_too_deep, Err(e) if e.code == ErrorCode::InvalidInput));

        let ctrl_name_err = store.update_project(
            &op,
            &p1.id,
            &UpdateProjectRequest {
                name: Some("Bad\nName".to_string()),
                description: None,
                parent_project_id: None,
                sandbox_profile_id: None,
            },
        );
        assert!(matches!(ctrl_name_err, Err(e) if e.code == ErrorCode::InvalidInput));

        let renamed = store.update_project(
            &op,
            &p1.id,
            &UpdateProjectRequest {
                name: Some("Root Alpha Renamed".to_string()),
                description: Some("Updated desc".to_string()),
                parent_project_id: None,
                sandbox_profile_id: None,
            },
        )?;
        assert_eq!(renamed.name, "Root Alpha Renamed");
        assert_eq!(renamed.slug, "root-alpha-renamed");
        assert_eq!(renamed.description, "Updated desc");

        store.delete_project(&op, &c1.id)?;
        let after_del = store.list_projects(&op)?;
        let c2_after = after_del
            .iter()
            .find(|p| p.id == c2.id)
            .ok_or("c2 should survive parent deletion")?;
        assert_eq!(c2_after.parent_project_id.as_ref(), Some(&p1.id));

        store.delete_project(&op, &p1.id)?;
        let after_root_del = store.list_projects(&op)?;
        let c2_promoted = after_root_del
            .iter()
            .find(|p| p.id == c2.id)
            .ok_or("c2 should be promoted to top-level")?;
        assert_eq!(c2_promoted.parent_project_id, None);

        let reordered = store.reorder_projects(
            &op,
            &ReorderProjectsRequest {
                parent_project_id: None,
                project_ids: vec![c2.id.clone(), p2.id.clone()],
            },
        )?;
        let top_ids: Vec<&str> = reordered
            .iter()
            .filter(|p| p.parent_project_id.is_none())
            .map(|p| p.id.as_str())
            .collect();
        assert_eq!(top_ids, vec![c2.id.as_str(), p2.id.as_str()]);

        Ok(())
    }

    #[test]
    fn list_workers_global_does_not_truncate_multi_depth_fleets_above_500()
    -> Result<(), Box<dyn std::error::Error>> {
        let tmp = tempfile::tempdir()?;
        let db_path = tmp.path().join("captain.db");
        let store = CaptainStore::open(&db_path)?;
        let ws = WorkspaceId::default_workspace();
        let op = Principal::operator(ws.clone(), "operator");

        let proj = store.create_project(
            &op,
            &CreateProjectRequest {
                name: "Fleet".to_string(),
                description: String::new(),
                workspace_dir: String::new(),
                parent_project_id: None,
                sandbox_profile_id: None,
            },
        )?;
        let m_a = store.create_mission_full(
            &op,
            Some(&proj.id),
            None,
            Some("Swarm"),
            Some("nova"),
            "",
            "",
            "",
            "",
            ProviderPlan::Claude,
            None,
            None,
        )?;
        let m_b = store.create_mission_full(
            &op,
            Some(&proj.id),
            None,
            Some("Remnant"),
            Some("atlas"),
            "",
            "",
            "",
            "",
            ProviderPlan::Claude,
            None,
            None,
        )?;

        {
            let conn = store.conn.lock();
            for i in 0..450 {
                let wid = format!("w-a{i:04}");
                conn.execute(
                    "INSERT INTO workers (id, workspace_id, mission_id, parent_worker_id, depth, name, avatar, title, prompt, provider, model, reasoning_effort, branch, worktree_path, state, created_at, updated_at) \
                     VALUES (?1, ?2, ?3, NULL, 1, ?4, 'orb', ?4, 'task', 'claude', 'claude-sonnet-4-6', 'medium', 'b', 'wt', 'ready_for_review', ?5, ?5)",
                    params![wid, ws.as_str(), m_a.id.as_str(), format!("A-{i}"), 1_700_000_000_i64 + i64::from(i)],
                )?;
            }
            for i in 0..30 {
                let wid = format!("w-b1-{i:02}");
                conn.execute(
                    "INSERT INTO workers (id, workspace_id, mission_id, parent_worker_id, depth, name, avatar, title, prompt, provider, model, reasoning_effort, branch, worktree_path, state, created_at, updated_at) \
                     VALUES (?1, ?2, ?3, NULL, 1, ?4, 'orb', ?4, 'task', 'claude', 'claude-sonnet-4-6', 'medium', 'b', 'wt', 'ready_for_review', ?5, ?5)",
                    params![wid, ws.as_str(), m_b.id.as_str(), format!("B1-{i}"), 1_700_001_000_i64 + i64::from(i)],
                )?;
            }
            for i in 0..40 {
                let wid = format!("w-b2-{i:02}");
                conn.execute(
                    "INSERT INTO workers (id, workspace_id, mission_id, parent_worker_id, depth, name, avatar, title, prompt, provider, model, reasoning_effort, branch, worktree_path, state, created_at, updated_at) \
                     VALUES (?1, ?2, ?3, 'w-b1-00', 2, ?4, 'orb', ?4, 'task', 'claude', 'claude-sonnet-4-6', 'medium', 'b', 'wt', 'running', ?5, ?5)",
                    params![wid, ws.as_str(), m_b.id.as_str(), format!("B2-{i}"), 1_700_002_000_i64 + i64::from(i)],
                )?;
            }
            for i in 0..20 {
                let wid = format!("w-b3-{i:02}");
                conn.execute(
                    "INSERT INTO workers (id, workspace_id, mission_id, parent_worker_id, depth, name, avatar, title, prompt, provider, model, reasoning_effort, branch, worktree_path, state, created_at, updated_at) \
                     VALUES (?1, ?2, ?3, 'w-b2-00', 3, ?4, 'orb', ?4, 'task', 'claude', 'claude-sonnet-4-6', 'medium', 'b', 'wt', 'ready_for_review', ?5, ?5)",
                    params![wid, ws.as_str(), m_b.id.as_str(), format!("B3-{i}"), 1_700_003_000_i64 + i64::from(i)],
                )?;
            }
        }

        let all_workers = store.list_workers(&op, None)?;
        let m_b_workers = store.list_workers(&op, Some(&m_b.id))?;
        let m_b_from_global: Vec<&Worker> = all_workers
            .iter()
            .filter(|w| w.mission_id == m_b.id)
            .collect();

        assert_eq!(all_workers.len(), 540);
        assert_eq!(m_b_workers.len(), 90);
        assert_eq!(m_b_from_global.len(), m_b_workers.len());
        assert_eq!(
            m_b_from_global.iter().filter(|w| w.depth == 3).count(),
            20,
            "all depth-3 crewmates must appear in global /v1/workers"
        );

        Ok(())
    }

    #[test]
    fn list_workers_prioritizes_active_over_terminal_when_capped()
    -> Result<(), Box<dyn std::error::Error>> {
        let tmp = tempfile::tempdir()?;
        let db_path = tmp.path().join("captain.db");
        let store = CaptainStore::open(&db_path)?;
        let ws = WorkspaceId::default_workspace();
        let op = Principal::operator(ws.clone(), "operator");

        let proj = store.create_project(
            &op,
            &CreateProjectRequest {
                name: "CapTest".to_string(),
                description: String::new(),
                workspace_dir: String::new(),
                parent_project_id: None,
                sandbox_profile_id: None,
            },
        )?;
        let mission = store.create_mission_full(
            &op,
            Some(&proj.id),
            None,
            Some("Cap"),
            Some("nova"),
            "",
            "",
            "",
            "",
            ProviderPlan::Claude,
            None,
            None,
        )?;

        {
            let conn = store.conn.lock();
            conn.execute(
                "INSERT INTO workers (id, workspace_id, mission_id, parent_worker_id, depth, name, avatar, title, prompt, provider, model, reasoning_effort, branch, worktree_path, state, created_at, updated_at) \
                 VALUES ('w-term-old', ?1, ?2, NULL, 1, 'TermOld', 'orb', 't', 'p', 'claude', 'claude-sonnet-4-6', 'medium', 'b', 'wt', 'aborted', 100, 100)",
                params![ws.as_str(), mission.id.as_str()],
            )?;
            conn.execute(
                "INSERT INTO workers (id, workspace_id, mission_id, parent_worker_id, depth, name, avatar, title, prompt, provider, model, reasoning_effort, branch, worktree_path, state, created_at, updated_at) \
                 VALUES ('w-term-new', ?1, ?2, NULL, 1, 'TermNew', 'orb', 't', 'p', 'claude', 'claude-sonnet-4-6', 'medium', 'b', 'wt', 'failed', 101, 900)",
                params![ws.as_str(), mission.id.as_str()],
            )?;
            conn.execute(
                "INSERT INTO workers (id, workspace_id, mission_id, parent_worker_id, depth, name, avatar, title, prompt, provider, model, reasoning_effort, branch, worktree_path, state, created_at, updated_at) \
                 VALUES ('w-act-1', ?1, ?2, NULL, 1, 'Act1', 'orb', 't', 'p', 'claude', 'claude-sonnet-4-6', 'medium', 'b', 'wt', 'running', 200, 200)",
                params![ws.as_str(), mission.id.as_str()],
            )?;
            conn.execute(
                "INSERT INTO workers (id, workspace_id, mission_id, parent_worker_id, depth, name, avatar, title, prompt, provider, model, reasoning_effort, branch, worktree_path, state, created_at, updated_at) \
                 VALUES ('w-act-2', ?1, ?2, 'w-act-1', 2, 'Act2', 'orb', 't', 'p', 'claude', 'claude-sonnet-4-6', 'medium', 'b', 'wt', 'ready_for_review', 201, 201)",
                params![ws.as_str(), mission.id.as_str()],
            )?;
            conn.execute(
                "INSERT INTO workers (id, workspace_id, mission_id, parent_worker_id, depth, name, avatar, title, prompt, provider, model, reasoning_effort, branch, worktree_path, state, created_at, updated_at) \
                 VALUES ('w-act-3', ?1, ?2, 'w-act-2', 3, 'Act3', 'orb', 't', 'p', 'claude', 'claude-sonnet-4-6', 'medium', 'b', 'wt', 'queued', 202, 202)",
                params![ws.as_str(), mission.id.as_str()],
            )?;
        }

        let capped = store.list_workers_with_limit(&op, None, 4, WORKER_SELECT_COLS)?;
        let ids: Vec<&str> = capped.iter().map(|w| w.id.as_str()).collect();
        assert_eq!(ids, vec!["w-term-new", "w-act-1", "w-act-2", "w-act-3"]);

        Ok(())
    }
}

#[cfg(test)]
mod read_path_tests {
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

    #[test]
    fn mission_snapshot_tracks_external_commits_and_workspace_scope() -> TestResult {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("test.db");
        let store = CaptainStore::open(&path)?;
        add_mission(&store, "Alpha")?;
        let op = operator();
        for _ in 0..3 * READ_POOL_SIZE {
            assert_eq!(store.list_missions(&op)?[0].title, "Alpha");
        }
        assert!(
            store
                .mission_snapshots
                .iter()
                .all(|slot| slot.lock().as_ref().is_some_and(|m| m.rows.is_some()))
        );
        let writer = Connection::open(&path)?;
        writer.execute("UPDATE missions SET title='New title'", [])?;
        for _ in 0..2 * READ_POOL_SIZE {
            assert_eq!(store.list_missions(&op)?[0].title, "New title");
        }
        writer.execute("UPDATE missions SET title='After refresh'", [])?;
        store.refresh_planner_statistics()?;
        assert!(
            store
                .mission_snapshots
                .iter()
                .all(|slot| slot.lock().is_none())
        );
        for _ in 0..2 * READ_POOL_SIZE {
            assert_eq!(store.list_missions(&op)?[0].title, "After refresh");
        }
        let other = Principal::operator(WorkspaceId::parse("ws-other")?, "other");
        assert!(store.list_missions(&other)?.is_empty());
        writer.execute("UPDATE missions SET goal=?1", ["a".repeat(130 * 1024)])?;
        for _ in 0..3 * READ_POOL_SIZE {
            assert_eq!(store.list_missions(&op)?[0].goal.len(), 130 * 1024);
        }
        assert!(
            store
                .mission_snapshots
                .iter()
                .all(|slot| slot.lock().as_ref().is_some_and(|m| m.rows.is_none()))
        );
        Ok(())
    }

    #[test]
    fn direct_activity_ignores_nested_workers_and_wide_fields() -> TestResult {
        let temp = tempfile::tempdir()?;
        let store = CaptainStore::open(temp.path().join("test.db"))?;
        let op = operator();
        let mid = add_mission(&store, "Crew")?.id;
        let other = add_mission(&store, "Other")?.id;
        let ws = &op.workspace_id;
        let direct = store.spawn_worker(&op, &mid, "Direct", "task", ProviderPlan::Claude)?;
        let nested = store.spawn_worker_nested(
            &op,
            &mid,
            Some(&direct.id),
            Some("Nested"),
            None,
            "Nested",
            "task",
            ProviderPlan::Claude,
        )?;
        assert_eq!(store.active_direct_workers(ws, &mid)?, 1);
        assert!(store.has_busy_direct_worker(ws, &mid, &[])?);
        assert_eq!(store.active_direct_workers(ws, &other)?, 0);
        // Invalid prompt text would fail a full Worker read.
        store.conn.lock().execute(
            "UPDATE workers SET prompt=zeroblob(1048576),state='ready_for_review' WHERE id=?1",
            [direct.id.as_str()],
        )?;
        assert_eq!(store.active_direct_workers(ws, &mid)?, 0);
        assert!(!store.has_busy_direct_worker(ws, &mid, &[nested.id.as_str().to_owned()])?);
        assert!(store.has_busy_direct_worker(ws, &mid, &[direct.id.as_str().to_owned()])?);
        assert!(!store.has_busy_direct_worker(ws, &other, &[direct.id.as_str().to_owned()])?);
        assert_eq!(
            store.inflight_worker_ids(i64::MAX)?,
            vec![(ws.clone(), nested.id)]
        );
        assert!(
            store
                .list_workers_lite(&op, Some(&mid))?
                .iter()
                .all(|w| w.prompt.is_empty())
        );
        assert!(store.list_workers(&op, Some(&mid)).is_err());
        Ok(())
    }

    #[test]
    fn watchdog_joins_ownership_without_loading_run_or_worker_text() -> TestResult {
        let temp = tempfile::tempdir()?;
        let store = CaptainStore::open(temp.path().join("test.db"))?;
        let op = operator();
        let mid = add_mission(&store, "Crew")?.id;
        let w = store.spawn_worker(&op, &mid, "Direct", "task", ProviderPlan::Claude)?;
        for worker in [None, Some(w.id.clone())] {
            store.create_agent_run(&NewAgentRun {
                workspace_id: op.workspace_id.clone(),
                mission_id: mid.clone(),
                worker_id: worker,
                actor_name: "run".to_owned(),
                provider: ProviderPlan::Claude,
                model: "m".to_owned(),
                program: "claude".to_owned(),
                workdir: String::new(),
                reply_dest_json: "\"Human\"".to_owned(),
                had_session: false,
                steer_message: None,
            })?;
        }
        assert!(store.unowned_runs()?.is_empty());
        store
            .conn
            .lock()
            .execute("UPDATE agent_runs SET steer_message=zeroblob(1048576)", [])?;
        store.conn.lock().execute(
            "UPDATE workers SET state='failed' WHERE id=?1",
            [w.id.as_str()],
        )?;
        assert_eq!(store.unowned_runs()?, vec![(mid.clone(), Some(w.id))]);
        store.conn.lock().execute(
            "UPDATE missions SET status='archived' WHERE id=?1",
            [mid.as_str()],
        )?;
        assert_eq!(store.unowned_runs()?.len(), 2);
        Ok(())
    }

    #[test]
    fn chat_cursors_use_rowid_ties_and_never_hydrate_lookahead() -> TestResult {
        let store = CaptainStore::open(":memory:")?;
        let op = operator();
        let mid = add_mission(&store, "Chat")?.id;
        let other = add_mission(&store, "Other")?.id;
        let mut ids = Vec::new();
        for body in ["one", "two", "three", "four"] {
            ids.push(
                store
                    .send_chat_message(&op, &mid, None, None, None, body)?
                    .id,
            );
        }
        store
            .conn
            .lock()
            .execute("UPDATE chat_messages SET created_at=1", [])?;
        // Reading the extra row's body as text would return InvalidColumnType.
        store.conn.lock().execute(
            "UPDATE chat_messages SET body=zeroblob(1048576) WHERE id=?1",
            [&ids[3]],
        )?;
        let (page, more) = store.list_chat_messages_after(&op, &mid, None, Some(2), &ids[0])?;
        assert!(more);
        assert_eq!(
            page.iter().map(|m| m.body.as_str()).collect::<Vec<_>>(),
            ["two", "three"]
        );
        assert_eq!(
            store.list_chat_messages_after(&op, &other, None, None, &ids[0])?,
            (Vec::new(), false)
        );
        store.conn.lock().execute(
            "UPDATE chat_messages SET body='four' WHERE id=?1",
            [&ids[3]],
        )?;
        let (page, more) = store.list_chat_messages_after(&op, &mid, None, Some(2), &ids[2])?;
        assert!(!more);
        assert_eq!(page[0].id, ids[3]);
        store.conn.lock().execute(
            "UPDATE chat_messages SET body=zeroblob(1048576) WHERE id=?1",
            [&ids[0]],
        )?;
        let (page, more) =
            store.list_chat_messages_page(&op, &mid, None, Some(2), Some(&ids[3]))?;
        assert!(more);
        assert_eq!(page[0].id, ids[1]);
        Ok(())
    }

    #[test]
    fn replay_checks_the_workspace_cursor_in_the_same_snapshot() -> TestResult {
        let store = CaptainStore::open(":memory:")?;
        let ws = WorkspaceId::default_workspace();
        let other = WorkspaceId::parse("other")?;
        for workspace in [&ws, &other, &ws] {
            store.append_event(
                workspace,
                None,
                None,
                ActorType::System,
                "test",
                "event",
                "ok",
            )?;
        }
        let cursor = store.max_event_seq(&other)? - 1;
        assert_eq!(
            store
                .replay_events(&ws, cursor, 128)?
                .ok_or("missing page")?
                .len(),
            1
        );
        assert!(store.replay_events(&other, cursor, 128)?.is_none());
        store
            .conn
            .lock()
            .execute("DELETE FROM events WHERE seq=?1", [cursor])?;
        assert!(store.replay_events(&ws, cursor, 128)?.is_none());
        Ok(())
    }

    fn add_shared_file_row(
        store: &CaptainStore,
        mission: &Mission,
        path: &str,
        author: &str,
    ) -> Result<(), rusqlite::Error> {
        store.conn.lock().execute(
            "INSERT INTO shared_files (workspace_id, mission_id, path, content, size_bytes, updated_by, updated_at) VALUES (?1, ?2, ?3, '', 7, ?4, 100)",
            params![mission.workspace_id.as_str(), mission.id.as_str(), path, author],
        )?;
        Ok(())
    }

    /// The ordering and cut `list_workers` used to ask SQLite for, kept as the reference.
    const SQL_WORKER_ORDER: &str = "SELECT id FROM ( \
        SELECT id, depth, created_at FROM workers \
        WHERE workspace_id = ?1 AND (?2 IS NULL OR mission_id = ?2) \
        ORDER BY \
            CASE WHEN state IN ('merged', 'aborted', 'failed') THEN 1 ELSE 0 END ASC, \
            CASE WHEN state IN ('merged', 'aborted', 'failed') THEN -updated_at ELSE depth END ASC, \
            created_at ASC, \
            id ASC \
        LIMIT ?3 \
    ) ORDER BY depth ASC, created_at ASC, id ASC";

    #[test]
    fn worker_lists_keep_the_order_and_the_cut_sqlite_used_to_produce() -> TestResult {
        let tmp = tempfile::tempdir()?;
        let store = CaptainStore::open(tmp.path().join("captain.db"))?;
        let op = operator();
        let alpha = add_mission(&store, "Alpha")?;
        let beta = add_mission(&store, "Beta")?;
        let states = [
            "queued",
            "running",
            "needs_human",
            "ready_for_review",
            "merged",
            "aborted",
            "failed",
        ];
        let total = 48;
        let mut seed: u64 = 0x5EED;
        for i in 0..total {
            let mission = if i % 3 == 0 { &beta } else { &alpha };
            let worker = store.spawn_worker_nested(
                &op,
                &mission.id,
                None,
                Some(&format!("Crew {i}")),
                Some("orb"),
                "Task",
                "Prompt",
                ProviderPlan::Claude,
            )?;
            // why: few distinct values, so equal depths and timestamps are common and the tie-breaks are exercised
            let mut next = |modulus: u64| {
                seed = seed
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                i64::try_from((seed >> 33) % modulus).unwrap_or(0)
            };
            let state = states[usize::try_from(next(7)).unwrap_or(0)];
            store.conn.lock().execute(
                "UPDATE workers SET state = ?1, depth = ?2, created_at = ?3, updated_at = ?4 WHERE id = ?5",
                params![
                    state,
                    1 + next(4),
                    1_700_000_000 + next(5),
                    1_700_000_100 + next(6),
                    worker.id.as_str()
                ],
            )?;
        }

        for filter in [None, Some(&alpha.id), Some(&beta.id)] {
            for limit in [1_usize, 2, 7, 15, 31, 32, 33, 47, 48, 49, 10_000] {
                let expected: Vec<String> = {
                    let conn = store.conn.lock();
                    let mut stmt = conn.prepare(SQL_WORKER_ORDER)?;
                    stmt.query_map(
                        params![
                            op.workspace_id.as_str(),
                            filter.map(MissionId::as_str),
                            i64::try_from(limit)?
                        ],
                        |r| r.get(0),
                    )?
                    .collect::<Result<_, _>>()?
                };
                for cols in [WORKER_LITE_SELECT_COLS, WORKER_SELECT_COLS] {
                    let listed: Vec<String> = store
                        .list_workers_with_limit(&op, filter, limit, cols)?
                        .into_iter()
                        .map(|w| w.id.as_str().to_string())
                        .collect();
                    assert_eq!(listed, expected, "limit {limit}, mission {filter:?}");
                }
            }
        }
        Ok(())
    }

    #[test]
    fn readers_see_commits_at_once_and_never_wait_for_an_open_write() -> TestResult {
        let tmp = tempfile::tempdir()?;
        let store = CaptainStore::open(tmp.path().join("captain.db"))?;
        assert_eq!(store.read_pool.len(), READ_POOL_SIZE);
        add_mission(&store, "Alpha")?;
        assert_eq!(store.list_missions(&operator())?.len(), 1);

        let mut writer = store.conn.lock();
        let tx = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("UPDATE missions SET title = 'uncommitted'", [])?;
        let titles: Vec<String> = std::thread::scope(|scope| {
            let readers: Vec<_> = (0..READ_POOL_SIZE * 2)
                .map(|_| scope.spawn(|| store.list_missions(&operator())))
                .collect();
            readers
                .into_iter()
                .map(|r| Ok(r.join().expect("reader thread")?.remove(0).title))
                .collect::<Result<_, CaptainError>>()
        })?;
        assert!(titles.iter().all(|t| t == "Alpha"), "{titles:?}");
        tx.commit()?;
        drop(writer);
        assert_eq!(store.list_missions(&operator())?[0].title, "uncommitted");
        Ok(())
    }

    #[test]
    fn pooled_connections_refuse_writes_and_closing_removes_the_wal() -> TestResult {
        let tmp = tempfile::tempdir()?;
        let db_path = tmp.path().join("captain.db");
        let store = CaptainStore::open(&db_path)?;
        add_mission(&store, "Alpha")?;
        for _ in 0..READ_POOL_SIZE {
            let reader = store.read_conn();
            assert!(reader.execute("DELETE FROM missions", []).is_err());
        }
        let wal = tmp.path().join("captain.db-wal");
        assert!(wal.exists());
        drop(store);
        assert!(
            !wal.exists(),
            "the writer must close last and fold in the WAL"
        );
        assert_eq!(
            CaptainStore::open(&db_path)?
                .list_missions(&operator())?
                .len(),
            1
        );
        Ok(())
    }

    #[test]
    fn in_memory_store_reads_through_the_main_connection() -> TestResult {
        let store = CaptainStore::open(":memory:")?;
        assert!(store.read_pool.is_empty());
        add_mission(&store, "Alpha")?;
        assert_eq!(store.list_missions(&operator())?.len(), 1);
        Ok(())
    }

    #[test]
    fn lite_workers_drop_only_the_heavy_fields() -> TestResult {
        let tmp = tempfile::tempdir()?;
        let store = CaptainStore::open(tmp.path().join("captain.db"))?;
        let mission = add_mission(&store, "Alpha")?;
        let prompt = "p".repeat(5_000);
        store.spawn_worker(
            &operator(),
            &mission.id,
            "Task",
            &prompt,
            ProviderPlan::Claude,
        )?;
        store.conn.lock().execute(
            "UPDATE workers SET last_summary = ?1, touched_files_json = '[\"a.rs\"]'",
            params!["é".repeat(1_000)],
        )?;

        let full = store.list_workers(&operator(), Some(&mission.id))?;
        assert_eq!(full[0].prompt, prompt);
        assert_eq!(full[0].touched_files, ["a.rs"]);
        let mut expected = full;
        expected[0].prompt.clear();
        expected[0].touched_files.clear();
        expected[0].last_summary = "é".repeat(240);
        assert_eq!(
            store.list_workers_lite(&operator(), Some(&mission.id))?,
            expected
        );
        assert_eq!(store.list_workers_lite(&operator(), None)?, expected);
        Ok(())
    }

    #[test]
    fn workspace_author_lookups_use_the_path_index() -> TestResult {
        let store = CaptainStore::open(":memory:")?;
        let conn = store.read_conn();
        for count in [1, SHARED_PATH_LOOKUP_CHUNK] {
            let plan = format!("EXPLAIN QUERY PLAN {}", shared_authors_query(count));
            let mut stmt = conn.prepare(&plan)?;
            let paths = vec!["path"; count + 2];
            let details = stmt
                .query_map(params_from_iter(paths), |row| row.get::<_, String>(3))?
                .collect::<Result<Vec<_>, _>>()?;
            assert!(
                details
                    .iter()
                    .any(|d| d.contains("SEARCH shared_files") && d.contains("path=?")),
                "{details:?}"
            );
            assert!(!details.iter().any(|d| d.contains("SCAN shared_files")));
        }
        Ok(())
    }

    #[test]
    fn adaptive_scan_counts_skipped_entries_and_honors_the_deadline() -> TestResult {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        fs::create_dir_all(root.join("target"))?;
        fs::write(root.join("target/generated"), "ignored")?;
        fs::create_dir_all(root.join("docs"))?;
        fs::write(root.join("docs/visible"), "ok")?;
        let scan = |end| scan_shared_workspace_disk_bounded(root, 600, 600, &[], end);
        assert!(scan(Some(Instant::now())).2);
        for n in 0..1_500 {
            fs::write(root.join(format!(".hidden{n}")), "")?;
        }
        assert!(scan(Some(Instant::now() + Duration::from_secs(30))).2);
        let (files, folders, truncated) = scan(None);
        assert!(!truncated);
        assert_eq!(folders, ["docs"]);
        assert_eq!(files.into_keys().collect::<Vec<_>>(), ["docs/visible"]);
        Ok(())
    }

    #[test]
    fn bounded_workers_keep_open_rows_and_the_latest_finished_with_stable_ties() -> TestResult {
        let tmp = tempfile::tempdir()?;
        let store = CaptainStore::open(tmp.path().join("test.db"))?;
        let op = operator();
        let mission = add_mission(&store, "Alpha")?;
        let mut crew = Vec::new();
        for (idx, state) in [
            "ready_for_review",
            "failed",
            "aborted",
            "merged",
            "needs_human",
        ]
        .iter()
        .enumerate()
        {
            let w = store.spawn_worker(
                &op,
                &mission.id,
                &format!("Job {idx}"),
                "Prompt",
                ProviderPlan::Claude,
            )?;
            store.conn.lock().execute(
                "UPDATE workers SET state=?1, updated_at=?2 WHERE id=?3",
                params![state, if idx == 1 { 1 } else { 2 }, w.id.as_str()],
            )?;
            crew.push(w.id);
        }
        let all = store.list_workers_lite(&op, Some(&mission.id))?;
        for limit in [0, 1, 2, 3, usize::MAX] {
            let got = store.list_workers_lite_limited(&op, &mission.id, limit)?;
            let latest = std::cmp::min(&crew[2], &crew[3]);
            let expected: Vec<_> = all
                .iter()
                .filter(|w| {
                    !w.state.is_terminal()
                        || limit >= 3
                        || (limit == 2 && w.id != crew[1])
                        || (limit == 1 && w.id == *latest)
                })
                .collect();
            assert_eq!(got.iter().collect::<Vec<_>>(), expected);
        }
        Ok(())
    }

    #[test]
    fn workspace_listings_join_disk_files_with_recorded_authors_and_readers() -> TestResult {
        let tmp = tempfile::tempdir()?;
        let store = CaptainStore::open(tmp.path().join("captain.db"))?;
        let op = operator();
        let mission = add_mission(&store, "Alpha")?;
        let root = store.shared_workspace_dir(&mission.id);
        fs::create_dir_all(root.join("docs"))?;
        for i in 0..SHARED_PATH_LOOKUP_CHUNK + 5 {
            fs::write(root.join(format!("docs/f{i:04}.md")), "x")?;
            add_shared_file_row(&store, &mission, &format!("docs/f{i:04}.md"), "Scout")?;
        }
        fs::write(root.join("new.md"), "hello")?;
        add_shared_file_row(&store, &mission, "deleted.md", "Ghost")?;
        for reader in ["Zed", "Amy"] {
            store.record_shared_file_read(
                &mission.workspace_id,
                &mission.id,
                "docs/f0404.md",
                reader,
            )?;
        }

        let (all, folders, total, _) = store.list_shared_workspace_with_stats(&op, &mission.id)?;
        assert_eq!(
            (all.len(), total),
            (406, 406),
            "deleted.md is gone from disk"
        );
        assert_eq!(folders, ["docs"]);
        assert_eq!(all[404].path, "docs/f0404.md");
        assert_eq!(all[404].updated_by, "Scout");
        assert_eq!(all[404].read_by, ["Amy", "Zed"]);
        assert_eq!((all[405].path.as_str(), all[405].size_bytes), ("new.md", 5));
        assert_eq!(all[405].updated_by, "agent");

        // Exercise both decisions independent of load on the test machine.
        let (browse, _, _, lazy) =
            store.browse_with_budget(&op, &mission.id, 600, Duration::from_secs(30))?;
        assert_eq!((browse, lazy), (all.clone(), false));
        let (root_files, root_dirs, count, lazy) =
            store.browse_with_budget(&op, &mission.id, 600, Duration::ZERO)?;
        assert!(lazy);
        assert_eq!(root_files, all[405..]);
        assert_eq!(root_dirs, ["docs"]);
        assert_eq!(count, 1);
        let (in_dir, _) = store.list_shared_dir_entries(&op, &mission.id, "docs")?;
        assert_eq!(in_dir, all[..405]);
        let (found, _, _) = store.search_shared_workspace(&op, &mission.id, "F0404", 200)?;
        assert_eq!(found, all[404..405]);
        let (preview, _) = store.list_shared_workspace_preview(&op, &mission.id, 24)?;
        assert_eq!(preview.len(), 24);
        assert!(preview.iter().all(|f| all.contains(f)));
        Ok(())
    }

    #[test]
    fn listings_without_a_shared_directory_are_capped_but_report_the_real_total() -> TestResult {
        let tmp = tempfile::tempdir()?;
        let store = CaptainStore::open(tmp.path().join("captain.db"))?;
        let op = operator();
        let mission = add_mission(&store, "Alpha")?;
        let _ = fs::remove_dir_all(store.shared_workspace_dir(&mission.id));
        for i in 0..30 {
            add_shared_file_row(&store, &mission, &format!("f{i:02}.md"), "Scout")?;
        }
        let (preview, _) = store.list_shared_workspace_preview(&op, &mission.id, 24)?;
        assert_eq!(preview.len(), 24);
        assert_eq!(
            (preview[0].path.as_str(), preview[0].size_bytes),
            ("f00.md", 7)
        );
        let (files, _, total, lazy) = store.list_shared_workspace_adaptive(&op, &mission.id, 10)?;
        assert_eq!((files.len(), total, lazy), (10, 30, true));
        let (files, _, total, lazy) = store.list_shared_workspace_adaptive(&op, &mission.id, 30)?;
        assert_eq!((files.len(), total, lazy), (30, 30, false));
        Ok(())
    }
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;
    use helmroom_core::contract::{CreateScheduleRequest, UpdateScheduleRequest};
    use helmroom_core::schedules::ScheduleKind;

    fn setup() -> (tempfile::TempDir, CaptainStore, Principal, Mission) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let store = CaptainStore::open(tmp.path().join("captain.db")).expect("open");
        let op = Principal::operator(WorkspaceId::default_workspace(), "operator");
        let mission = store
            .create_mission(&op, "Cap", "Goal", "", "main", ProviderPlan::Claude)
            .expect("mission");
        (tmp, store, op, mission)
    }

    fn running_worker(store: &CaptainStore, op: &Principal, mission: &Mission) -> Worker {
        let w = store
            .spawn_worker(op, &mission.id, "Scout", "Look", ProviderPlan::Claude)
            .expect("worker");
        store
            .transition_worker(op, &w.id, WorkerTransition::Start, None)
            .expect("start")
    }

    fn open_questions(store: &CaptainStore, op: &Principal) -> usize {
        store
            .list_inbox(op, None, true)
            .expect("inbox")
            .iter()
            .filter(|i| i.status == InboxStatus::Open)
            .count()
    }

    #[test]
    fn archiving_a_captain_stops_its_crew_and_closes_its_questions() {
        let (_tmp, store, op, mission) = setup();
        let worker = running_worker(&store, &op, &mission);
        for wid in [None, Some(&worker.id)] {
            store
                .ask_inbox(&op, &mission.id, wid, InboxKind::Question, "Which one?")
                .expect("ask");
        }
        assert_eq!(open_questions(&store, &op), 2);
        let archived = store.archive_mission(&op, &mission.id).expect("archive");
        assert_eq!(archived.status, MissionStatus::Archived);
        assert_eq!(
            store.get_worker(&op, &worker.id).expect("worker").state,
            WorkerState::Aborted
        );
        assert_eq!(open_questions(&store, &op), 0);
    }

    #[test]
    fn stopping_a_crewmate_closes_only_its_own_questions() {
        let (_tmp, store, op, mission) = setup();
        let worker = running_worker(&store, &op, &mission);
        for wid in [None, Some(&worker.id)] {
            store
                .ask_inbox(&op, &mission.id, wid, InboxKind::Question, "Which one?")
                .expect("ask");
        }
        store
            .abort_worker_subtree(&op, &worker.id, "stop")
            .expect("abort");
        assert_eq!(open_questions(&store, &op), 1);
    }

    #[test]
    fn a_cancelled_run_never_becomes_running_or_finished() {
        let (_tmp, store, _op, mission) = setup();
        let run = store
            .create_agent_run(&NewAgentRun {
                workspace_id: mission.workspace_id.clone(),
                mission_id: mission.id.clone(),
                worker_id: None,
                actor_name: "Cap".to_string(),
                provider: ProviderPlan::Claude,
                model: "m".to_string(),
                program: "claude".to_string(),
                workdir: String::new(),
                reply_dest_json: "\"Human\"".to_string(),
                had_session: false,
                steer_message: None,
            })
            .expect("run");
        store
            .cancel_agent_runs_for_captain(&mission.id)
            .expect("cancel");
        store
            .mark_agent_run_running(&run.id, 4242, "", "", "")
            .expect("mark");
        assert!(store.is_agent_run_cancelled(&run.id));
        store
            .finish_agent_run(&run.id, "completed")
            .expect("finish");
        assert!(store.is_agent_run_cancelled(&run.id));
        assert!(store.list_unfinished_agent_runs().expect("list").is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn workspace_writes_never_follow_symlinks_out_of_the_workspace() {
        let (tmp, store, op, mission) = setup();
        let root = store.shared_workspace_dir(&mission.id);
        fs::create_dir_all(root.join("real")).expect("dirs");
        let outside = tmp.path().join("outside");
        fs::create_dir_all(&outside).expect("outside");
        fs::write(outside.join("secret.md"), "keep").expect("secret");
        let link = std::os::unix::fs::symlink::<PathBuf, PathBuf>;
        link(outside.clone(), root.join("dir")).expect("dir link");
        link(outside.join("secret.md"), root.join("file.md")).expect("file link");
        link(outside.join("new.md"), root.join("dangling.md")).expect("dangling link");
        link(root.join("real"), root.join("inner")).expect("inner link");

        for path in ["dir/a.md", "file.md", "dangling.md"] {
            let err = store
                .write_shared_file(&op, &mission.id, path, "x")
                .expect_err(path);
            assert_eq!(err.code, ErrorCode::WorktreeEscape, "{path}");
        }
        let err = store
            .create_shared_folder(&op, &mission.id, "dir/sub")
            .expect_err("folder");
        assert_eq!(err.code, ErrorCode::WorktreeEscape);
        assert_eq!(
            fs::read_to_string(outside.join("secret.md")).expect("read"),
            "keep"
        );
        assert_eq!(fs::read_dir(&outside).expect("ls").count(), 1);

        store
            .write_shared_file(&op, &mission.id, "inner/ok.md", "x")
            .expect("links inside the workspace stay usable");
    }

    #[test]
    fn writing_to_an_unknown_captain_leaves_nothing_on_disk() {
        let (_tmp, store, op, _mission) = setup();
        let ghost = MissionId::parse("m-ghost").expect("id");
        assert!(store.write_shared_file(&op, &ghost, "a.md", "x").is_err());
        assert!(!store.shared_workspace_dir(&ghost).exists());
    }

    #[test]
    fn renaming_a_timer_keeps_its_next_run_and_orphans_are_purged_later() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let base = 1_760_000_000;
        let clock = Arc::new(helmroom_core::clock::FixedClock::new(base));
        let store = CaptainStore::open_with_clock(
            tmp.path().join("captain.db"),
            Arc::clone(&clock) as Arc<dyn Clock>,
        )
        .expect("open");
        let op = Principal::operator(WorkspaceId::default_workspace(), "operator");
        let mission = store
            .create_mission(&op, "Cap", "Goal", "", "main", ProviderPlan::Claude)
            .expect("mission");
        let sched = store
            .create_schedule(
                &op,
                &CreateScheduleRequest {
                    mission_id: mission.id.clone(),
                    worker_id: None,
                    name: "Hourly".to_string(),
                    prompt: "Check".to_string(),
                    kind: ScheduleKind::Interval,
                    interval_secs: Some(3_600),
                    cron_expr: None,
                    tz_offset_mins: Some(0),
                    tz_label: None,
                    run_at: None,
                    overlap_policy: None,
                },
            )
            .expect("schedule");
        clock.set(base + 3_000);
        let edit = |name: &str, secs: i64| UpdateScheduleRequest {
            name: Some(name.to_string()),
            interval_secs: Some(secs),
            ..UpdateScheduleRequest::default()
        };
        let renamed = store
            .update_schedule(&op, &sched.id, &edit("Pulse", 3_600))
            .expect("rename");
        assert_eq!(renamed.next_run_at, sched.next_run_at);
        let retimed = store
            .update_schedule(&op, &sched.id, &edit("Pulse", 7_200))
            .expect("retime");
        assert_eq!(
            retimed.next_run_at.map(Timestamp::unix_secs),
            Some(base + 3_000 + 7_200)
        );

        store.delete_mission(&op, &mission.id).expect("delete");
        assert_eq!(
            store.purge_expired_schedules(base + 3_001).expect("purge"),
            0
        );
        assert_eq!(
            store
                .purge_expired_schedules(base + 100_000)
                .expect("purge"),
            1,
            "a timer whose Captain is gone must not stay forever"
        );
    }

    #[test]
    fn pins_go_with_their_captain_or_crewmate_and_shared_pins_stay() {
        use helmroom_core::pins::{CreatePinRequest, PinFilter, PinScope};
        let (_tmp, store, op, mission) = setup();
        let other = store
            .create_mission(&op, "Other", "Goal", "", "main", ProviderPlan::Claude)
            .expect("other");
        let worker = running_worker(&store, &op, &mission);
        let pin = |title: &str, scope, mid: Option<&Mission>, wid: Option<&WorkerId>| {
            store
                .create_pin(
                    &op,
                    &CreatePinRequest {
                        scope,
                        mission_id: mid.map(|m| m.id.clone()),
                        worker_id: wid.cloned(),
                        title: title.to_string(),
                        body: Some("note".to_string()),
                        ..CreatePinRequest::default()
                    },
                )
                .expect(title);
        };
        pin("global", PinScope::Global, None, None);
        pin("other", PinScope::Mission, Some(&other), None);
        pin("captain", PinScope::Mission, Some(&mission), None);
        pin(
            "crewmate",
            PinScope::Worker,
            Some(&mission),
            Some(&worker.id),
        );
        let titles = || {
            let mut t: Vec<String> = store
                .list_pins(&op, &PinFilter::default())
                .expect("pins")
                .into_iter()
                .map(|p| p.title)
                .collect();
            t.sort();
            t
        };
        store
            .destroy_worker_subtree(&op, &worker.id)
            .expect("destroy");
        assert_eq!(titles(), ["captain", "global", "other"]);
        store.delete_mission(&op, &mission.id).expect("delete");
        assert_eq!(titles(), ["global", "other"]);
    }

    #[test]
    fn sanitize_cli_command_accepts_windows_paths_and_rejects_shell_injection() {
        for ok in [
            "",
            "claude-acc1",
            "/usr/local/bin/claude-acc1",
            "~/.local/bin/claude-acc1",
            r"~\AppData\Roaming\npm\claude.cmd",
            r"C:\Users\runneradmin\AppData\Local\Temp\.tmp1234\fake-claude.cmd",
            r"C:\Program Files\nodejs\claude.cmd",
        ] {
            assert_eq!(sanitize_cli_command(ok).expect(ok), ok);
        }
        for bad in [
            "claude --dangerously-skip-permissions",
            "/usr/bin/claude --flag",
            r"C:\Program Files\nodejs\claude.cmd --flag",
            r"C:\Users\alex\claude.cmd;calc.exe",
            r"C:\Users\alex\..\claude.cmd",
            "claude|cat",
            "-claude",
        ] {
            assert!(sanitize_cli_command(bad).is_err(), "expected err for {bad}");
        }
    }
}
