-- Phase 6: saved commands. A snippet with no host and no group rows is for
-- every host. Bodies are plain text (newlines and tabs only), checked again
-- by termon-snippets before saving.

CREATE TABLE snippets (
    id               TEXT PRIMARY KEY NOT NULL,
    name             TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 128),
    body             TEXT NOT NULL CHECK (length(CAST(body AS BLOB)) BETWEEN 1 AND 8192),
    run_immediately  INTEGER NOT NULL DEFAULT 0 CHECK (run_immediately IN (0, 1)),
    created_at       TEXT NOT NULL,
    updated_at       TEXT NOT NULL
);
CREATE INDEX snippets_name ON snippets (name COLLATE NOCASE);

CREATE TABLE snippet_tags (
    snippet_id  TEXT NOT NULL REFERENCES snippets (id) ON DELETE CASCADE,
    position    INTEGER NOT NULL,
    name        TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 32),
    PRIMARY KEY (snippet_id, position)
);

CREATE TABLE snippet_hosts (
    snippet_id  TEXT NOT NULL REFERENCES snippets (id) ON DELETE CASCADE,
    host_id     TEXT NOT NULL REFERENCES hosts (id) ON DELETE CASCADE,
    PRIMARY KEY (snippet_id, host_id)
);
CREATE INDEX snippet_hosts_host_id ON snippet_hosts (host_id);

CREATE TABLE snippet_groups (
    snippet_id  TEXT NOT NULL REFERENCES snippets (id) ON DELETE CASCADE,
    group_id    TEXT NOT NULL REFERENCES host_groups (id) ON DELETE CASCADE,
    PRIMARY KEY (snippet_id, group_id)
);
CREATE INDEX snippet_groups_group_id ON snippet_groups (group_id);
