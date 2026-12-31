CREATE TABLE computers (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL UNIQUE CHECK (name <> ''),
    address TEXT NOT NULL UNIQUE CHECK (address <> ''),
    last_view TEXT,
    last_view_at_ms INTEGER,
    created_at_ms INTEGER NOT NULL,
    CHECK ((last_view IS NULL) = (last_view_at_ms IS NULL))
) STRICT;

CREATE TABLE handled_requests (
    device_id TEXT NOT NULL,
    request_id TEXT NOT NULL,
    started_at_ms INTEGER NOT NULL,
    done_at_ms INTEGER,
    answer TEXT,
    PRIMARY KEY (device_id, request_id),
    CHECK (answer IS NULL OR done_at_ms IS NOT NULL)
) STRICT;

ALTER TABLE app_settings ADD COLUMN let_computers_in INTEGER NOT NULL DEFAULT 0 CHECK (let_computers_in IN (0, 1));
