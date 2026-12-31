-- Operator-owned per-mission specialist role routing (multi-model pools, councils, wildcards).
-- Stored in its own table so Captain progress updates can never overwrite operator routing.
CREATE TABLE IF NOT EXISTS mission_role_routing (
    mission_id TEXT PRIMARY KEY REFERENCES missions(id) ON DELETE CASCADE,
    workspace_id TEXT NOT NULL,
    config_json TEXT NOT NULL,
    updated_by TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_mission_role_routing_ws
    ON mission_role_routing (workspace_id);
