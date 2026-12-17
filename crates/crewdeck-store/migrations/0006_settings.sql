ALTER TABLE projects ADD COLUMN removed_at_ms INTEGER;

CREATE TABLE app_settings (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    claude_sign_in TEXT NOT NULL DEFAULT 'subscription' CHECK (claude_sign_in IN ('subscription', 'api_key'))
) STRICT;

INSERT INTO app_settings (id) VALUES (1);

CREATE TABLE agent_settings (
    agent TEXT PRIMARY KEY CHECK (agent IN ('devin', 'claude', 'codex')),
    model TEXT
) STRICT;
