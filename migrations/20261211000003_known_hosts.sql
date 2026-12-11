-- Host keys the user has trusted. One key per (host, port): any other key
-- presented later is a mismatch and blocks the connection.
CREATE TABLE known_hosts (
    host        TEXT NOT NULL,  -- lowercased hostname or address, as connected to
    port        INTEGER NOT NULL CHECK (port BETWEEN 1 AND 65535),
    algorithm   TEXT NOT NULL,
    public_key  TEXT NOT NULL,  -- OpenSSH format, no comment
    fingerprint TEXT NOT NULL,  -- SHA256:…
    added_at    TEXT NOT NULL,
    PRIMARY KEY (host, port)
) STRICT;
