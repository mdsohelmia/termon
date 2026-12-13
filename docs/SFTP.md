# SFTP

Status: **implemented** (Phase 5.1, first cut). Crate: `termon-sftp`
(GPUI-free, `russh-sftp` 4.0); the panel lives in `termon-ui/src/files`.

## Pipeline

```
Files panel ──open_files()──▶ SessionInput ──Command::OpenFiles──▶ session loop
                                   (core opens the `sftp` subsystem on the tab's live
                                    connection: Connection::open_sftp → RemoteFs::start)
     ◀──────────── RemoteFiles (clone of the SFTP session + core runtime) ─┘
RemoteFiles::{home, list, create_folder, rename, delete, download, upload}
   └─ each call runs on the core runtime; the UI awaits it
```

SFTP rides on the terminal tab's connection: no second sign-in, no second
host-key check. Opening it is capped at 10 s, since terminal output waits
meanwhile. After a reconnection the old handle reports `Closed`; the panel
opens a new one and stays in the same folder.

## Model (`termon-sftp`)

- `RemotePath`: an absolute, normalized POSIX path (`/a/b`), with `join`
  (checked name), `parent`, `name` and `ancestors` (for the path bar).
- `check_name`: one plain component. Refused: empty, `.`, `..`, `/`, NUL,
  control characters, more than 255 bytes.
- `list`: folders first, then by name ignoring case. Names failing
  `check_name` are skipped (and logged as a count). Symbolic links show as
  what they point to, with a link mark.
- `download(file, into, cancel, progress)`: refuses folders; writes to a new
  hidden `.<name>.termon-part` in `into`, then hard-links it to `name` or the
  first free `name (n).ext` and removes the partial file (check-then-rename
  on file systems without hard links). Never replaces a file. Errors and
  cancellation remove the partial file.
- `upload(file, into, replace, cancel, progress)`: `Exists` unless `replace`.
  A new file is opened with `CREATE|EXCLUDE` and removed if the upload fails.
  A replacement is uploaded to a copy beside the file and swapped in like an
  edited file (below), so a failed or cancelled upload leaves the old file
  untouched. Where swapping can't be done (no `posix-rename`, the owner can't
  be kept, a link), the file is then written in place; that last step isn't
  cancelled, since stopping part way would leave the file cut short.
- `rename` refuses an existing target; `delete` removes files and links, and
  folders only when empty.
- Editing (`edit.rs`): `read_text(file, limit)` reads a regular file of at
  most `limit` bytes (the editor uses 2 MiB, `TEXT_LIMIT`) that is UTF-8
  without NUL bytes (`TooLarge { size, limit }`, `NotText`, `IsFolder`
  otherwise) and returns it with a `Stamp` (size and
  modified time). `save_text(file, text, expected, force)` compares the
  file's stamp with `expected` first: a change made meanwhile (or the file
  deleted) is `Changed` and nothing is written, unless `force`. Otherwise it
  writes a copy beside the file (`.<name>.termon-save[-n]`, `CREATE|EXCLUDE`),
  gives it the file's permission bits and owner, and swaps it in with
  OpenSSH's `posix-rename` (`Saved::Swapped`), so a dropped connection never
  leaves a half-written file. If the server lacks `posix-rename`, the owner
  can't be kept (another user's file), or the file is a link, the copy is
  removed and the file is written in place (`Saved::InPlace`), which keeps
  its permissions, owner and link.
- `create_text(file, text)` makes a new file (`CREATE|EXCLUDE`) and never
  replaces one: anything already there, even created a moment ago, is
  `Exists`. The AI agent's new-file writes use it.
- Transfers move 256 KiB per step (the library pipelines requests underneath)
  and check the `Cancel` flag between steps.

## Adding a key to `authorized_keys` (`authorized_keys.rs`)

`RemoteFs::authorize_key` is the SFTP half of **Copy Public Key to Server…**.
It accepts one OpenSSH public-key line (`ssh-*`, `ecdsa-*` or `sk-*`, a
base64 blob, an optional comment; no control characters); anything else is
`NotPublicKey`. From the home
folder: a missing `.ssh` is made and set to 700, and a `.ssh` that isn't a
folder stops it. A missing `authorized_keys` is created exclusively with mode
600. An existing one is read (at most 1 MB); if any non-comment line holds
the same blob (with or without options), it answers `AlreadyThere`.
Otherwise the line is written opened with `APPEND` and at the file's end
(for servers that ignore `APPEND`), after a newline if the file lacked one.
Nothing is ever truncated or rewritten, and an existing file's mode is left
alone.

## Panel (`termon-ui/src/files`)

- `⌘⇧E` (Ctrl+Shift+E) or the terminal's right-click menu shows or hides it;
  the host menu's **Open Files** uses the host's connected tab or opens one.
  Hidden panels keep running their transfers.
- Both panes share one model (`files/listing.rs`, unit-tested): folders
  first, then the chosen column; dot files hidden unless shown; the
  selection; type-to-jump.
- Columns: Name, Size, and Modified (full width only, local time: `Today
  14:30`, `Yesterday …`, `4 Mar 18:20`, `4 Mar 2025`). Click a heading to sort;
  again to reverse. Size and date start with the largest and newest.
- Dot files: the eye button or `⌘⇧.`, for both panes; the choice carries to
  new tabs for this run of the app.
- Selection: click, `⌘`-click to add or remove, `⇧`-click for a range;
  `↑/↓` (with `⇧` to extend), `⌘A`, Esc clears, and letters typed quickly
  jump to the first name starting with them.
- Keys: Enter opens a folder, or copies the selected files to the other side
  (downloads to Downloads in the narrow panel); `←`/Backspace goes up; `→`
  opens a folder; `⌘⌫` deletes on the server (after asking; several at once);
  Tab switches panes (the active pane's title and selection are brighter).
- Paths: `⌘L` (or `⌘⇧G`), or clicking the path bar, types a path for the
  active pane; Enter goes there. On the server `~` is the home folder and
  relative paths start from the folder shown; on This Mac `~` is the home
  folder. A wrong path says so and stays put.
- Path bar: the last folders as crumbs (click to go there) and an up button.
- Row menu (server): Edit (files), Download, Download to…, Open, Rename…, Copy Path,
  Delete…; with several selected, Download N Items and Delete N Items.
- Header: Upload… (file picker), New folder, Show dot files, Refresh, and
  Terminal (full width) or Expand and Close (narrow).
- Dropping files from the Finder onto the server pane uploads them to the
  folder shown. GPUI ignores hover while the last input was the keyboard,
  which breaks its `on_drop` after typing in the terminal, so the panel
  tracks the drag (`on_drag_move`) and the release itself.
- **SFTP page** (sidebar, `⌘4`, palette "Go to SFTP"): open sessions and
  saved hosts, with a search that has focus on arrival: type a name, Enter
  opens the first match. Either opens the tab with only its files.
- **Files only**: the terminal is hidden and the panel is full width, with a
  **This Mac** pane (home folder) beside the server and two buttons between
  them: `→` uploads the selected local files, `←` downloads the selected
  server files into the local folder shown. Dragging rows across does the
  same (several when several are selected); the local pane refreshes after a
  download. Folders are skipped, with a note. Local folders are read off the
  UI thread; opening another before one is read shows the last one opened.
- Switching views: **Terminal** (header) brings the shell back with the
  narrow panel beside it; the narrow panel's **Expand** button, or **Files
  Only** in the terminal's right-click menu, goes back to files only.
  `⌘⇧E` shows or hides the narrow panel. The tab's own connection is used
  throughout.
- **Editor** (`termon-ui/src/editor`): **Edit** in a file's menu or `⌘E` on
  the selected server file opens it in its own tab (opening it again shows
  that tab). It reads and saves through the Files panel it came from, so it
  uses that tab's connection, and the new one after a reconnection. GPUI
  Kit's code editor with line numbers and search; highlighting for Bash,
  YAML, JSON, TOML (also `.ini`/`.cfg`), Markdown, Python and JavaScript, by
  extension, shell dot-files or a `#!` line; anything else is plain text.
  `⌘S` or **Save** saves; if the file changed on the server since it was
  opened, a dialog offers **Overwrite** (or cancel, then **Reload**). The
  header shows the path, the host, **Edited** until saved, then "Saved" (or
  "Saved (written in place)"). Closing the tab (`⌘W` or its ×) with unsaved
  changes asks **Discard Changes** / **Keep Editing**. Binary, non-UTF-8 and
  files over 2 MB say why and don't open. Saving refreshes the panel's
  listing (the editor reports `FileEditorEvent::Saved`; the workspace that
  opened it tells the panel).
- Transfers: name, direction, progress bar and bytes, Cancel; then Show (in
  Finder) or the error; an upload onto an existing name offers Replace or
  Skip. The last five are shown; Clear removes finished ones.

## Not yet

Folder transfers, permissions (chmod), dragging rows out to
the Finder, resuming interrupted transfers, non-UTF-8 file names (shown
lossily by `russh-sftp` and then unusable), deleting or renaming on This
Mac, a keyboard shortcut for Files Only. A files-only tab still opens a
shell on the server (hidden), since SFTP rides on the session's connection.

## Tests

- `termon-sftp`: name and path rules, local naming (never replaces), and an
  end-to-end run against the in-process server's SFTP (`TestServer::serve_files`):
  listing order, a 700 KB upload with progress, refusing then allowing
  replacement, a cancelled replacement keeping the old file (and a finished
  one keeping its mode), replacement in place without `posix-rename`, two
  downloads of one file, cancellation leaving nothing,
  folders refused, new folder, rename refusal, delete (non-empty folder kept).
  A server without SFTP is reported. Editing: text read with its stamp,
  binary and oversized files refused, a swapped save keeping permissions
  with no temporary copy left, `Changed` on a server-side change then a
  forced save, `create_text` refusing an existing file, `TooLarge` naming the
  limit asked for, and in-place writes on a server without `posix-rename` and
  through a link (`TestServer::serve_files_without_posix_rename`).
  Keys: a key added once into a new `.ssh` (700) and `authorized_keys`
  (600), not again under another comment; appended after existing lines
  (options, comments, a missing final newline kept; mode untouched);
  non-keys refused; a `.ssh` file left alone. The test server now honours
  `APPEND` and permissions on create, `mkdir` and `setstat`.
- UI: `a_public_key_is_copied_to_the_server_after_confirming` picks a key
  from ⌘K and writes nothing before **Add key**.
- UI: `server_files_open_in_an_editor_tab_that_saves_safely` opens a file
  with `⌘E`, types, saves with `⌘S`, refuses to overwrite a server-side
  change until **Overwrite**, reuses the tab, asks before discarding, and
  shows why a binary file can't be edited.
- `termon-core`: files open on the session's connection without a new
  login, and reopen after the connection drops.
- `termon-ui`: `the_files_panel_browses_and_transfers_over_the_session`
  opens the panel with ⌘⇧E, downloads by double-click, opens a folder,
  creates one, uploads by dropping (right after keyboard input), replaces on
  request, renames and deletes from the row menu, goes up with ←, and hides
  the panel.
- `termon-ui`: `the_sftp_page_opens_a_two_pane_tab_that_copies_by_dragging`
  opens the page with ⌘4, checks the session and host rows, opens a host as a
  files-only tab (no terminal), drags a local file to the server and a
  server file to This Mac, opens and leaves a local folder, and brings the
  terminal back, then expands to files only again.
  `local_folders_list_everything_and_open_typed_paths` covers the local
  listing and typed paths.
- `termon-ui`: `the_two_pane_tab_sorts_selects_and_goes_to_typed_paths`:
  dot files hidden then shown (button and `⌘⇧.`), sorting by size both ways
  and by name, `⌘`-click two local files and `→`, type-to-jump and Enter,
  Tab to the server pane, a letter then `⇧↓` and Enter downloading two files
  (one under a free name), `⌘L` to a server path, and typed local paths
  (relative and `..`). `listing.rs` tests cover sort order, selection rules
  and type-to-jump; `files/mod.rs` tests cover typed server paths and dates.

Checked in the app (release build) against a real Ubuntu 24.04 server
(OpenSSH 9.6) on 2026-12-11, keyboard only and read-only on the server: ⌘4, search and Enter,
password prompt, files-only tab with both panes (long local folder stays in
its column), ↑/↓ selection, Enter downloading a file into the local pane's
folder, ⌘⇧E to the terminal and back to the narrow panel. Dragging between
panes, Finder drops and uploads were not tried on the real server (they need
the mouse, which isn't automated); the UI tests cover them against the test server.

GPUI Kit embeds only a default set of Lucide icons; any other icon must be
listed in `termon-ui/src/assets.rs` or it renders as blank space
(`the_files_icons_are_embedded` checks the Files ones).
