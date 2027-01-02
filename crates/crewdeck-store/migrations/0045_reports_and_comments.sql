CREATE TABLE task_reports (
    task_id TEXT PRIMARY KEY NOT NULL REFERENCES tasks (id),
    body_html TEXT NOT NULL CHECK (body_html <> ''),
    created_at_ms INTEGER NOT NULL
) STRICT;

CREATE TABLE handed_over_comments (
    task_id TEXT NOT NULL REFERENCES tasks (id),
    pull_request_url TEXT NOT NULL CHECK (pull_request_url <> ''),
    comment_id TEXT NOT NULL CHECK (comment_id <> ''),
    handed_over_at_ms INTEGER NOT NULL,
    PRIMARY KEY (task_id, pull_request_url, comment_id)
) STRICT, WITHOUT ROWID;
