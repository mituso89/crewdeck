ALTER TABLE agent_sessions ADD COLUMN worktree_path TEXT;

ALTER TABLE agent_sessions ADD COLUMN state TEXT NOT NULL DEFAULT 'active' CHECK (state IN ('active', 'dead', 'closed'));

CREATE INDEX agent_sessions_open ON agent_sessions (state, created_at_ms);
