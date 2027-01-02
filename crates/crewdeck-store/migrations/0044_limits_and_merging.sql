ALTER TABLE app_settings ADD COLUMN crewmate_limit INTEGER NOT NULL DEFAULT 4 CHECK (crewmate_limit > 0);

ALTER TABLE app_settings ADD COLUMN memory_floor_mb INTEGER NOT NULL DEFAULT 2048 CHECK (memory_floor_mb >= 0);

ALTER TABLE projects ADD COLUMN merge_by_itself INTEGER NOT NULL DEFAULT 0 CHECK (merge_by_itself IN (0, 1));
