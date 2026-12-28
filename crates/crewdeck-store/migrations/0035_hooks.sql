CREATE TABLE hooks (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL CHECK (name <> ''),
    project_id TEXT REFERENCES projects (id),
    kind TEXT NOT NULL CHECK (kind IN ('webhook', 'slack', 'teams', 'script', 'beforeStart')),
    events TEXT NOT NULL DEFAULT '[]',
    command TEXT CHECK (command <> ''),
    key_service TEXT CHECK (key_service <> ''),
    key_name TEXT CHECK (key_name <> ''),
    enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    paused_reason TEXT CHECK (paused_reason <> ''),
    last_event_seq INTEGER NOT NULL,
    created_at_ms INTEGER NOT NULL,
    CHECK ((command IS NOT NULL) = (kind IN ('script', 'beforeStart'))),
    CHECK ((key_service IS NOT NULL) = (kind IN ('webhook', 'slack', 'teams'))),
    CHECK ((key_name IS NOT NULL) = (kind IN ('webhook', 'slack', 'teams'))),
    CHECK (paused_reason IS NULL OR enabled = 0)
) STRICT;

CREATE UNIQUE INDEX hooks_by_name ON hooks (ifnull(project_id, ''), name);

CREATE TABLE hook_runs (
    id TEXT PRIMARY KEY NOT NULL,
    hook_id TEXT NOT NULL REFERENCES hooks (id) ON DELETE CASCADE,
    task_id TEXT NOT NULL REFERENCES tasks (id),
    event TEXT NOT NULL CHECK (event <> ''),
    event_seq INTEGER REFERENCES task_events (seq),
    tries INTEGER NOT NULL DEFAULT 0 CHECK (tries >= 0),
    next_try_at_ms INTEGER,
    result TEXT CHECK (result IN ('succeeded', 'failed')),
    detail TEXT,
    created_at_ms INTEGER NOT NULL,
    ended_at_ms INTEGER,
    UNIQUE (hook_id, event, event_seq),
    CHECK ((result IS NULL) = (ended_at_ms IS NULL)),
    CHECK (result IS NULL OR next_try_at_ms IS NULL)
) STRICT;

CREATE INDEX hook_runs_by_hook ON hook_runs (hook_id, created_at_ms);
