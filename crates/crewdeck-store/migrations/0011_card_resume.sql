ALTER TABLE cards ADD COLUMN resume_on_resolve INTEGER NOT NULL DEFAULT 1 CHECK (resume_on_resolve IN (0, 1));
