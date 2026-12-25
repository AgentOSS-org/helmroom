-- Each repeated its table's primary key, so every shared file row was indexed twice for no query.
DROP INDEX IF EXISTS idx_shared_files_mission;
DROP INDEX IF EXISTS idx_shared_file_reads_mission;

-- The fleet map asks for the newest messages of the whole workspace on every poll.
CREATE INDEX IF NOT EXISTS idx_chat_workspace_recent ON chat_messages (workspace_id, created_at);
