//! SQLite WAL persistence, migrations, operator auth, scoped tokens, and audit ledger.
#![forbid(unsafe_code)]

mod auth;
mod db;
mod hygiene;
mod pins;
mod progress;
mod run_snapshot;
mod sandbox;
mod schedules;
mod scoped_fs;
mod skills;

pub use auth::{
    RATE_BASE_LOCKOUT_SECS, RATE_MAX_FAILURES, RATE_MAX_LOCKOUT_SECS, RATE_WINDOW_SECS,
    SESSION_TTL_SECS, hash_password, hash_token, random_hex, verify_decoy_password,
    verify_password,
};
pub use db::{
    AccountProbeUpdate, CaptainStore, MAX_LISTED_WORKSPACE_FILES, MAX_LISTED_WORKSPACE_FOLDERS,
    MetricsSnapshot, NewAgentRun, OpenSharedFileDownload, OperatorRecord, PersistentAgentRun,
    SharedFileRangeChunk, SharedImageSource, TokenMetadata, extract_workspace_ref,
    maybe_migrate_legacy_captain_data_dir, open_disk_file_for_stream, parse_http_byte_range,
    read_disk_file_range, scan_shared_workspace_disk,
};
pub use hygiene::{
    ChangedSharedFile, MAX_AUTHOR_ROWS_PER_MISSION, MAX_NEW_AUTHOR_ROWS_PER_RUN,
    RunDiskActivitySummary, SharedFilePruneSummary, SharedFileTrimSummary, WRITE_CHUNK_ROWS,
    WalCheckpointSummary,
};
pub use run_snapshot::{
    RunChangedFile, RunDiskChanges, RunDiskSnapshot, RunSnapshotLimits, existing_run_files,
};
pub use sandbox::{
    NewSandboxInstance, SandboxArtifactDir, SandboxInstanceUpdate, SandboxSecretChange,
    VerifiedSandboxProbe, require_sandbox_admin,
};
pub use schedules::ClaimedScheduleFiring;
pub use skills::{MAX_SKILL_FILE_BYTES, MAX_SKILL_FILES, MAX_SKILL_TOTAL_BYTES};
