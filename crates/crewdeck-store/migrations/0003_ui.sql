ALTER TABLE tasks ADD COLUMN number INTEGER NOT NULL DEFAULT 0;

WITH numbered AS (
    SELECT id, ROW_NUMBER() OVER (PARTITION BY project_id ORDER BY created_at_ms, id) AS rn
    FROM tasks
)
UPDATE tasks SET number = (SELECT rn FROM numbered WHERE numbered.id = tasks.id);

CREATE UNIQUE INDEX tasks_number_per_project ON tasks (project_id, number);

ALTER TABLE cards ADD COLUMN resolved_at_ms INTEGER;

UPDATE cards SET resolved_at_ms = COALESCE(
    (
        SELECT MAX(e.at_ms)
        FROM task_events e
        WHERE e.task_id = cards.task_id
            AND json_extract(e.body, '$.type') = 'decisionAnswered'
            AND json_extract(e.body, '$.cardId') = cards.id
    ),
    cards.created_at_ms
)
WHERE cards.answer IS NOT NULL;
