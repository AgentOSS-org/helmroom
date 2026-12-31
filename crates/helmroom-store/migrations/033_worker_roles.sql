-- First-class specialist crewmate roles (general, scout, researcher, implementer, reviewer, evaluator).
ALTER TABLE workers ADD COLUMN role TEXT NOT NULL DEFAULT 'general';
