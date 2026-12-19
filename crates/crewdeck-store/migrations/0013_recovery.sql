ALTER TABLE inbox_messages ADD COLUMN delivery_attempts INTEGER NOT NULL DEFAULT 0;

CREATE TABLE first_mate_session (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    agent TEXT NOT NULL,
    acp_session_id TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL
) STRICT;
