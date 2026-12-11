-- Commands run at a prompt, for the terminal's completion menu. Local only.
-- Commands that look like they carry secrets are never written (checked
-- before insert by `terminus_suggest::should_record`).
CREATE TABLE command_history (
    host_id      TEXT NOT NULL REFERENCES hosts (id) ON DELETE CASCADE,
    command      TEXT NOT NULL CHECK (length(command) BETWEEN 1 AND 1024),
    uses         INTEGER NOT NULL DEFAULT 1 CHECK (uses >= 1),
    last_used_at TEXT NOT NULL,
    PRIMARY KEY (host_id, command)
) STRICT;
CREATE INDEX command_history_recent ON command_history (last_used_at DESC);
