-- why: the status CHECK from 023 does not admit 'superseded', and SQLite cannot alter a CHECK in place, so the table is rebuilt with every row kept
DROP TABLE IF EXISTS skill_proposals_v30;

CREATE TABLE skill_proposals_v30 (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('create_skill', 'update_skill')),
    target_skill_id TEXT,
    slug TEXT NOT NULL,
    name TEXT NOT NULL DEFAULT '',
    description TEXT NOT NULL DEFAULT '',
    default_global INTEGER NOT NULL DEFAULT 0,
    files_json TEXT NOT NULL DEFAULT '[]',
    rationale TEXT NOT NULL DEFAULT '',
    proposed_by TEXT NOT NULL,
    mission_id TEXT,
    worker_id TEXT,
    status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'approved', 'rejected', 'superseded')),
    reviewed_by TEXT,
    review_note TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    base_fingerprint TEXT,
    base_updated_at INTEGER,
    superseded_by_proposal_id TEXT,
    outdated_by_proposal_id TEXT,
    FOREIGN KEY (target_skill_id) REFERENCES skills(id) ON DELETE SET NULL
);

INSERT INTO skill_proposals_v30 (
    id, workspace_id, kind, target_skill_id, slug, name, description, default_global,
    files_json, rationale, proposed_by, mission_id, worker_id, status, reviewed_by,
    review_note, created_at, updated_at
)
SELECT
    id, workspace_id, kind, target_skill_id, slug, name, description, default_global,
    files_json, rationale, proposed_by, mission_id, worker_id, status, reviewed_by,
    review_note, created_at, updated_at
FROM skill_proposals
ORDER BY rowid;

DROP TABLE skill_proposals;

ALTER TABLE skill_proposals_v30 RENAME TO skill_proposals;

CREATE INDEX IF NOT EXISTS idx_skill_proposals_workspace_status_created
    ON skill_proposals (workspace_id, status, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_skill_proposals_target_status
    ON skill_proposals (workspace_id, target_skill_id, status);
