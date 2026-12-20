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
    confirmed INTEGER NOT NULL CHECK (confirmed IN (0, 1)),
    created_at_ms INTEGER NOT NULL,
    UNIQUE (message_id, task_id, action)
) STRICT;

CREATE INDEX first_mate_actions_by_message ON first_mate_actions (message_id, seq);

ALTER TABLE task_events RENAME TO task_events_scoped;

CREATE TABLE task_events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id TEXT REFERENCES tasks (id),
    at_ms INTEGER NOT NULL,
    body TEXT NOT NULL
) STRICT;

INSERT INTO task_events (seq, task_id, at_ms, body)
SELECT seq, task_id, at_ms, body FROM task_events_scoped;

DROP TABLE task_events_scoped;

CREATE INDEX task_events_by_task ON task_events (task_id, seq);

CREATE TRIGGER task_events_no_update BEFORE UPDATE ON task_events
BEGIN
    SELECT RAISE(ABORT, 'task_events is append-only');
END;

CREATE TRIGGER task_events_no_delete BEFORE DELETE ON task_events
BEGIN
    SELECT RAISE(ABORT, 'task_events is append-only');
END;
