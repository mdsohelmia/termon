-- Phase 1: hosts, groups, tags and application settings.
-- Identifiers are UUID text; timestamps are RFC 3339 UTC text.

CREATE TABLE host_groups (
    id          TEXT PRIMARY KEY NOT NULL,
    name        TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 64),
    created_at  TEXT NOT NULL,
    updated_at  TEXT NOT NULL
);
CREATE UNIQUE INDEX host_groups_name ON host_groups (name COLLATE NOCASE);

CREATE TABLE hosts (
    id                      TEXT PRIMARY KEY NOT NULL,
    name                    TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 128),
    hostname                TEXT NOT NULL CHECK (length(hostname) BETWEEN 1 AND 253),
    port                    INTEGER NOT NULL CHECK (port BETWEEN 1 AND 65535),
    username                TEXT NOT NULL DEFAULT '',
    auth_method             TEXT NOT NULL CHECK (auth_method IN ('password', 'public_key', 'agent', 'keyboard_interactive')),
    group_id                TEXT REFERENCES host_groups (id) ON DELETE SET NULL,
    notes                   TEXT NOT NULL DEFAULT '',
    favorite                INTEGER NOT NULL DEFAULT 0 CHECK (favorite IN (0, 1)),
    connect_timeout_secs    INTEGER NOT NULL CHECK (connect_timeout_secs BETWEEN 1 AND 600),
    keepalive_interval_secs INTEGER NOT NULL CHECK (keepalive_interval_secs BETWEEN 0 AND 3600),
    created_at              TEXT NOT NULL,
    updated_at              TEXT NOT NULL,
    last_connected_at       TEXT
);
CREATE INDEX hosts_group_id ON hosts (group_id);
CREATE INDEX hosts_name ON hosts (name COLLATE NOCASE);

CREATE TABLE tags (
    id    TEXT PRIMARY KEY NOT NULL,
    name  TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 32)
);
CREATE UNIQUE INDEX tags_name ON tags (name COLLATE NOCASE);

CREATE TABLE host_tags (
    host_id   TEXT NOT NULL REFERENCES hosts (id) ON DELETE CASCADE,
    tag_id    TEXT NOT NULL REFERENCES tags (id) ON DELETE CASCADE,
    position  INTEGER NOT NULL,
    PRIMARY KEY (host_id, tag_id)
);
CREATE INDEX host_tags_tag_id ON host_tags (tag_id);

CREATE TABLE settings (
    key         TEXT PRIMARY KEY NOT NULL,
    value       TEXT NOT NULL,
    updated_at  TEXT NOT NULL
);
