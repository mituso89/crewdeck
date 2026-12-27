ALTER TABLE projects ADD COLUMN share_cards INTEGER NOT NULL DEFAULT 0 CHECK (share_cards IN (0, 1));
CREATE TABLE card_shares (
    card_id TEXT PRIMARY KEY NOT NULL REFERENCES cards (id),
    account TEXT NOT NULL CHECK (account <> ''),
    remote_id TEXT CHECK (remote_id <> ''),
    url TEXT CHECK (url <> ''),
    created_at_ms INTEGER NOT NULL,
    CHECK ((remote_id IS NULL) = (url IS NULL))
) STRICT, WITHOUT ROWID;
