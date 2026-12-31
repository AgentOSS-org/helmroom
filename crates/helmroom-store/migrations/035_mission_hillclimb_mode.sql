ALTER TABLE missions ADD COLUMN hillclimb_enabled INTEGER NOT NULL DEFAULT 0;

UPDATE missions
SET hillclimb_enabled = 1
WHERE id IN (SELECT mission_id FROM mission_progress)
   OR id IN (SELECT mission_id FROM mission_role_routing);
