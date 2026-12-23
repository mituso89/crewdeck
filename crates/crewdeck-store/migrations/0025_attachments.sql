CREATE TABLE attachments (
    id TEXT NOT NULL UNIQUE,
    message_id TEXT NOT NULL REFERENCES inbox_messages (id),
    position INTEGER NOT NULL CHECK (position >= 0),
    name TEXT NOT NULL,
    media_type TEXT NOT NULL CHECK (media_type IN ('image/png', 'image/jpeg', 'image/gif', 'image/webp', 'text/plain')),
    size_bytes INTEGER NOT NULL CHECK (size_bytes > 0),
    created_at_ms INTEGER NOT NULL,
    content_removed_at_ms INTEGER,
    content BLOB,
    UNIQUE (message_id, position),
    CHECK ((content IS NULL) = (content_removed_at_ms IS NOT NULL)),
    CHECK (content IS NULL OR length(content) = size_bytes)
) STRICT;

CREATE INDEX attachments_with_content ON attachments (created_at_ms)
WHERE content_removed_at_ms IS NULL;

CREATE TABLE task_attachments (
    task_id TEXT NOT NULL REFERENCES tasks (id),
    attachment_id TEXT NOT NULL REFERENCES attachments (id),
    PRIMARY KEY (task_id, attachment_id)
) STRICT, WITHOUT ROWID;

CREATE INDEX task_attachments_by_attachment ON task_attachments (attachment_id);

CREATE TABLE agent_picture_support (
    agent TEXT PRIMARY KEY NOT NULL CHECK (agent IN ('devin', 'claude', 'codex')),
    accepts INTEGER NOT NULL CHECK (accepts IN (0, 1)),
    checked_at_ms INTEGER NOT NULL
) STRICT, WITHOUT ROWID;
