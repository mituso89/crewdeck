ALTER TABLE app_settings ADD COLUMN notify_cards INTEGER NOT NULL DEFAULT 1 CHECK (notify_cards IN (0, 1));

ALTER TABLE app_settings ADD COLUMN stay_awake INTEGER NOT NULL DEFAULT 1 CHECK (stay_awake IN (0, 1));

ALTER TABLE cards ADD COLUMN noticed_at_ms INTEGER;

ALTER TABLE inbox_messages ADD COLUMN delivery_started_at_ms INTEGER;
