CREATE TABLE key_bindings (
    command TEXT PRIMARY KEY,
    keys TEXT
) STRICT;

CREATE TABLE key_hints (
    command TEXT PRIMARY KEY,
    learned_at_ms INTEGER NOT NULL
) STRICT;

CREATE UNIQUE INDEX key_bindings_by_keys ON key_bindings (keys) WHERE keys IS NOT NULL;
