CREATE TABLE key_hints_next (
    command TEXT PRIMARY KEY,
    learned_at_ms INTEGER,
    shown_at_ms INTEGER
) STRICT;

INSERT INTO key_hints_next (command, learned_at_ms, shown_at_ms)
SELECT command, learned_at_ms, NULL FROM key_hints;

DROP TABLE key_hints;

ALTER TABLE key_hints_next RENAME TO key_hints;
