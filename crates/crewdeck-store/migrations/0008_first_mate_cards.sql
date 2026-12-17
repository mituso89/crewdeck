ALTER TABLE cards ADD COLUMN posted_by TEXT NOT NULL DEFAULT 'app' CHECK (posted_by IN ('app', 'first_mate', 'crewmate', 'permission'));

UPDATE cards SET posted_by = 'crewmate'
WHERE id IN (
    SELECT json_extract(body, '$.cardId') FROM inbox_messages
    WHERE recipient_kind = 'first_mate' AND json_extract(body, '$.type') = 'cardPosted'
);

UPDATE cards SET posted_by = 'permission'
WHERE id IN (
    SELECT json_extract(body, '$.cardId') FROM inbox_messages
    WHERE recipient_kind = 'first_mate' AND json_extract(body, '$.type') = 'permissionRequested'
);
