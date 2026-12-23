-- why: adds Projects grouping Captains and multi-account provider seats with live probed quota fields
CREATE TABLE IF NOT EXISTS projects (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL DEFAULT 'default',
  name TEXT NOT NULL,
  slug TEXT NOT NULL,
  description TEXT NOT NULL DEFAULT '',
  workspace_dir TEXT NOT NULL DEFAULT '',
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS provider_accounts (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL DEFAULT 'default',
  provider TEXT NOT NULL,
  label TEXT NOT NULL,
  config_dir TEXT NOT NULL DEFAULT '',
  env_var_name TEXT NOT NULL DEFAULT '',
  secret_value TEXT NOT NULL DEFAULT '',
  enabled INTEGER NOT NULL DEFAULT 1,
  is_default INTEGER NOT NULL DEFAULT 0,
  five_hour_left_pct INTEGER,
  five_hour_resets_at TEXT NOT NULL DEFAULT '',
  weekly_left_pct INTEGER,
  weekly_resets_at TEXT NOT NULL DEFAULT '',
  credit_balance_micros INTEGER,
  local_tokens_5h INTEGER NOT NULL DEFAULT 0,
  local_tokens_7d INTEGER NOT NULL DEFAULT 0,
  cache_hit_pct INTEGER NOT NULL DEFAULT 0,
  estimated_cost_micros INTEGER NOT NULL DEFAULT 0,
  status_note TEXT NOT NULL DEFAULT 'Not read yet',
  last_probed_at INTEGER,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

ALTER TABLE missions ADD COLUMN project_id TEXT;
ALTER TABLE missions ADD COLUMN account_id TEXT;
ALTER TABLE workers ADD COLUMN account_id TEXT;

CREATE INDEX IF NOT EXISTS idx_projects_workspace ON projects(workspace_id, created_at ASC);
CREATE INDEX IF NOT EXISTS idx_accounts_provider ON provider_accounts(workspace_id, provider, created_at ASC);
CREATE INDEX IF NOT EXISTS idx_missions_project ON missions(workspace_id, project_id, updated_at DESC);
