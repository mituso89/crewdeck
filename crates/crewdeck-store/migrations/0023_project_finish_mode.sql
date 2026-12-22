ALTER TABLE projects ADD COLUMN finish_mode TEXT NOT NULL DEFAULT 'land' CHECK (finish_mode IN ('land', 'pullRequest'));
