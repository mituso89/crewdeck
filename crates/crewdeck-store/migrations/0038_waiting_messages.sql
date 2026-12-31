CREATE TABLE waiting_messages (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    request_id TEXT NOT NULL UNIQUE,
    computer_id TEXT NOT NULL REFERENCES computers (id) ON DELETE CASCADE,
    project_id TEXT NOT NULL CHECK (project_id <> ''),
    text TEXT NOT NULL,
    problem TEXT CHECK (problem <> ''),
    created_at_ms INTEGER NOT NULL
) STRICT;

CREATE INDEX waiting_messages_by_computer ON waiting_messages (computer_id, seq);

CREATE TABLE waiting_message_files (
    request_id TEXT NOT NULL REFERENCES waiting_messages (request_id) ON DELETE CASCADE,
    position INTEGER NOT NULL CHECK (position >= 0),
    name TEXT NOT NULL CHECK (name <> ''),
    content BLOB NOT NULL CHECK (length(content) > 0),
    PRIMARY KEY (request_id, position)
) STRICT;
