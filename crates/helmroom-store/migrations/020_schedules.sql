-- why: persist daemon-owned scheduled prompts and crash-safe idempotent firing runs
CREATE TABLE IF NOT EXISTS scheduled_prompts (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL DEFAULT 'default',
  mission_id TEXT NOT NULL,
  worker_id TEXT,
  name TEXT NOT NULL,
  prompt TEXT NOT NULL,
  kind TEXT NOT NULL,
  interval_secs INTEGER,
  cron_expr TEXT,
  tz_offset_mins INTEGER NOT NULL DEFAULT 0,
  tz_label TEXT NOT NULL DEFAULT 'UTC',
  run_at INTEGER,
  overlap_policy TEXT NOT NULL DEFAULT 'skip_if_busy',
  status TEXT NOT NULL DEFAULT 'active',
  next_run_at INTEGER,
  last_run_at INTEGER,
  last_run_status TEXT,
  last_error TEXT NOT NULL DEFAULT '',
  run_count INTEGER NOT NULL DEFAULT 0,
  created_by TEXT NOT NULL DEFAULT '',
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_sched_ws_status_next
  ON scheduled_prompts(workspace_id, status, next_run_at);

CREATE INDEX IF NOT EXISTS idx_sched_ws_mission
  ON scheduled_prompts(workspace_id, mission_id, updated_at DESC);

CREATE TABLE IF NOT EXISTS scheduled_prompt_runs (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL DEFAULT 'default',
  schedule_id TEXT NOT NULL REFERENCES scheduled_prompts(id) ON DELETE CASCADE,
  scheduled_for INTEGER NOT NULL DEFAULT 0,
  fired_at INTEGER NOT NULL,
  outcome TEXT NOT NULL,
  detail TEXT NOT NULL DEFAULT '',
  chat_message_id TEXT,
  created_at INTEGER NOT NULL
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_sched_runs_slot
  ON scheduled_prompt_runs(schedule_id, scheduled_for)
  WHERE scheduled_for > 0;

CREATE INDEX IF NOT EXISTS idx_sched_runs_sched_time
  ON scheduled_prompt_runs(workspace_id, schedule_id, fired_at DESC, created_at DESC);
