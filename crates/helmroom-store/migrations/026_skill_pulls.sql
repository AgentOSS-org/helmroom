CREATE TABLE IF NOT EXISTS skill_pulls (
  workspace_id TEXT NOT NULL,
  skill_id TEXT NOT NULL,
  mission_id TEXT NOT NULL,
  worker_id TEXT NOT NULL DEFAULT '',
  pull_count INTEGER NOT NULL DEFAULT 0,
  last_pulled_at INTEGER NOT NULL,
  PRIMARY KEY (workspace_id, skill_id, mission_id, worker_id),
  FOREIGN KEY (skill_id) REFERENCES skills(id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_skill_pulls_skill ON skill_pulls (workspace_id, skill_id);
CREATE INDEX IF NOT EXISTS idx_skill_pulls_mission ON skill_pulls (workspace_id, mission_id);

CREATE TABLE IF NOT EXISTS skill_pull_runs (
  workspace_id TEXT NOT NULL,
  skill_id TEXT NOT NULL,
  mission_id TEXT NOT NULL,
  worker_id TEXT NOT NULL DEFAULT '',
  run_id TEXT NOT NULL,
  source TEXT NOT NULL,
  pulled_at INTEGER NOT NULL,
  PRIMARY KEY (workspace_id, skill_id, mission_id, worker_id, run_id),
  FOREIGN KEY (skill_id) REFERENCES skills(id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_skill_pull_runs_skill ON skill_pull_runs (workspace_id, skill_id);
