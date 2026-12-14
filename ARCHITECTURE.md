# Architecture

## Principles

1. **Domain logic never depends on GPUI.** Models, validation, storage and
   services compile and test without a window.
2. **One way in.** The UI reaches storage only through `termon-core`
   services. No SQL outside `termon-storage`.
3. **Validate at the service boundary.** `HostService` validates every draft,
   whatever entry point (form, import, sync) produced it. The UI validates the
   same way first only to show errors next to fields.
4. **Organize by capability.** Following the GPUI Kit Coding Guides, each
   feature keeps its model, views and dialogs together instead of global
   `views/` and `dialogs/` folders.

## Crates

```
apps/desktop            termon binary: lifecycle, native menus, logging
  └─ termon-ui        GPUI + GPUI Kit interface
       ├─ termon-terminal  alacritty_terminal grid, render snapshots, key encoding
       └─ termon-core     AppCore: I/O runtime, database, typed services
            ├─ termon-ssh       russh client: host-key questions, auth, PTY shells, SFTP channel
            ├─ termon-sftp      SFTP browsing and safe transfers (russh-sftp)
            ├─ termon-agent     AI agent: ACP client of Claude Code's adapter, tool server, approval gate
            │    └─ termon-rollout  fleet plans: review, batching, the engine (canary, checks, rollback); no I/O
            │         └─ termon-fleet  fleet rules: targets and levels, read-only check, forbidden commands; no I/O
            ├─ termon-suggest   shell completion engine: Bash/Zsh/Fish parsing, JSON specs, providers, fuzzy matching
            ├─ termon-snippets  snippet model, validation, placeholders
            ├─ termon-sync      encrypted snapshots, merge, folder vault
            ├─ termon-storage   SQLite (SQLx), migrations, repositories
            │    └─ termon-platform  data folder, file permissions
            ├─ termon-secrets   OS credential store (Keychain / Secret Service)
            ├─ termon-hosts     Host model, validation, search, OpenSSH config / known_hosts parsing
            │    └─ termon-keys  SSH key records, parsing, fingerprints, generation
            └─ termon-settings  Preferences model
```

`termon-agent` knows nothing of SSH: core's `ServerTools` implements its
`Backend` on a tab's connection ([docs/AI_AGENT.md](docs/AI_AGENT.md)).
The fleet agent works the same way: core's `FleetServers` implements
`FleetBackend`, and `termon-rollout` runs plans through a `Runner`, so its
engine is tested with a fake runner and paused time. Each fleet thread is a
job: the tools hand every action to `FleetBackend::record`, and core's
`fleet_jobs` module (`JobRecorder`, the `FleetJobs` service) writes them in
order through `termon-storage`'s `FleetRepository`.

Dependencies point downward. `termon-ui` depends on `termon-hosts` and
`termon-settings` for their types, never on `termon-storage`.

Crates listed in the product brief but not yet present (`termon-tunnels`, `termon-ssh-agent`,
`termon-monitor`,
`termon-events`, `services/sync-server`) are created in the phase that gives
them real content. Empty placeholder crates would only add build and review
noise. See [docs/ROADMAP.md](docs/ROADMAP.md).

## Async boundary

GPUI runs its own executor; SQLx and russh need Tokio. `AppCore` owns a
small multi-thread Tokio runtime (`termon-io`, 2 workers). Every service
method spawns its work on that runtime and returns a plain future that resolves
to the `JoinHandle` result, so GPUI awaits it with `cx.spawn` without depending
on Tokio:

```
GPUI view ──cx.spawn──▶ HostStore::create ──▶ HostService::create ──▶ runtime.spawn
     ▲                                                                   │
     └──────────── entity.update(...) ◀── await JoinHandle ◀─────────────┘
```

Results are applied to GPUI entities only after the I/O succeeds. Views keep
showing the previous snapshot while a reload is in flight.

## UI structure (`termon-ui`)

```
src/
├── lib.rs          init(), open_main_window(), CoreHandle global
├── actions.rs      every command as a GPUI action + key bindings
├── assets.rs       Lucide icon extras composed over GPUI Kit assets
├── os.rs           OS logos for host tiles and tabs
├── theme/          bundled and imported Termon theme files; settings → GPUI Kit theme slots;
│                   terminal palettes
├── shell/          Workspace root view: title bar, sidebar, status bar
├── hosts/          HostStore, Hosts/Favorites page (cards, rows, groups),
│                   host sheet, group dialog, host commands, OpenSSH import
├── keys/           KeyStore, Keys page, import sheet, generate dialog,
│                   copy a public key to a server
├── snippets/       SnippetStore, Snippets page, sheet, picker and run
├── sync/           SyncModel (background sync), sync dialogs, status badge
├── panes/          TabPanes: a terminal tab's split tree (GPUI Kit resizable
│                   groups), pane focus, zoom, drop-a-tab-to-split
├── sessions/       SessionView (one per pane): event loop, key/mouse input,
│                   terminal canvas (element.rs), prompt tracking and
│                   completion menu (prompt.rs), completion fetching and
│                   the integration hook (completion.rs), find bar (find.rs),
│                   connection cards and bars (overlay.rs), stats bar
├── settings/       SettingsModel (global) and Settings page
└── tests.rs        UI integration tests (headless windows)
```

State ownership:

| State | Owner | Lifetime |
| --- | --- | --- |
| Host catalog snapshot, load state | `HostStore` (global entity) | app |
| Saved snippets | `SnippetStore` (global entity) | app |
| Sync status, devices, last result | `SyncModel` (global entity) | app |
| Latest server figures per host (for health dots) | `LiveStats` (global entity) | app; a pane's entry goes when it closes |
| Preferences | `SettingsModel` (global entity) | app |
| Settings page on display, settings search | `SettingsPage` (`SettingsState`) | window |
| Destination, sidebar collapse, tabs and their order, active tab, saved layout | `Workspace` | window |
| A tab's split tree, divider shares, focused pane, zoom | `TabPanes` | tab |
| Connection phase, terminal grid, pending prompt replies | `SessionView` | pane (its shell ends with it; the connection when no pane of its `SessionGroup` is left) |
| Completion: menu, hint, the shell's folder and nesting, fetched server data (cache), completion's SFTP session | `Prompt` and `Fetcher` in `SessionView` | shell (reset when a new shell opens) |
| Completion specs (built-in and the user's) | `CompletionEngine` (global) | app (read at startup) |
| Whether the agent panel is shown / widened | `SessionView` (`agent_shown`, `agent_wide`) | pane |
| Agent thread (messages, tool cards, plan, title, effort / model options) | `Thread` (plain model in `agent/thread.rs`), owned by `AgentPanel` with the session `Phase`, scroll and mode | pane (**New thread** resets thread and mode) |
| Search query, selection, visible sections | `HostsPage` | page |
| Form inputs, field errors, saving flag | `HostForm` / `GroupForm` | sheet / dialog |

Rendering cost. GPUI rebuilds every view that isn't cached on every frame,
and terminal output means many frames. So:

- The Files and agent panels are embedded with `Entity::cached`, laid out
  from the panel's `cached_style()`: output in the terminal leaves them as
  drawn until they change themselves.
- A pane tells its tab only what the tab shows (`SessionViewEvent::TabChanged`:
  title, bell, connection state, files-only), so output doesn't rebuild the
  tab strip or the saved layout.
- Long lists build only what's in view: file listings use `uniform_list`,
  the agent thread uses `list` (variable heights, follows the bottom).
- `render` only draws. The agent panel brings its list rows up to date
  when the thread changes, and a write card's diff is worked out when the
  card arrives; local folders and the sizes of files to upload are read
  with `background_spawn`.
- `tests.rs` checks these (`a_big_folder_builds_only_the_rows_in_view`,
  `terminal_output_leaves_the_agent_thread_as_drawn`,
  `terminal_output_leaves_the_tab_alone_until_its_title_changes`); the ignored
  `frame_times` test prints frame costs for comparing changes. Time with
  `window.draw`, not the test helper `render_frame`: it refreshes the
  window, which skips every cache.

Each host command (`edit_host`, `duplicate_host`, `toggle_favorite`,
`confirm_delete_host`) is one function. The detail pane, the **More** menu and
the row context menu all call it.

## Persistence

SQLite in WAL mode with foreign keys on, `synchronous=NORMAL` and a 5 s busy
timeout. Migrations live in `/migrations`, embedded with `sqlx::migrate!`.
IDs are UUIDv7 text; timestamps are RFC 3339 UTC text.

Tables: `host_groups`, `hosts` (with `os`, `key_id` → `ssh_keys` `ON DELETE
SET NULL`, `password_saved`), `tags`, `host_tags`, `ssh_keys` (public metadata
only, unique by fingerprint), `known_hosts` (one trusted key per host + port), `command_history` (completion
menu, 500 per host),
`settings`, `workspace_layouts` (one JSON document: tabs, splits, host ids
and shares), `snippets` with `snippet_tags`, `snippet_hosts` and
`snippet_groups` (cascade on delete). `hosts.forward_agent` (migration 7) is
off by default. `sync_tombstones` (filled by delete triggers on hosts, groups
and snippets) and `sync_state` (migration 8) serve sync; see
[docs/SYNC.md](docs/SYNC.md). `fleet_jobs` and `fleet_audit` (cascade on
delete) keep fleet agent jobs; they are local only and never synced. Secrets never enter SQLite; see
[SECURITY.md](SECURITY.md).
Settings are one versioned JSON document with serde defaults, so older documents
load after new fields are added. Tables for later phases (`host_identities`, `tunnels`, sync tables and others) are
added by migrations in those phases.

## Sessions

```
SessionView ──open(host, size)──▶ SessionService (core runtime)
   │  events (bounded)  ◀── Stage / TrustHostKey / Secret / Challenge / Output / Closed / Failed
   │                          ▲ answers host-key questions from known_hosts itself
   └─ SessionInput ──▶ keystrokes, resize ──▶ termon-ssh Shell ──▶ russh channel
```

`SessionService` turns a saved host into a `ConnectSpec` (secrets read from the
keychain at that moment), relays engine events, saves newly trusted keys,
records `last_connected_at`, and detects the OS on first connect. The view
drains up to 512 events (or 1 MiB of output) per update, feeds output to `termon-terminal`, and
writes terminal query replies back. Dropping the view drops the event
receiver, which cancels the connection task.

Speed. The shell's `pty-req`, `auth-agent-req` and `shell` requests go out
together and their replies are read in order (one round trip, as OpenSSH
does); output that arrives before the last reply is kept. Recording
`last_connected_at` doesn't hold up the shell, nor does opening SFTP or
running an agent command: both happen beside it. The log has `ssh connected`
(resolve, TCP, handshake and auth times; auth includes waiting for the user)
and `shell opened`. Measured on a real server (2026-12-12, ~5 ms away):
handshake 30–50 ms; shell open 89–560 ms, almost all of it the server
setting up the login session (OpenSSH saw 70–500 ms on the same server);
`seq 1 2000000` in 1.24 s against OpenSSH's 1.26 s, both limited by the
~100 Mbit/s link; keystroke to echo applied 5–10 ms. Over loopback the
SSH layer moves 171 MB/s (`shell_throughput` in `termon-ssh/tests/engine.rs`,
ignored by default). See
[docs/SSH_ENGINE.md](docs/SSH_ENGINE.md) and
[docs/TERMINAL_ENGINE.md](docs/TERMINAL_ENGINE.md).

## Startup and shutdown

1. Resolve the data folder (`TERMON_DATA_DIR` overrides the platform default).
2. `AppCore::start`: create the folder (`0700`), start the runtime, open and
   migrate the database, restrict its files to `0600`.
3. `termon_ui::init`: GPUI Kit init, load bundled themes, load settings and
   apply the theme before the first frame, start the host store, bind keys.
4. Install native menus. This must happen after key bindings so menus show shortcuts.
5. Open the window. Its `Workspace` re-resolves the System appearance against
   the real window and observes later appearance changes.
6. On quit, `AppCore::shutdown` closes the pool, which checkpoints the WAL.
