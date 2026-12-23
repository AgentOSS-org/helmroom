-- why: adds per-node model and reasoning configuration, token and cache telemetry, and workspace default worker profile settings
ALTER TABLE missions ADD COLUMN captain_model TEXT NOT NULL DEFAULT '';
ALTER TABLE missions ADD COLUMN captain_reasoning TEXT NOT NULL DEFAULT 'medium';
ALTER TABLE missions ADD COLUMN input_tokens INTEGER NOT NULL DEFAULT 0;
ALTER TABLE missions ADD COLUMN output_tokens INTEGER NOT NULL DEFAULT 0;
ALTER TABLE missions ADD COLUMN reasoning_tokens INTEGER NOT NULL DEFAULT 0;
ALTER TABLE missions ADD COLUMN cache_read_tokens INTEGER NOT NULL DEFAULT 0;
ALTER TABLE missions ADD COLUMN cache_write_tokens INTEGER NOT NULL DEFAULT 0;
ALTER TABLE missions ADD COLUMN estimated_cost_micros INTEGER NOT NULL DEFAULT 0;

ALTER TABLE workers ADD COLUMN model TEXT NOT NULL DEFAULT '';
ALTER TABLE workers ADD COLUMN reasoning_effort TEXT NOT NULL DEFAULT 'medium';
ALTER TABLE workers ADD COLUMN input_tokens INTEGER NOT NULL DEFAULT 0;
ALTER TABLE workers ADD COLUMN output_tokens INTEGER NOT NULL DEFAULT 0;
ALTER TABLE workers ADD COLUMN reasoning_tokens INTEGER NOT NULL DEFAULT 0;
ALTER TABLE workers ADD COLUMN cache_read_tokens INTEGER NOT NULL DEFAULT 0;
ALTER TABLE workers ADD COLUMN cache_write_tokens INTEGER NOT NULL DEFAULT 0;
ALTER TABLE workers ADD COLUMN estimated_cost_micros INTEGER NOT NULL DEFAULT 0;

CREATE TABLE IF NOT EXISTS workspace_settings (
  workspace_id TEXT PRIMARY KEY,
  default_provider TEXT NOT NULL DEFAULT 'codex',
  default_model TEXT NOT NULL DEFAULT 'gpt-5.4',
  default_reasoning TEXT NOT NULL DEFAULT 'medium',
  allow_agent_override INTEGER NOT NULL DEFAULT 1,
  updated_at INTEGER NOT NULL
);
