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
    created_at_ms INTEGER NOT NULL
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
    CHECK (kind = 'comment' OR card_id IS NOT NULL),
    CHECK (ticket IS NOT NULL OR (kind = 'create' AND result IS NOT 'sent')),
    CHECK ((result IS NULL) = (ended_at_ms IS NULL)),
    CHECK (result IS NOT 'sent' OR tried_at_ms IS NOT NULL)
) STRICT;

CREATE INDEX ticket_writes_by_task ON ticket_writes (task_id, created_at_ms);

CREATE TRIGGER ticket_writes_own_ticket_on_save BEFORE INSERT ON ticket_writes
WHEN NEW.card_id IS NULL AND NOT EXISTS (
    SELECT 1 FROM task_tickets
    WHERE task_id = NEW.task_id AND organization = NEW.organization
        AND azure_project = NEW.azure_project AND ticket = NEW.ticket
)
BEGIN
    SELECT RAISE(ABORT, 'a comment without a card goes only to the task''s own ticket');
END;

CREATE TRIGGER ticket_writes_own_ticket_on_change BEFORE UPDATE ON ticket_writes
WHEN NEW.card_id IS NULL
    AND (NEW.task_id, NEW.organization, NEW.azure_project, NEW.ticket, NEW.card_id)
        IS NOT (OLD.task_id, OLD.organization, OLD.azure_project, OLD.ticket, OLD.card_id)
    AND NOT EXISTS (
        SELECT 1 FROM task_tickets
        WHERE task_id = NEW.task_id AND organization = NEW.organization
            AND azure_project = NEW.azure_project AND ticket = NEW.ticket
    )
BEGIN
    SELECT RAISE(ABORT, 'a comment without a card goes only to the task''s own ticket');
END;
