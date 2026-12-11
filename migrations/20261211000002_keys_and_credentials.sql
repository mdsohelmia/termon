-- Saved SSH keys and host credentials.
-- Secrets are NOT stored here: private keys, passphrases and passwords live in
-- the OS credential store, keyed by these ids. These tables only record public
-- key metadata and whether a secret was saved.

CREATE TABLE ssh_keys (
    id                TEXT PRIMARY KEY NOT NULL,
    name              TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 64),
    algorithm         TEXT NOT NULL CHECK (length(algorithm) BETWEEN 1 AND 64),
    fingerprint       TEXT NOT NULL CHECK (length(fingerprint) BETWEEN 1 AND 128),
    public_key        TEXT NOT NULL CHECK (length(public_key) BETWEEN 1 AND 16384),
    encrypted         INTEGER NOT NULL CHECK (encrypted IN (0, 1)),
    passphrase_saved  INTEGER NOT NULL DEFAULT 0 CHECK (passphrase_saved IN (0, 1)),
    created_at        TEXT NOT NULL
);
CREATE UNIQUE INDEX ssh_keys_fingerprint ON ssh_keys (fingerprint);

ALTER TABLE hosts ADD COLUMN os TEXT NOT NULL DEFAULT 'unknown';
ALTER TABLE hosts ADD COLUMN key_id TEXT REFERENCES ssh_keys (id) ON DELETE SET NULL;
ALTER TABLE hosts ADD COLUMN password_saved INTEGER NOT NULL DEFAULT 0 CHECK (password_saved IN (0, 1));
CREATE INDEX hosts_key_id ON hosts (key_id);
