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

INSERT INTO task_events (task_id, at_ms, body)
SELECT tasks.id,
    CAST(strftime('%s', 'now') AS INTEGER) * 1000,
    json_object(
        'type', 'stateChanged',
        'from', 'waiting',
        'to', COALESCE((
            SELECT json_extract(task_events.body, '$.from')
            FROM task_events
            WHERE task_events.task_id = tasks.id
                AND json_extract(task_events.body, '$.type') = 'stateChanged'
                AND json_extract(task_events.body, '$.to') = 'waiting'
            ORDER BY task_events.seq DESC LIMIT 1
        ), 'running'),
        'reason', NULL
    )
FROM tasks
WHERE tasks.state = 'waiting'
    AND NOT EXISTS (
        SELECT 1 FROM cards
        WHERE cards.task_id = tasks.id
            AND cards.kind = 'decision'
            AND cards.answer IS NULL
            AND cards.expired_at_ms IS NULL
    );

UPDATE tasks SET
    state = COALESCE((
        SELECT json_extract(task_events.body, '$.from')
        FROM task_events
        WHERE task_events.task_id = tasks.id
            AND json_extract(task_events.body, '$.type') = 'stateChanged'
            AND json_extract(task_events.body, '$.to') = 'waiting'
        ORDER BY task_events.seq DESC LIMIT 1
    ), 'running'),
    updated_at_ms = CAST(strftime('%s', 'now') AS INTEGER) * 1000
WHERE state = 'waiting'
    AND NOT EXISTS (
        SELECT 1 FROM cards
        WHERE cards.task_id = tasks.id
            AND cards.kind = 'decision'
            AND cards.answer IS NULL
            AND cards.expired_at_ms IS NULL
    );
