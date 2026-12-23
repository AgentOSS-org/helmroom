-- why: adds optional per-project crewmate defaults that override workspace global defaults when set
ALTER TABLE projects ADD COLUMN default_provider TEXT;
ALTER TABLE projects ADD COLUMN default_model TEXT;
ALTER TABLE projects ADD COLUMN default_reasoning TEXT;
ALTER TABLE projects ADD COLUMN allow_agent_override INTEGER;
ALTER TABLE projects ADD COLUMN max_concurrent_workers INTEGER;
