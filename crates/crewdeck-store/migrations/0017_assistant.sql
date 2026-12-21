CREATE TABLE inbox_messages_assistant (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    recipient_kind TEXT NOT NULL CHECK (recipient_kind IN ('assistant', 'crew_session')),
    recipient_session_id TEXT REFERENCES agent_sessions (id),
    body TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    acknowledged_at_ms INTEGER,
    reply TEXT,
    delivery_attempts INTEGER NOT NULL DEFAULT 0,
    CHECK (
        (recipient_kind = 'assistant' AND recipient_session_id IS NULL)
        OR (recipient_kind = 'crew_session' AND recipient_session_id IS NOT NULL)
    )
) STRICT;

INSERT INTO inbox_messages_assistant (
    seq,
    id,
    recipient_kind,
    recipient_session_id,
    body,
    created_at_ms,
    acknowledged_at_ms,
    reply,
    delivery_attempts
)
SELECT seq,
    id,
    CASE recipient_kind WHEN 'first_mate' THEN 'assistant' ELSE recipient_kind END,
    recipient_session_id,
    body,
    created_at_ms,
    acknowledged_at_ms,
    reply,
    delivery_attempts
FROM inbox_messages;

DROP TABLE inbox_messages;

ALTER TABLE inbox_messages_assistant RENAME TO inbox_messages;

CREATE INDEX inbox_messages_by_recipient ON inbox_messages (recipient_kind, recipient_session_id, seq)
WHERE acknowledged_at_ms IS NULL;

CREATE TABLE timers_assistant (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    recipient_kind TEXT NOT NULL CHECK (recipient_kind IN ('assistant', 'crew_session')),
    recipient_session_id TEXT REFERENCES agent_sessions (id),
    wake_at_ms INTEGER NOT NULL,
    payload TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    fired_at_ms INTEGER,
    CHECK (
        (recipient_kind = 'assistant' AND recipient_session_id IS NULL)
        OR (recipient_kind = 'crew_session' AND recipient_session_id IS NOT NULL)
    )
) STRICT;

INSERT INTO timers_assistant (
    seq,
    id,
    recipient_kind,
    recipient_session_id,
    wake_at_ms,
    payload,
    created_at_ms,
    fired_at_ms
)
SELECT seq,
    id,
    CASE recipient_kind WHEN 'first_mate' THEN 'assistant' ELSE recipient_kind END,
    recipient_session_id,
    wake_at_ms,
    payload,
    created_at_ms,
    fired_at_ms
FROM timers;

DROP TABLE timers;

ALTER TABLE timers_assistant RENAME TO timers;

CREATE INDEX timers_due ON timers (wake_at_ms, seq)
WHERE fired_at_ms IS NULL;

CREATE TABLE cards_assistant (
    id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL REFERENCES tasks (id),
    title TEXT NOT NULL,
    body_html TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('decision', 'note')),
    options TEXT,
    answer TEXT,
    created_at_ms INTEGER NOT NULL,
    resolved_at_ms INTEGER,
    expired_at_ms INTEGER CHECK (
        (kind = 'note' AND expired_at_ms IS NULL)
        OR (kind = 'decision' AND (expired_at_ms IS NULL OR answer IS NULL))
    ),
    posted_by TEXT NOT NULL DEFAULT 'app' CHECK (posted_by IN ('app', 'assistant', 'crewmate', 'permission')),
    resume_on_resolve INTEGER NOT NULL DEFAULT 1 CHECK (resume_on_resolve IN (0, 1)),
    purpose TEXT NOT NULL DEFAULT 'decision' CHECK (purpose IN ('decision', 'note', 'permission', 'merge')),
    CHECK (
        (kind = 'note' AND options IS NULL AND answer IS NULL)
        OR (kind = 'decision' AND options IS NOT NULL)
    )
) STRICT;

INSERT INTO cards_assistant (
    id,
    task_id,
    title,
    body_html,
    kind,
    options,
    answer,
    created_at_ms,
    resolved_at_ms,
    expired_at_ms,
    posted_by,
    resume_on_resolve,
    purpose
)
SELECT id,
    task_id,
    title,
    body_html,
    kind,
    options,
    answer,
    created_at_ms,
    resolved_at_ms,
    expired_at_ms,
    CASE posted_by WHEN 'first_mate' THEN 'assistant' ELSE posted_by END,
    resume_on_resolve,
    purpose
FROM cards;

DROP TABLE cards;

ALTER TABLE cards_assistant RENAME TO cards;

CREATE INDEX cards_by_task ON cards (task_id, created_at_ms);

ALTER TABLE first_mate_session RENAME TO assistant_session;

UPDATE assistant_session SET first_prompt_done = 0;

ALTER TABLE first_mate_actions RENAME TO assistant_actions;

DROP INDEX first_mate_actions_by_message;

CREATE INDEX assistant_actions_by_message ON assistant_actions (message_id, seq);

DROP TRIGGER task_events_no_update;

DROP TRIGGER task_events_no_delete;

UPDATE task_events
SET body = json_replace(body, '$.type', 'assistantSessionStartedFresh')
WHERE json_extract(body, '$.type') = 'firstMateSessionStartedFresh';

CREATE TRIGGER task_events_no_update BEFORE UPDATE ON task_events
BEGIN
    SELECT RAISE(ABORT, 'task_events is append-only');
END;

CREATE TRIGGER task_events_no_delete BEFORE DELETE ON task_events
BEGIN
    SELECT RAISE(ABORT, 'task_events is append-only');
END;
