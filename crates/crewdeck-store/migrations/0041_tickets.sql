CREATE TABLE ticket_settings (
    project_id TEXT PRIMARY KEY NOT NULL REFERENCES projects (id),
    organization TEXT NOT NULL CHECK (organization <> ''),
    azure_project TEXT NOT NULL CHECK (azure_project <> ''),
    send_comments INTEGER NOT NULL DEFAULT 0 CHECK (send_comments IN (0, 1))
) STRICT;

CREATE TABLE task_tickets (
    task_id TEXT PRIMARY KEY NOT NULL REFERENCES tasks (id),
    organization TEXT NOT NULL CHECK (organization <> ''),
    azure_project TEXT NOT NULL CHECK (azure_project <> ''),
    ticket INTEGER NOT NULL CHECK (ticket > 0),
    source TEXT NOT NULL CHECK (source <> ''),
    created_at_ms INTEGER NOT NULL,
    UNIQUE (task_id, organization, azure_project, ticket)
) STRICT;

CREATE TABLE ticket_writes (
    id TEXT PRIMARY KEY NOT NULL,
    task_id TEXT NOT NULL REFERENCES tasks (id),
    organization TEXT NOT NULL CHECK (organization <> ''),
    azure_project TEXT NOT NULL CHECK (azure_project <> ''),
    kind TEXT NOT NULL CHECK (kind IN ('comment', 'state', 'create')),
    ticket INTEGER CHECK (ticket > 0),
    content TEXT NOT NULL CHECK (content <> ''),
    card_id TEXT REFERENCES cards (id),
    tried_at_ms INTEGER,
    result TEXT CHECK (result IN ('sent', 'refused', 'failed')),
    detail TEXT,
    created_at_ms INTEGER NOT NULL,
    ended_at_ms INTEGER,
    ticket_without_card INTEGER GENERATED ALWAYS AS (CASE WHEN card_id IS NULL THEN ticket END) STORED,
    FOREIGN KEY (task_id, organization, azure_project, ticket_without_card)
        REFERENCES task_tickets (task_id, organization, azure_project, ticket),
    CHECK (kind = 'comment' OR card_id IS NOT NULL),
    CHECK (ticket IS NOT NULL OR (kind = 'create' AND result IS NOT 'sent')),
    CHECK ((result IS NULL) = (ended_at_ms IS NULL)),
    CHECK (result IS NOT 'sent' OR tried_at_ms IS NOT NULL)
) STRICT;

CREATE INDEX ticket_writes_by_task ON ticket_writes (task_id, created_at_ms);
