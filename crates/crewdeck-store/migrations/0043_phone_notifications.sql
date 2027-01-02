CREATE TABLE push_keys (
    push_service TEXT PRIMARY KEY NOT NULL CHECK (push_service IN ('apple', 'google')),
    account TEXT NOT NULL CHECK (account <> ''),
    apple_key_id TEXT CHECK (apple_key_id <> ''),
    key_service TEXT NOT NULL CHECK (key_service <> ''),
    key_name TEXT NOT NULL CHECK (key_name <> ''),
    created_at_ms INTEGER NOT NULL,
    CHECK ((push_service = 'apple') = (apple_key_id IS NOT NULL))
) STRICT;

CREATE TABLE phone_push_targets (
    device_id TEXT PRIMARY KEY NOT NULL REFERENCES phones (device_id) ON DELETE CASCADE,
    push_service TEXT NOT NULL CHECK (push_service IN ('apple', 'google')),
    token TEXT NOT NULL UNIQUE CHECK (token <> ''),
    apple_sandbox INTEGER NOT NULL DEFAULT 0 CHECK (apple_sandbox IN (0, 1)),
    encryption_key TEXT CHECK (encryption_key <> ''),
    updated_at_ms INTEGER NOT NULL,
    last_shown_at_ms INTEGER,
    CHECK (push_service = 'apple' OR apple_sandbox = 0)
) STRICT;

CREATE TABLE phone_notifications (
    device_id TEXT NOT NULL REFERENCES phones (device_id) ON DELETE CASCADE,
    card_id TEXT REFERENCES cards (id),
    task_id TEXT REFERENCES tasks (id),
    sent_at_ms INTEGER NOT NULL,
    UNIQUE (device_id, card_id),
    UNIQUE (device_id, task_id),
    CHECK ((card_id IS NULL) <> (task_id IS NULL))
) STRICT;

ALTER TABLE app_settings ADD COLUMN hide_titles_on_phones INTEGER NOT NULL DEFAULT 0 CHECK (hide_titles_on_phones IN (0, 1));
