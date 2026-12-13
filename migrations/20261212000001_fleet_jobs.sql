-- Fleet agent jobs (one per fleet thread) and their audit: every command
-- Termon ran or refused for the agent, per host. Local only, never synced.
CREATE TABLE fleet_jobs (
    id         TEXT PRIMARY KEY NOT NULL,
    title      TEXT NOT NULL CHECK (length(title) BETWEEN 1 AND 200),
    scope      TEXT NOT NULL CHECK (length(scope) BETWEEN 1 AND 500),
    kind       TEXT NOT NULL CHECK (kind IN ('chat', 'health')),
    status     TEXT NOT NULL CHECK (status IN ('running', 'ended', 'interrupted')),
    started_at TEXT NOT NULL,
    ended_at   TEXT,
    report_md  TEXT CHECK (report_md IS NULL OR length(report_md) <= 65536)
) STRICT;
CREATE INDEX fleet_jobs_recent ON fleet_jobs (started_at DESC);

CREATE TABLE fleet_audit (
    id          INTEGER PRIMARY KEY,
    job_id      TEXT NOT NULL REFERENCES fleet_jobs (id) ON DELETE CASCADE,
    at          TEXT NOT NULL,
    -- No foreign key: the record outlives the host.
    host_id     TEXT,
    host_name   TEXT CHECK (host_name IS NULL OR length(host_name) <= 200),
    kind        TEXT NOT NULL CHECK (kind IN
        ('run', 'read', 'list', 'plan', 'step', 'check', 'verify', 'rollback')),
    command     TEXT NOT NULL CHECK (length(command) <= 4096),
    exit_status INTEGER,
    output_head TEXT CHECK (output_head IS NULL OR length(output_head) <= 4096),
    outcome     TEXT NOT NULL CHECK (outcome IN
        ('ok', 'failed', 'denied', 'refused', 'interrupted'))
) STRICT;
CREATE INDEX fleet_audit_job ON fleet_audit (job_id, id);
