CREATE TABLE inbox_messages (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    recipient_kind TEXT NOT NULL CHECK (recipient_kind IN ('first_mate', 'crew_session')),
    recipient_session_id TEXT REFERENCES agent_sessions (id),
    body TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    acknowledged_at_ms INTEGER,
    CHECK (
        (recipient_kind = 'first_mate' AND recipient_session_id IS NULL)
        OR (recipient_kind = 'crew_session' AND recipient_session_id IS NOT NULL)
    )
) STRICT;

CREATE INDEX inbox_messages_by_recipient ON inbox_messages (recipient_kind, recipient_session_id, seq)
WHERE acknowledged_at_ms IS NULL;

CREATE TABLE timers (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    recipient_kind TEXT NOT NULL CHECK (recipient_kind IN ('first_mate', 'crew_session')),
    recipient_session_id TEXT REFERENCES agent_sessions (id),
    wake_at_ms INTEGER NOT NULL,
    payload TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    fired_at_ms INTEGER,
    CHECK (
        (recipient_kind = 'first_mate' AND recipient_session_id IS NULL)
        OR (recipient_kind = 'crew_session' AND recipient_session_id IS NOT NULL)
    )
) STRICT;

CREATE INDEX timers_due ON timers (wake_at_ms, seq)
WHERE fired_at_ms IS NULL;
