ALTER TABLE missions ADD COLUMN sort_order INTEGER NOT NULL DEFAULT 0;

UPDATE missions
SET sort_order = (
    SELECT COUNT(*)
    FROM missions AS m2
    WHERE m2.workspace_id = missions.workspace_id
      AND (
          m2.created_at < missions.created_at
          OR (m2.created_at = missions.created_at AND m2.rowid < missions.rowid)
      )
);

CREATE INDEX IF NOT EXISTS idx_missions_workspace_sort
    ON missions (workspace_id, sort_order ASC, created_at ASC);

ALTER TABLE projects ADD COLUMN sort_order INTEGER NOT NULL DEFAULT 0;
ALTER TABLE projects ADD COLUMN parent_project_id TEXT REFERENCES projects(id) ON DELETE SET NULL;

UPDATE projects
SET sort_order = (
    SELECT COUNT(*)
    FROM projects AS p2
    WHERE p2.workspace_id = projects.workspace_id
      AND (
          p2.created_at < projects.created_at
          OR (p2.created_at = projects.created_at AND p2.rowid < projects.rowid)
      )
);

CREATE INDEX IF NOT EXISTS idx_projects_workspace_parent_sort
    ON projects (workspace_id, parent_project_id, sort_order ASC, created_at ASC);
