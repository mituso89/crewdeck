CREATE TABLE code_hosts (
    id TEXT PRIMARY KEY NOT NULL,
    address TEXT NOT NULL UNIQUE CHECK (address <> ''),
    kind TEXT NOT NULL CHECK (kind IN ('gitLab', 'azureDevOps')),
    key_service TEXT NOT NULL CHECK (key_service <> ''),
    key_name TEXT NOT NULL CHECK (key_name <> ''),
    created_at_ms INTEGER NOT NULL
) STRICT;
