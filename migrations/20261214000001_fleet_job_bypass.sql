-- Whether Bypass permissions was turned on in a fleet thread (it stays
-- marked if turned off again).
ALTER TABLE fleet_jobs ADD COLUMN bypass INTEGER NOT NULL DEFAULT 0 CHECK (bypass IN (0, 1));
