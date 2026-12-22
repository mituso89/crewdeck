ALTER TABLE projects ADD COLUMN crew_agent TEXT NOT NULL DEFAULT 'devin' CHECK (crew_agent IN ('devin', 'claude', 'codex'));
