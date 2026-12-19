ALTER TABLE inbox_messages ADD COLUMN delivery_attempts INTEGER NOT NULL DEFAULT 0;

CREATE TABLE first_mate_session (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    agent TEXT NOT NULL,
    acp_session_id TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL
) STRICT;

CREATE TABLE first_mate_actions (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    message_id TEXT NOT NULL REFERENCES inbox_messages (id),
    task_id TEXT NOT NULL REFERENCES tasks (id),
    action TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    UNIQUE (message_id, task_id, action)
) STRICT;

CREATE INDEX first_mate_actions_by_message ON first_mate_actions (message_id, seq);
