ALTER TABLE projects ADD COLUMN claude_builder_model TEXT;
ALTER TABLE agent_sessions ADD COLUMN model_refused INTEGER NOT NULL DEFAULT 0 CHECK (model_refused IN (0, 1));
CREATE TABLE session_models (
    session_id TEXT NOT NULL REFERENCES agent_sessions (id),
    model TEXT NOT NULL,
    PRIMARY KEY (session_id, model)
) STRICT;

INSERT INTO session_models (session_id, model)
SELECT id, resolved_model
FROM agent_sessions
WHERE agent = 'claude'
  AND lower(trim(substr(resolved_model, 1, instr(resolved_model || '[', '[') - 1)))
      NOT IN ('', 'opus', 'sonnet', 'haiku', 'fable', 'default');
