-- Phase 6: per-host SSH agent forwarding, off unless turned on.
ALTER TABLE hosts ADD COLUMN forward_agent INTEGER NOT NULL DEFAULT 0 CHECK (forward_agent IN (0, 1));
