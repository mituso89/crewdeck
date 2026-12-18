INSERT INTO task_events (task_id, at_ms, body)
SELECT tasks.id,
    CAST(strftime('%s', 'now') AS INTEGER) * 1000,
    json_object(
        'type', 'stateChanged',
        'from', tasks.state,
        'to', 'waiting',
        'reason', 'a decision card is open'
    )
FROM tasks
WHERE tasks.state IN ('queued', 'running')
    AND EXISTS (
        SELECT 1 FROM cards
        WHERE cards.task_id = tasks.id
            AND cards.kind = 'decision'
            AND cards.answer IS NULL
            AND cards.expired_at_ms IS NULL
    );

UPDATE tasks SET
    state = 'waiting',
    updated_at_ms = CAST(strftime('%s', 'now') AS INTEGER) * 1000
WHERE state IN ('queued', 'running')
    AND EXISTS (
        SELECT 1 FROM cards
        WHERE cards.task_id = tasks.id
            AND cards.kind = 'decision'
            AND cards.answer IS NULL
            AND cards.expired_at_ms IS NULL
    );
