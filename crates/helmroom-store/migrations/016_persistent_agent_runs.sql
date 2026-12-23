-- why: persists detached agent turns, OS PIDs, log paths, and queued turns across daemon restarts
CREATE TABLE IF NOT EXISTS agent_runs (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  mission_id TEXT NOT NULL,
  worker_id TEXT,
  actor_name TEXT NOT NULL,
  provider TEXT NOT NULL,
  model TEXT NOT NULL,
  program TEXT NOT NULL,
  workdir TEXT NOT NULL,
  reply_dest_json TEXT NOT NULL,
  had_session INTEGER NOT NULL DEFAULT 0,
  steer_message TEXT,
  status TEXT NOT NULL DEFAULT 'queued',
  pid INTEGER,
  stdout_path TEXT NOT NULL DEFAULT '',
  stderr_path TEXT NOT NULL DEFAULT '',
  exit_path TEXT NOT NULL DEFAULT '',
  started_at INTEGER,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_agent_runs_active ON agent_runs (status, created_at);
