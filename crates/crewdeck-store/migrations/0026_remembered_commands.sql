CREATE TABLE remembered_commands (
    project_id TEXT NOT NULL REFERENCES projects (id),
    command TEXT NOT NULL CHECK (command <> ''),
    created_at_ms INTEGER NOT NULL,
    PRIMARY KEY (project_id, command)
) STRICT;

ALTER TABLE cards ADD COLUMN remember_command TEXT;
