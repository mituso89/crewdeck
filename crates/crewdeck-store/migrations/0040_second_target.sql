CREATE TABLE second_targets (
    project_id TEXT PRIMARY KEY NOT NULL REFERENCES projects (id),
    branch TEXT NOT NULL CHECK (branch <> ''),
    first_draft INTEGER NOT NULL CHECK (first_draft IN (0, 1)),
    first_label TEXT CHECK (first_label <> ''),
    first_assignee TEXT CHECK (first_assignee <> '')
) STRICT;

CREATE TABLE task_pull_requests (
    id TEXT PRIMARY KEY NOT NULL,
    task_id TEXT NOT NULL REFERENCES tasks (id),
    target TEXT NOT NULL CHECK (target <> ''),
    branch TEXT NOT NULL CHECK (branch <> ''),
    head TEXT NOT NULL CHECK (head <> ''),
    task_head TEXT NOT NULL CHECK (task_head <> ''),
    draft INTEGER NOT NULL CHECK (draft IN (0, 1)),
    url TEXT CHECK (url <> ''),
    state TEXT NOT NULL DEFAULT 'open' CHECK (state IN ('open', 'merged', 'closed')),
    tester_card_id TEXT UNIQUE REFERENCES cards (id),
    created_at_ms INTEGER NOT NULL,
    ended_at_ms INTEGER,
    UNIQUE (task_id, url),
    CHECK ((state = 'open') = (ended_at_ms IS NULL)),
    CHECK (state <> 'merged' OR url IS NOT NULL)
) STRICT;

CREATE UNIQUE INDEX one_open_pull_request_for_each_target ON task_pull_requests (task_id, target)
WHERE state = 'open';
