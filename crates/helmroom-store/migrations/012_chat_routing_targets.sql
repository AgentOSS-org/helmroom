ALTER TABLE chat_messages ADD COLUMN to_worker_id TEXT;
ALTER TABLE chat_messages ADD COLUMN to_mission_id TEXT;
ALTER TABLE chat_messages ADD COLUMN recipient_name TEXT NOT NULL DEFAULT '';
