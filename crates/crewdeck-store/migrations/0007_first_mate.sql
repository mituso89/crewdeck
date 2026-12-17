ALTER TABLE tasks ADD COLUMN origin_message_id TEXT REFERENCES inbox_messages (id);

CREATE UNIQUE INDEX tasks_by_origin ON tasks (origin_message_id, title) WHERE origin_message_id IS NOT NULL;
