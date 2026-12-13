# Sync

End-to-end encrypted sync through a folder the user picks: iCloud Drive,
Dropbox, Syncthing, a network share. Termon never runs a server; whatever
moves the folder's files only ever sees ciphertext. The transport is the
folder (`termon-sync/src/folder.rs`); a Termon sync server can later be
another implementation behind the same snapshot and merge model.

## What syncs

| Synced | Not synced (stays on each computer) |
| --- | --- |
| Hosts: name, address, port, user, sign-in method, group, tags, notes, favorite, timeouts, agent forwarding, OS | Passwords, private keys, key passphrases (OS credential store only) |
| The host's key, **by fingerprint**: it's linked where that key is saved; elsewhere the host keeps its own link | Whether a password is saved, last connected time |
| Groups, snippets (with their host and group scope) | Settings, command history, window layout |
| Trusted host keys, only ever **added** | Removing a trusted key (a security decision made per computer) |
| Deletions of hosts, groups and snippets | |

## Folder layout

```
<picked folder>/Termon Sync/
├── vault.json            format, key id, Argon2id salt and costs, wrapped vault key
└── devices/
    └── <device id>.tsync one encrypted snapshot per device
```

Each device writes only its own file (temp file, then rename), so a folder
service never has to merge one. Files with other names (a "conflicted copy",
temporary files) are ignored.

## Cryptography (`termon-sync/src/crypto.rs`)

- **Vault key:** 256 random bits from the OS CSPRNG.
- **Passphrase:** at least 12 characters. Argon2id (v1.3, 64 MiB, 3 passes, 1 lane, 16-byte random salt) derives a key that seals the vault key into `vault.json`.
- **Costs from the folder:** the costs `vault.json` names must fall between 19 MiB/2 passes and 1 GiB/10 passes. So a tampered folder can neither weaken the derivation nor stall a device.
- **Sealing:** XChaCha20-Poly1305 with a random 192-bit nonce per write. The additional data binds the format, the key id and the device id, so one device's file can't be passed off as another's.
- **On each device:** the vault key lives in the OS credential store (`sync/<key id>/key`), zeroized in memory, and is never logged.

## Merge (`termon-sync/src/merge.rs`)

- **Per record, newest wins.** Each record carries its `updated_at` (whole seconds, UTC), and the newest version wins.
- **Deletions are tombstones,** written by SQL triggers so no code path can forget one. A deletion wins a tie with an edit; an edit made after a deletion brings the record back.
- **Equal times:** the content is compared instead, so every device picks the same winner. For hosts, the key fingerprint and OS are left out of that comparison: a device without the key, or that hasn't detected the OS, isn't making an edit.
- **No echoes:** applying a record copies its timestamps, so the next export matches and nothing bounces back. Tests check that a second sync changes nothing.
- **Groups:** names are unique. When two devices each make a group with the same name, every device moves its hosts and snippets to the group with the smaller id.
- **Host keys:** a key is added only where none is saved for that host and port, and only when every device offering one agrees.
- **Validation:** everything from another device is validated as if typed into a form (`HostDraft`, `SnippetDraft`, group names, public keys whose fingerprints are recomputed). What fails is skipped, counted, and logged by id only. Connection timeouts out of range fall back to their defaults instead.

The merge relies on clocks being roughly right; a computer whose clock is far
ahead wins ties it shouldn't.

## Devices

- **Turning sync on:** picking a folder that already has a vault joins it with the passphrase; otherwise a new vault starts there, asking for the passphrase twice.
- **Removing a device:** deletes its file, then makes a new vault key and passphrase. The removed device can't read anything written after that.
- **Other devices after a removal:** they show "Sync paused" and ask for the new passphrase. Until they rejoin, their old files are unreadable and are counted, not used.
- **Turning sync off on a device:** removes its file and its key; its hosts stay.

## Where it runs

- `termon-core/src/sync.rs` (`SyncService`): blocking file and Argon2 work runs off the async threads, and there is one sync at a time per app.
- `termon-ui/src/sync` (`SyncModel`): syncs at launch, every minute and on **Sync now**, and reloads hosts and snippets when a sync changed something.
- **Settings → Sync:** turn on, devices, remove, turn off.
- **Status bar:** shows Local only, Synced, Syncing… or Sync paused/failed; clicking it opens Settings → Sync.

## Tests

- `termon-sync`:
  - sealing bound to its context, tamper detection, derivation bounds;
  - merge: newest wins, deletions vs later edits, deterministic ties, missing key or OS isn't an edit, disputed host keys;
  - folder: join with the passphrase, nothing readable in the folder, swapped, damaged and foreign files refused, rekey after removal.
- `termon-storage`: tombstone triggers, merge applied with local fields and original deletion times kept, saved host keys never replaced.
- `termon-core`: two and three in-memory devices: sharing, passwords staying local, edits and deletions travelling, no echoes, same-named groups becoming one, removal locking a device out until the new passphrase.
- `termon-ui`: turning sync on in Settings (mismatched passphrases caught), then another device's host arriving with **Sync now**.

Not yet: tried by hand with a real iCloud Drive or Dropbox folder; a
Termon sync server.
