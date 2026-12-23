
CREATE TABLE IF NOT EXISTS skills (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL,
    slug TEXT NOT NULL,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    default_global INTEGER NOT NULL DEFAULT 0,
    source_path TEXT NOT NULL DEFAULT '',
    file_count INTEGER NOT NULL DEFAULT 0,
    total_bytes INTEGER NOT NULL DEFAULT 0,
    created_by TEXT NOT NULL DEFAULT 'operator',
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    UNIQUE(workspace_id, slug)
);

CREATE INDEX IF NOT EXISTS idx_skills_workspace_slug
    ON skills (workspace_id, slug);

CREATE INDEX IF NOT EXISTS idx_skills_workspace_global
    ON skills (workspace_id, default_global);

CREATE TABLE IF NOT EXISTS skill_attachments (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL,
    skill_id TEXT NOT NULL,
    scope TEXT NOT NULL CHECK (scope IN ('global', 'project', 'mission', 'worker')),
    target_id TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL,
    FOREIGN KEY (skill_id) REFERENCES skills(id) ON DELETE CASCADE,
    UNIQUE(workspace_id, skill_id, scope, target_id)
);

CREATE INDEX IF NOT EXISTS idx_skill_attachments_lookup
    ON skill_attachments (workspace_id, scope, target_id);

CREATE INDEX IF NOT EXISTS idx_skill_attachments_skill
    ON skill_attachments (workspace_id, skill_id);
