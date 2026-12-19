ALTER TABLE cards ADD COLUMN purpose TEXT NOT NULL DEFAULT 'decision' CHECK (purpose IN ('decision', 'note', 'permission', 'pull_request_merge', 'local_merge'));

UPDATE cards SET purpose = 'note' WHERE kind = 'note';

UPDATE cards SET purpose = 'permission' WHERE posted_by = 'permission';

UPDATE cards
SET purpose = 'pull_request_merge'
WHERE EXISTS (
    SELECT 1 FROM task_events
    WHERE task_events.task_id = cards.task_id
      AND json_extract(task_events.body, '$.type') = 'pullRequestMergeCardPosted'
      AND json_extract(task_events.body, '$.cardId') = cards.id
);

UPDATE cards
SET purpose = 'local_merge'
WHERE EXISTS (
    SELECT 1 FROM task_events
    WHERE task_events.task_id = cards.task_id
      AND json_extract(task_events.body, '$.type') = 'localMergeCardPosted'
      AND json_extract(task_events.body, '$.cardId') = cards.id
);
