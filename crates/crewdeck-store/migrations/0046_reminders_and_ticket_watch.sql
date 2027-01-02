CREATE TABLE reminders (
    id TEXT PRIMARY KEY NOT NULL,
    project_id TEXT NOT NULL REFERENCES projects (id),
    text TEXT NOT NULL CHECK (text <> ''),
    created_at_ms INTEGER NOT NULL
) STRICT;

ALTER TABLE timers ADD COLUMN reminder_id TEXT REFERENCES reminders (id) ON DELETE CASCADE
    CHECK (reminder_id IS NULL OR schedule_id IS NULL);

CREATE UNIQUE INDEX one_timer_for_each_reminder ON timers (reminder_id)
WHERE reminder_id IS NOT NULL;

ALTER TABLE ticket_settings ADD COLUMN show_new_tickets INTEGER NOT NULL DEFAULT 0 CHECK (show_new_tickets IN (0, 1));

CREATE TABLE shown_tickets (
    project_id TEXT NOT NULL REFERENCES projects (id),
    organization TEXT NOT NULL CHECK (organization <> ''),
    azure_project TEXT NOT NULL CHECK (azure_project <> ''),
    ticket INTEGER NOT NULL CHECK (ticket > 0),
    card_id TEXT UNIQUE REFERENCES cards (id),
    shown_at_ms INTEGER NOT NULL,
    PRIMARY KEY (project_id, organization, azure_project, ticket)
) STRICT, WITHOUT ROWID;
