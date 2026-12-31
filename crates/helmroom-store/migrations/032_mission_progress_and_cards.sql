CREATE TABLE IF NOT EXISTS mission_progress (
    mission_id TEXT PRIMARY KEY REFERENCES missions(id) ON DELETE CASCADE,
    workspace_id TEXT NOT NULL DEFAULT 'default',
    payload_json TEXT NOT NULL,
    paused INTEGER NOT NULL DEFAULT 0,
    updated_by TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_mission_progress_workspace
    ON mission_progress (workspace_id, updated_at DESC);

CREATE TABLE IF NOT EXISTS chat_cards (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL DEFAULT 'default',
    mission_id TEXT NOT NULL REFERENCES missions(id) ON DELETE CASCADE,
    room_worker_id TEXT REFERENCES workers(id) ON DELETE CASCADE,
    message_id TEXT NOT NULL REFERENCES chat_messages(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'open',
    payload_json TEXT NOT NULL,
    response_json TEXT,
    created_by TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_chat_cards_room
    ON chat_cards (workspace_id, mission_id, room_worker_id, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_chat_cards_message
    ON chat_cards (workspace_id, message_id);
