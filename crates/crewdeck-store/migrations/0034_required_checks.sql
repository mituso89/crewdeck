CREATE TABLE project_checks (
    id TEXT PRIMARY KEY NOT NULL,
    project_id TEXT NOT NULL REFERENCES projects (id),
    position INTEGER NOT NULL CHECK (position BETWEEN 0 AND 4),
    command TEXT NOT NULL CHECK (command <> ''),
    time_limit_ms INTEGER NOT NULL DEFAULT 1800000 CHECK (time_limit_ms > 0),
    UNIQUE (project_id, position)
) STRICT;

CREATE TABLE check_runs (
    id TEXT PRIMARY KEY NOT NULL,
    project_id TEXT NOT NULL REFERENCES projects (id),
    base TEXT NOT NULL,
    base_head TEXT NOT NULL,
    head TEXT NOT NULL,
    command TEXT NOT NULL CHECK (command <> ''),
    result TEXT CHECK (result IN ('passed', 'failed', 'timedOut', 'notStarted')),
    last_output TEXT NOT NULL DEFAULT '',
    started_at_ms INTEGER NOT NULL,
    ended_at_ms INTEGER,
    CHECK ((result IS NULL) = (ended_at_ms IS NULL))
) STRICT;

CREATE INDEX check_runs_by_commit ON check_runs (project_id, head, base_head);
