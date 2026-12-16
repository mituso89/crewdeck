ALTER TABLE cards ADD COLUMN expired_at_ms INTEGER CHECK (
    (kind = 'note' AND expired_at_ms IS NULL)
    OR (kind = 'decision' AND (expired_at_ms IS NULL OR answer IS NULL))
);
