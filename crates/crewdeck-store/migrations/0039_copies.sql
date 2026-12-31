CREATE TABLE copy_holders (
    device_id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL CHECK (name <> ''),
    copied_at_ms INTEGER,
    take_over_number INTEGER NOT NULL DEFAULT 0 CHECK (take_over_number >= 0),
    created_at_ms INTEGER NOT NULL
) STRICT;

CREATE TABLE kept_copies (
    computer_id TEXT PRIMARY KEY NOT NULL REFERENCES computers (id) ON DELETE CASCADE,
    copied_at_ms INTEGER,
    take_over_number INTEGER NOT NULL DEFAULT 0 CHECK (take_over_number >= 0),
    created_at_ms INTEGER NOT NULL
) STRICT;

ALTER TABLE app_settings ADD COLUMN take_over_number INTEGER NOT NULL DEFAULT 0 CHECK (take_over_number >= 0);
