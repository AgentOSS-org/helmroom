-- why: adds persistent Captain Pins across global, project, mission, and worker scopes with optional agent context injection
CREATE TABLE IF NOT EXISTS pins (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL DEFAULT 'default',
  scope TEXT NOT NULL,
  project_id TEXT,
  mission_id TEXT,
  worker_id TEXT,
  source_message_id TEXT,
  title TEXT NOT NULL,
  body TEXT NOT NULL,
  tags_json TEXT NOT NULL DEFAULT '[]',
  include_in_agent_context INTEGER NOT NULL DEFAULT 0,
  pinned_by TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_pins_ws_scope_updated
  ON pins(workspace_id, scope, updated_at DESC);
CREATE INDEX IF NOT EXISTS idx_pins_ws_project
  ON pins(workspace_id, project_id);
CREATE INDEX IF NOT EXISTS idx_pins_ws_mission
  ON pins(workspace_id, mission_id);
CREATE INDEX IF NOT EXISTS idx_pins_ws_source_msg
  ON pins(workspace_id, source_message_id);
