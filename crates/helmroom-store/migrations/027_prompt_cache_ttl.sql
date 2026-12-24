ALTER TABLE missions ADD COLUMN cache_ttl_secs INTEGER;
ALTER TABLE missions ADD COLUMN cache_touched_at INTEGER;
ALTER TABLE missions ADD COLUMN last_turn_cache_read_tokens INTEGER NOT NULL DEFAULT 0;
ALTER TABLE missions ADD COLUMN last_turn_cache_write_tokens INTEGER NOT NULL DEFAULT 0;
ALTER TABLE missions ADD COLUMN last_turn_input_tokens INTEGER NOT NULL DEFAULT 0;

ALTER TABLE workers ADD COLUMN cache_ttl_secs INTEGER;
ALTER TABLE workers ADD COLUMN cache_touched_at INTEGER;
ALTER TABLE workers ADD COLUMN last_turn_cache_read_tokens INTEGER NOT NULL DEFAULT 0;
ALTER TABLE workers ADD COLUMN last_turn_cache_write_tokens INTEGER NOT NULL DEFAULT 0;
ALTER TABLE workers ADD COLUMN last_turn_input_tokens INTEGER NOT NULL DEFAULT 0;
