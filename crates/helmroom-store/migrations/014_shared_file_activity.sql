CREATE TABLE IF NOT EXISTS shared_file_reads (
    workspace_id TEXT NOT NULL,
    mission_id TEXT NOT NULL,
    path TEXT NOT NULL,
    reader_name TEXT NOT NULL,
    read_at INTEGER NOT NULL,
    PRIMARY KEY (workspace_id, mission_id, path, reader_name)
);

CREATE INDEX IF NOT EXISTS idx_shared_file_reads_mission
    ON shared_file_reads(workspace_id, mission_id, path);
