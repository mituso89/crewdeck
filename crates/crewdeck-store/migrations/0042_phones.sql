CREATE TABLE phones (
    device_id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL CHECK (name <> ''),
    device_key TEXT NOT NULL UNIQUE CHECK (device_key <> ''),
    approval_key TEXT UNIQUE CHECK (approval_key <> ''),
    rights TEXT NOT NULL CHECK (rights IN ('look', 'act')),
    joined_at_ms INTEGER NOT NULL,
    last_seen_at_ms INTEGER NOT NULL,
    CHECK (approval_key <> device_key)
) STRICT;

CREATE TABLE removed_phones (
    device_id TEXT PRIMARY KEY NOT NULL,
    removed_at_ms INTEGER NOT NULL
) STRICT;
