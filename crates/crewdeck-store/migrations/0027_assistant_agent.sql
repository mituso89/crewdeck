ALTER TABLE app_settings ADD COLUMN assistant_agent TEXT CHECK (assistant_agent IN ('devin', 'claude'));

ALTER TABLE app_settings ADD COLUMN reviewer_agent TEXT CHECK (reviewer_agent IN ('devin', 'claude'));

UPDATE app_settings
SET assistant_agent = 'devin'
WHERE EXISTS (SELECT 1 FROM assistant_session)
    OR EXISTS (SELECT 1 FROM projects)
    OR EXISTS (SELECT 1 FROM inbox_messages);
