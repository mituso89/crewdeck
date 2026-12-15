CREATE TABLE projects (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    repo_path TEXT NOT NULL UNIQUE,
    created_at_ms INTEGER NOT NULL
) STRICT;

CREATE TABLE tasks (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES projects (id),
    title TEXT NOT NULL,
    brief TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('queued', 'running', 'waiting', 'done', 'failed', 'cancelled')),
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
) STRICT;

CREATE INDEX tasks_by_project ON tasks (project_id, created_at_ms);

CREATE TABLE task_events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id TEXT NOT NULL REFERENCES tasks (id),
    at_ms INTEGER NOT NULL,
    body TEXT NOT NULL
) STRICT;

CREATE INDEX task_events_by_task ON task_events (task_id, seq);

CREATE TRIGGER task_events_no_update BEFORE UPDATE ON task_events
BEGIN
    SELECT RAISE(ABORT, 'task_events is append-only');
END;

CREATE TRIGGER task_events_no_delete BEFORE DELETE ON task_events
BEGIN
    SELECT RAISE(ABORT, 'task_events is append-only');
END;

CREATE TABLE cards (
    id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL REFERENCES tasks (id),
    title TEXT NOT NULL,
    body_html TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('decision', 'note')),
    options TEXT,
    answer TEXT,
    created_at_ms INTEGER NOT NULL,
    CHECK (
        (kind = 'note' AND options IS NULL AND answer IS NULL)
        OR (kind = 'decision' AND options IS NOT NULL)
    )
) STRICT;

CREATE INDEX cards_by_task ON cards (task_id, created_at_ms);

CREATE TABLE agent_sessions (
    id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL REFERENCES tasks (id),
    agent TEXT NOT NULL CHECK (agent IN ('devin', 'claude', 'codex')),
    model TEXT NOT NULL,
    mode TEXT,
    acp_session_id TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    UNIQUE (agent, acp_session_id)
) STRICT;

CREATE INDEX agent_sessions_by_task ON agent_sessions (task_id, created_at_ms);
