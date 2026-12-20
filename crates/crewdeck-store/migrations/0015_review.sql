ALTER TABLE projects ADD COLUMN care TEXT NOT NULL DEFAULT 'default' CHECK (care IN ('quick', 'default'));

ALTER TABLE projects ADD COLUMN reviewer_model TEXT;

ALTER TABLE agent_sessions ADD COLUMN role TEXT NOT NULL DEFAULT 'builder' CHECK (role IN ('builder', 'reviewer'));
