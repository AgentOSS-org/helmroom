-- why: initial v1 schema with day-1 workspace_id tenancy and non-cascading append-only audit history
CREATE TABLE IF NOT EXISTS schema_migrations (
  version INTEGER PRIMARY KEY,
  applied_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS operators (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL DEFAULT 'default',
  handle TEXT NOT NULL,
  password_hash TEXT NOT NULL,
  role TEXT NOT NULL DEFAULT 'owner',
  created_at INTEGER NOT NULL,
  disabled_at INTEGER,
  UNIQUE(workspace_id, handle)
);

CREATE TABLE IF NOT EXISTS operator_sessions (
  session_id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL DEFAULT 'default',
  operator_id TEXT NOT NULL REFERENCES operators(id),
  handle TEXT NOT NULL,
  token_hash TEXT NOT NULL UNIQUE,
  created_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL,
  revoked_at INTEGER
);

CREATE TABLE IF NOT EXISTS login_rate_limits (
  bucket_key TEXT PRIMARY KEY,
  failures INTEGER NOT NULL DEFAULT 0,
  window_start INTEGER NOT NULL,
  locked_until INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS auth_tokens (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL DEFAULT 'default',
  label TEXT NOT NULL,
  actor_type TEXT NOT NULL,
  actor_id TEXT NOT NULL,
  mission_scope TEXT,
  worker_scope TEXT,
  scopes_json TEXT NOT NULL,
  token_hash TEXT NOT NULL UNIQUE,
  created_at INTEGER NOT NULL,
  expires_at INTEGER,
  revoked_at INTEGER
);

CREATE TABLE IF NOT EXISTS missions (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL DEFAULT 'default',
  title TEXT NOT NULL,
  goal TEXT NOT NULL,
  repo_path TEXT NOT NULL,
  target_branch TEXT NOT NULL,
  captain_provider TEXT NOT NULL,
  captain_session_id TEXT,
  status TEXT NOT NULL DEFAULT 'active',
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS workers (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL DEFAULT 'default',
  mission_id TEXT NOT NULL REFERENCES missions(id),
  title TEXT NOT NULL,
  prompt TEXT NOT NULL,
  provider TEXT NOT NULL,
  branch TEXT NOT NULL,
  worktree_path TEXT NOT NULL,
  session_id TEXT,
  state TEXT NOT NULL DEFAULT 'queued',
  files_changed INTEGER NOT NULL DEFAULT 0,
  lines_added INTEGER NOT NULL DEFAULT 0,
  lines_removed INTEGER NOT NULL DEFAULT 0,
  touched_files_json TEXT NOT NULL DEFAULT '[]',
  overlap_with_json TEXT NOT NULL DEFAULT '[]',
  last_summary TEXT NOT NULL DEFAULT '',
  diff_cache TEXT NOT NULL DEFAULT '',
  logs_json TEXT NOT NULL DEFAULT '[]',
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS inbox_items (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL DEFAULT 'default',
  mission_id TEXT NOT NULL REFERENCES missions(id),
  worker_id TEXT,
  kind TEXT NOT NULL,
  question TEXT NOT NULL,
  reply TEXT,
  status TEXT NOT NULL DEFAULT 'open',
  created_at INTEGER NOT NULL,
  answered_at INTEGER
);

CREATE TABLE IF NOT EXISTS mission_messages (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL DEFAULT 'default',
  from_mission_id TEXT,
  to_mission_id TEXT NOT NULL REFERENCES missions(id),
  sender_actor TEXT NOT NULL,
  correlation_id TEXT NOT NULL,
  hop_depth INTEGER NOT NULL DEFAULT 0,
  body TEXT NOT NULL,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS events (
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  workspace_id TEXT NOT NULL DEFAULT 'default',
  mission_id TEXT,
  worker_id TEXT,
  actor_type TEXT NOT NULL,
  actor_id TEXT NOT NULL,
  kind TEXT NOT NULL,
  summary TEXT NOT NULL,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS audit_log (
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  workspace_id TEXT NOT NULL DEFAULT 'default',
  actor_type TEXT NOT NULL,
  actor_id TEXT NOT NULL,
  action TEXT NOT NULL,
  target_id TEXT NOT NULL,
  summary TEXT NOT NULL,
  created_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_missions_ws_status ON missions(workspace_id, status, updated_at DESC);
CREATE INDEX IF NOT EXISTS idx_workers_ws_mission ON workers(workspace_id, mission_id, created_at ASC);
CREATE INDEX IF NOT EXISTS idx_inbox_ws_status ON inbox_items(workspace_id, status, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_messages_ws_corr ON mission_messages(workspace_id, correlation_id, created_at ASC);
CREATE INDEX IF NOT EXISTS idx_messages_ws_target ON mission_messages(workspace_id, to_mission_id, created_at ASC);
CREATE INDEX IF NOT EXISTS idx_events_ws_seq ON events(workspace_id, seq ASC);
CREATE INDEX IF NOT EXISTS idx_audit_ws_seq ON audit_log(workspace_id, seq DESC);
