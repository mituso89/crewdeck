CREATE TABLE schedules (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    project_id TEXT NOT NULL REFERENCES projects (id),
    name TEXT NOT NULL,
    text TEXT NOT NULL,
    rule TEXT NOT NULL,
    paused_at_ms INTEGER,
    created_at_ms INTEGER NOT NULL,
    last_run_at_ms INTEGER
) STRICT;

ALTER TABLE timers ADD COLUMN schedule_id TEXT REFERENCES schedules (id);

CREATE INDEX timers_by_schedule ON timers (schedule_id)
WHERE schedule_id IS NOT NULL AND fired_at_ms IS NULL;
