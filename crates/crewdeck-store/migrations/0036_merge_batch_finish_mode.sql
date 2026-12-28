ALTER TABLE merge_batches ADD COLUMN finish_mode TEXT NOT NULL DEFAULT 'land' CHECK (finish_mode IN ('land', 'pullRequest'));
