-- Phase 7: sync. Deletions are remembered (by triggers, so no code path can
-- forget) until every device has seen them; a record that comes back (a
-- newer edit elsewhere) clears its tombstone. Times are whole seconds, UTC,
-- like every other timestamp here.

CREATE TABLE sync_tombstones (
    kind        TEXT NOT NULL CHECK (kind IN ('host', 'group', 'snippet')),
    id          TEXT NOT NULL,
    deleted_at  TEXT NOT NULL,
    PRIMARY KEY (kind, id)
) STRICT;

CREATE TRIGGER hosts_tombstone AFTER DELETE ON hosts BEGIN
    INSERT OR REPLACE INTO sync_tombstones (kind, id, deleted_at)
    VALUES ('host', OLD.id, strftime('%Y-%m-%dT%H:%M:%SZ', 'now'));
END;
CREATE TRIGGER hosts_revived AFTER INSERT ON hosts BEGIN
    DELETE FROM sync_tombstones WHERE kind = 'host' AND id = NEW.id;
END;

CREATE TRIGGER host_groups_tombstone AFTER DELETE ON host_groups BEGIN
    INSERT OR REPLACE INTO sync_tombstones (kind, id, deleted_at)
    VALUES ('group', OLD.id, strftime('%Y-%m-%dT%H:%M:%SZ', 'now'));
END;
CREATE TRIGGER host_groups_revived AFTER INSERT ON host_groups BEGIN
    DELETE FROM sync_tombstones WHERE kind = 'group' AND id = NEW.id;
END;

CREATE TRIGGER snippets_tombstone AFTER DELETE ON snippets BEGIN
    INSERT OR REPLACE INTO sync_tombstones (kind, id, deleted_at)
    VALUES ('snippet', OLD.id, strftime('%Y-%m-%dT%H:%M:%SZ', 'now'));
END;
CREATE TRIGGER snippets_revived AFTER INSERT ON snippets BEGIN
    DELETE FROM sync_tombstones WHERE kind = 'snippet' AND id = NEW.id;
END;

-- This device's sync settings; one row when sync is on. The vault key itself
-- is in the OS credential store, never here.
CREATE TABLE sync_state (
    id              INTEGER PRIMARY KEY NOT NULL CHECK (id = 1),
    folder          TEXT NOT NULL CHECK (length(folder) BETWEEN 1 AND 4096),
    device_id       TEXT NOT NULL,
    device_name     TEXT NOT NULL CHECK (length(device_name) BETWEEN 1 AND 64),
    key_id          TEXT NOT NULL,
    last_synced_at  TEXT
) STRICT;
