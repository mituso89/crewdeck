ALTER TABLE first_mate_session ADD COLUMN first_prompt_done INTEGER NOT NULL DEFAULT 0 CHECK (first_prompt_done IN (0, 1));
