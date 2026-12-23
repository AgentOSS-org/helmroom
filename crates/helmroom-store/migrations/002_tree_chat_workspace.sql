-- why: adds Captain identity fields, arbitrary worker nesting (parent_worker_id/depth), scoped node chatrooms, and mission shared workspace files
ALTER TABLE missions ADD COLUMN captain_name TEXT NOT NULL DEFAULT 'Nova';
ALTER TABLE missions ADD COLUMN captain_avatar TEXT NOT NULL DEFAULT 'nova';

ALTER TABLE workers ADD COLUMN parent_worker_id TEXT;
ALTER TABLE workers ADD COLUMN depth INTEGER NOT NULL DEFAULT 1;
ALTER TABLE workers ADD COLUMN name TEXT NOT NULL DEFAULT '';
ALTER TABLE workers ADD COLUMN avatar TEXT NOT NULL DEFAULT 'orb';

CREATE TABLE IF NOT EXISTS chat_messages (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL DEFAULT 'default',
  mission_id TEXT NOT NULL REFERENCES missions(id),
  room_worker_id TEXT,
  from_worker_id TEXT,
  from_mission_id TEXT,
  sender_name TEXT NOT NULL,
  sender_role TEXT NOT NULL,
  relation TEXT NOT NULL,
  body TEXT NOT NULL,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS shared_files (
  workspace_id TEXT NOT NULL DEFAULT 'default',
  mission_id TEXT NOT NULL REFERENCES missions(id),
  path TEXT NOT NULL,
  content TEXT NOT NULL,
  size_bytes INTEGER NOT NULL DEFAULT 0,
  updated_by TEXT NOT NULL,
  updated_at INTEGER NOT NULL,
  PRIMARY KEY (workspace_id, mission_id, path)
);

CREATE INDEX IF NOT EXISTS idx_workers_parent ON workers(workspace_id, mission_id, parent_worker_id, created_at ASC);
CREATE INDEX IF NOT EXISTS idx_chat_room ON chat_messages(workspace_id, mission_id, room_worker_id, created_at ASC);
CREATE INDEX IF NOT EXISTS idx_shared_files_mission ON shared_files(workspace_id, mission_id, path ASC);
