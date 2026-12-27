CREATE TABLE merge_batches (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES projects (id),
    base TEXT NOT NULL,
    base_head TEXT NOT NULL,
    head TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('open', 'landed', 'refused', 'replaced')),
    card_id TEXT UNIQUE REFERENCES cards (id),
    created_at_ms INTEGER NOT NULL
) STRICT;

CREATE UNIQUE INDEX one_open_merge_batch ON merge_batches (project_id, base) WHERE state = 'open';

CREATE TABLE merge_batch_tasks (
    batch_id TEXT NOT NULL REFERENCES merge_batches (id),
    position INTEGER NOT NULL,
    task_id TEXT NOT NULL REFERENCES tasks (id),
    branch TEXT NOT NULL,
    head TEXT NOT NULL,
    left_out TEXT,
    PRIMARY KEY (batch_id, position),
    UNIQUE (batch_id, task_id)
) STRICT;

CREATE INDEX merge_batch_tasks_by_task ON merge_batch_tasks (task_id);
