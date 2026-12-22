ALTER TABLE projects ADD COLUMN worker_location TEXT NOT NULL DEFAULT 'local' CHECK (worker_location IN ('local', 'cloud'));

ALTER TABLE agent_sessions ADD COLUMN worker_location TEXT NOT NULL DEFAULT 'local' CHECK (worker_location IN ('local', 'cloud'));

ALTER TABLE cards ADD COLUMN cloud_reload_session_id TEXT;
