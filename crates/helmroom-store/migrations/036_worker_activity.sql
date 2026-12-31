-- Keep wake decisions and orphan checks on small indexes, even for long prompts.
CREATE INDEX IF NOT EXISTS idx_worker_activity
    ON workers(workspace_id, mission_id, parent_worker_id, state, id);
CREATE INDEX IF NOT EXISTS idx_worker_watchdog
    ON workers(updated_at, workspace_id, id) WHERE state IN ('queued', 'running');
