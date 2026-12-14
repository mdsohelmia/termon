# Roadmap

## Phase 0: assessment (done, 2026-12-11)

- Repository was empty; Rust 1.100.1 available.
- GPUI Kit `0.13.0` (crates.io) is a facade over `gpui-component`, `gpui-base`
  and `gpui-kit-assets`. It pins GPUI as `gpui-pre =0.3.16`, so GPUI ↔ GPUI Kit
  compatibility is guaranteed by depending on `gpui-kit` alone.
- APIs were verified against the 0.13.0 crate sources and the `v0.13.0` tag's
  stories, recipes, agent skills and Design/Coding Guides.
- The `driver` (screenshot automation) feature in the current GPUI Kit skill is
  **not** in 0.13.0.
- Latest versions: `russh 0.66.1`, `alacritty_terminal 0.26.0`, `sqlx 0.9.1`.

## Phase 1: foundation (done)

- [x] Cargo workspace, pinned toolchain, committed lockfile policy
- [x] `termon-hosts`: host/group model, validation, search (`tag:` scoping)
- [x] `termon-settings`: versioned preferences with forward-compatible serde
- [x] `termon-platform`: data folder, `TERMON_DATA_DIR`, `0700`/`0600` permissions
- [x] `termon-storage`: SQLite WAL + foreign keys, migrations, host/group/tag/settings repositories
- [x] `termon-core`: I/O runtime, typed services, GPUI-independent futures
- [x] Native window: `TitleBar`, collapsible `Sidebar`, `StatusBar`
- [x] Destinations: Overview, Servers, Favorites, Settings
- [x] Server list: virtualized, grouped sections, search, keyboard navigation
- [x] Server dialog: create/edit, field-level validation, async save, focus on first error
- [x] Duplicate, favorite, delete (with alert confirmation), row context menu, More menu
- [x] New group dialog
- [x] Theme: System/Light/Dark, light and dark theme choice, 4 bundled families, follows OS appearance
- [x] Native macOS menu bar; keyboard shortcuts for every command
- [x] Tests: 28 domain/storage/service/platform + 5 UI integration (33 total), clippy `-D warnings` clean

## Phase 1.4: palette UX and Warp themes (done, 2026-12-11)

- [x] Command palette: top-anchored, hosts first (OS logo, favorite, group, address), "Add host user@host" from a typed destination, keyword search, footer hints and count, empty state
- [x] Warp theme converter (`theme/warp.rs`, `serde-saphyr`, size-capped, validated colors)
- [x] 19 bundled Warp themes; import from files or `~/.warp/themes`; imports persist in the data folder
- [x] Tests: 70 total

## Phase 1.3: credentials and OS icons (done, 2026-12-11)

- [x] `termon-secrets`: OS credential store (Keychain / Secret Service), redacted zeroizing `Secret`, in-memory store for tests
- [x] `termon-keys`: OpenSSH private key parsing, SHA-256 fingerprints, passphrase check, Ed25519 generation
- [x] Migration 2: `ssh_keys` (public metadata), `hosts.os`, `hosts.key_id`, `hosts.password_saved`
- [x] Host sheet: OS picker, password saved to the keychain (forget / replace), key picker, generate-key shortcut
- [x] Keys page (⌘3): import (paste or file), generate, copy public key, delete with host-usage warning
- [x] OS logos (Simple Icons, CC0) in brand colors on cards, rows and the sheet
- [x] Tests: 61 total (keys 5, secrets 3, storage +1, core +4, UI +3 and OS-logo check)

## Phase 1.2: Warp-style app frame (done, 2026-12-11)

- [x] Title-bar pill tab strip (library tab; session tabs added in Phase 2)
- [x] ⌘K command palette for every command and host
- [x] Collapsed icon rail by default
- [x] ToggleTheme action (⌘⇧L) plus menu items
- [x] Tests: 30 non-UI + 1 palette unit + 12 UI integration (43 total)

## Phase 1.1: Hosts page redesign (done, 2026-12-11)

- [x] Toolbar search across name, address, user, tags and group (`tag:` scoping kept)
- [x] Group cards with drill-in and breadcrumb; delete group (hosts become ungrouped)
- [x] Host cards (responsive grid) and dense list rows; Grid | List switch persisted in settings
- [x] Add/edit host in a right-side sheet; new hosts start in the open group; Delete… in the edit sheet
- [x] UI says "host" throughout (was "server"); Overview removed, Hosts is the start page (`⌘1` Hosts, `⌘2` Favorites)
- [x] Search row turns a typed `user@host[:port]` into a pre-filled new host
- [x] Filled cards with tinted tiles, `ssh, user` subtitles, edit on hover; New host split button
- [x] Warm house style (Warp-inspired): Warm Dark/Light themes as defaults, monochrome tiles, bordered cards, no bold, uppercase labels, pill commit
- [x] Tests: 30 non-UI + 11 UI integration (41 total), clippy `-D warnings` clean
- [x] Reviewed in a real window: grid, list, sheet and search in dark and light themes

Known gaps carried forward:

- [ ] Linux: no in-window menu bar yet (`AppMenuBar`); not yet built or run on Linux (X11/Wayland)
- [ ] Rename group UI; moving hosts between groups by drag
- [ ] Arrow-key navigation between cards (the old virtualized list had it; the card grid does not yet)
- [ ] Custom accent color (setting + `Theme::update` of `primary`)
- [ ] OpenSSH config import (moved to Phase 2, since it shares parsing with ProxyJump)
- [ ] Visual review at minimum window size, and with very large catalogs (the card grid is not virtualized)

## Phase 2 + 3: SSH and terminal (done, 2026-12-11)

- [x] `termon-ssh` on russh 0.66: connect with paused-while-asking timeout, typed `SshError`s, keepalive
- [x] Host keys: `known_hosts` table (migration 3); unknown → fingerprint prompt; changed → blocked with both fingerprints; "Remove saved key…" as the only way past
- [x] Auth: saved password, key (+ passphrase prompt), agent, keyboard-interactive; prompts with retry; fallbacks the server offers; PAM-style password
- [x] PTY shell: xterm-256color, bounded queues with backpressure, resize, exit status; no input replay on reconnect
- [x] OS auto-detection on first connect (`/etc/os-release`, `uname -s`); `last_connected_at` recorded
- [x] `termon-terminal` over `alacritty_terminal`: render snapshots, 256/true colour, wide chars, selection, scrollback, query replies, OSC 52 off
- [x] Session tabs in the title bar (spinner while connecting, OS logo, close); ⌘W, ⌘⇧[ / ⌘⇧]
- [x] Double-click, "Connect" menu item and the palette open sessions; inline trust/password/challenge prompts; failure view with Try again
- [x] Terminal colours from Warp themes' ANSI palettes (derived for other themes)
- [x] Tests: 105 total (engine 14, core sessions 1, terminal 16, UI session 2 + terminal legibility); real-server check against Ubuntu 24.04
- [ ] Agent auth verified against a real agent (implemented, untested)
- [ ] OpenSSH `~/.ssh/config` and `known_hosts` import
- [ ] Recent destination (data is recorded; no page yet)
- [ ] Known-hosts management page
- [ ] Mouse reporting, OSC 8 links, IME composition, terminal font/scrollback settings, search
- [ ] Damage-driven row shaping (throughput benchmark added in 3.1)
- [ ] OpenSSH-in-container integration tests; Linux run

## Phase 3.1: resilient sessions, speed and completion (done, 2026-12-11)

- [x] Background reconnection: tab, scrollback and screen kept; backoff 1→30 s; "Reconnect now"; bottom bar instead of an overlay; "Reconnected" mark
- [x] No replay by construction: keystrokes tagged with their shell id
- [x] Typed password/passphrase remembered in memory for the tab's reconnections
- [x] Dead-link detection: ping after sleep, after unanswered typing, and on demand
- [x] Happy Eyeballs address racing
- [x] Output merged into 64 KiB chunks; 1 MiB per UI update; snapshot 2.5× faster; throughput benchmark
- [x] Background tabs don't take focus when they reconnect
- [x] Real-server check (session killed server-side → reconnected without a prompt)
- [x] Completion menu at shell prompts: history, common commands and subcommands, words on screen; Tab completes, ↑↓/Enter pick, Esc closes (`termon-suggest`, migration 4)
- [x] Tab and Shift+Tab reach the shell (GPUI Kit's focus navigation took them before)
- [x] Settings → Terminal: suggestions on/off, clear command history
- [x] Shell completion engine (`termon-suggest`): Bash/Zsh tokenizer and escaping, declarative JSON specs (built-in and user), context resolver, providers (specs, commands, paths over SFTP, 16 allow-listed read-only queries, history, screen), prefix + fuzzy matching, grey inline hint, async fetching with a cache, opt-in shell integration (OSC 7/133), nested-shell guard; see docs/COMPLETION.md
- [x] Tests: 120 total; checked on Ubuntu bash (menu, Tab, history, bash's own Tab completion after Esc)
- [x] Completion learns and explains (2026-12-12): what was used before in the same place ranks first (values by their stem, `ssh` → `ssh.service`), each command of a piped line counts; completing before text after the cursor; kind icons, matched letters highlighted, `N× · 2h ago` on history, a preview line for cut-off descriptions; programs only on `PATH` rank after known ones
- [x] Long commands and risky lines (2026-12-12): completion follows a command wrapping onto more rows (soft-wrap flags, scroll-proof anchor); history lines that are hard to undo (`rm -r`, `git reset --hard`, `dd of=`, `kubectl delete`…) are marked with the reason, and Enter only types them
- [x] Fish and menu polish (2026-12-12): Fish quoting, parsing and integration hook, Fish's own autosuggestion left alone (unit-tested; no real Fish to check against); the list waits for an 80 ms pause; ⌘I / Ctrl+Space opens it (also after Esc); Settings → Menu only when asked; `--opt=` offered as used; `exclusiveOn` in specs (tar, git reset, merge/pull)
- [ ] Network-change notifications (reconnect at once when the Wi-Fi changes, not at the next ping)
- [ ] Paint-side benchmark and damage-driven shaping

## Phase 3.2: design system (done, 2026-12-11)

- [x] Colour roles, tokens and components (`theme/`): Warm Dark exact, other themes derived
- [x] New sidebar: counts, Settings at the bottom, ↑/↓ rows, compact 64px mode (automatic under 1100pt, saved toggle); since 2026-12-12 220px with 32px rows, and the storage state only in the status bar
- [x] Title-bar tabs, styled search field, cards, 8px OS tiles, the completion menu on `menu_surface`, 11px status bar
- [x] Tests: 124 total

## Phase 3.3: local-terminal feel (done, 2026-12-11)

- [x] Text through the platform input protocol: dead keys, Option characters, emoji, CJK input methods with inline composition
- [x] Option as Meta setting; blinking cursor when programs ask; focus reports (1004)
- [x] Mouse reporting for vim/tmux/htop (1000/1002/1003, SGR/UTF-8/normal); Shift still selects
- [x] ⌘-click links (OSC 8 and plain URLs; http/https/mailto only)
- [x] Right-click menu; ⌘A select all; ⌘⇧K clear
- [x] Find in terminal (⌘F)
- [x] Font family/size (⌘+ ⌘− ⌘0), scrollback length, copy on select in Settings → Terminal
- [x] Tab tooltip from the program's title; bell dot on background tabs
- [x] App icon from `assets/appicon.png`; `make bundle` builds Termon.app
- [x] Tests: 135 total (terminal +8 incl. mouse encoding, links, find; UI +3: IME, mouse reporting, find/select-all/zoom)
- [ ] Checked on the real server and with a real input method (keyboard automation only so far)

## Phase 3.4: Hosts page usability (done, 2026-12-11)

- [x] Cards and rows show the address (`user@host:port`, port only when not 22) instead of `ssh, user`; no tooltip
- [x] Connect and Edit buttons on hover or selection; a green dot marks hosts with a connected tab
- [x] Keyboard: ↓ from search into the cards, arrows move (whole rows in the grid), Enter connects or opens a group, ⌘E edits a host, Delete/⌘⌫ deletes (after confirmation), Esc returns to search; the selection scrolls into view
- [x] Groups as slim chips that wrap; empty groups dimmed; right-click for rename/delete
- [x] Tests: keyboard navigation, delete confirmation and Enter to connect; group delete via the chip's menu
- [ ] Trackpad scrolling and the look checked by the user

## Rename: Terminus → Termon (done, 2026-12-11)

- [x] Product, crates (`termon-*`), binary, bundle (`Termon.app`, `dev.termon.Termon`), env vars (`TERMON_DATA_DIR`, `TERMON_SECRET_STORE`), docs
- [x] Migration: data folder and database file moved on first start; Keychain entries moved to the new service once (tested with in-memory stores; not yet run against a real Keychain)
- [ ] The repository folder itself is still named `terminus`

Designs as built: [UI_DESIGN_SYSTEM.md](UI_DESIGN_SYSTEM.md), [SSH_ENGINE.md](SSH_ENGINE.md), [TERMINAL_ENGINE.md](TERMINAL_ENGINE.md), [SFTP.md](SFTP.md).

## Phase 5.1: SFTP (first cut, 2026-12-11)

- [x] `termon-sftp` on `russh-sftp` 4.0: listing, new folder, rename, delete (empty folders only), download and upload with progress and cancel
- [x] Safe names: server-supplied names are single checked components; downloads never replace a local file (partial file, then a free name); uploads replace only on request
- [x] Files open on the terminal tab's own connection (no second sign-in) and reopen after a reconnection
- [x] Files panel beside the terminal: ⌘⇧E, right-click menu, host menu **Open Files**; path bar, keyboard navigation, row menu, upload by picker or Finder drop, transfer list with Replace/Skip
- [x] SFTP sidebar page (⌘4): open sessions and hosts; a host opens a files-only tab with a "This Mac" pane beside the server's; dragging a file between panes uploads or downloads it; **Terminal** brings the shell back
- [x] Test server serves a folder over SFTP; tests: sftp +6, core +1, UI +5 (153 total)
- [x] Checked in the app against a real server (keyboard, read-only: browse, download, panes, terminal toggle); found and fixed the local pane overflowing, the SFTP search not taking focus, and seven icons not embedded
- [x] File manager UX: shared listing model; Name/Size/Modified columns with sorting; dot-file toggle; ⌘/⇧ multi-select, copy buttons between panes; keyboard in both panes (Tab, type-to-jump); typed paths (⌘L); Expand / Files Only to return from the terminal. Tests: 159 total
- [x] Remote editor: **Edit** / ⌘E opens a server text file in its own tab (highlighting for Bash, YAML, JSON, TOML, Markdown, Python, JavaScript); ⌘S saves through a copy swapped in with `posix-rename`, keeping permissions and owner (in place when that isn't possible); a change on the server meanwhile asks before overwriting; closing with unsaved changes asks. Tests: 164 total
- [x] Server stats bar under the terminal: CPU, disk on `/`, network in/out, from a fixed read-only `sh` loop on its own channel (Linux); Settings switch. Tests: 172 total
- [ ] Drag between panes, the editor and the stats bar tried by hand on a real server
- [ ] Folder transfers

## Phase 4: workspace (done, 2026-12-11)

- [x] Spike decided: a dedicated split tree on GPUI Kit's nestable resizable groups, not `DockArea` (its per-pane tab strips and drag model clash with the title-bar tabs). Ratios are kept as shares; groups scale them to any size
- [x] Splits share the tab's connection (`SessionGroup` in `termon-core`): no second sign-in; the connection ends with its last pane; after a drop the first pane to reconnect opens it for all, with any typed password
- [x] `⌘D` / `⌘⇧D` split, drag dividers, `⌘⌥` arrows move focus, `⌘⇧↩` zoom, `⌘⌃=` equalize, `⌘W` closes one pane; Shell menu and terminal menu items
- [x] Tabs reorder by dragging; a tab dropped on a pane's edge becomes a split there (the title bar no longer takes the press as a window move)
- [x] Layout saved (`workspace_layouts`, host ids and shares only) and restored at launch not connected; Enter or **Connect** connects the whole tab; panes of deleted hosts are dropped
- [x] One stats bar per connection in a tab
- [x] Found and fixed: a closed tab's connection could linger until its channels wound down; dropping a `Connection` now says goodbye at once
- [x] Tests: core +3 (shared connection, prompt close, layout load), storage +1, layout model +2, UI +3 (181 total)
- [ ] Tried by hand on a real server; moving one pane out to its own tab

## Phase 6: keys, snippets, monitoring (done, 2026-12-11)

- [x] Snippets: `termon-snippets` (model, validation, `{{name}}` / `{{name:default}}` placeholders); migration 6; Snippets page (⌘5) with search, sheet, scope to hosts and groups; ⌘⇧S picker and ⌘K section list the focused host's and group's snippets first; typed as a paste, Enter only with **Run immediately**; values asked for before sending; ⌘⌥⇧S sends to every pane after confirming
- [x] Monitoring: memory, load (per core), uptime, every local disk and interface, top processes added to the stats loop; bar shows CPU, memory, load, disk, in/out; clicking it opens details with five-minute graphs; host cards show a health dot (worst of CPU, memory, disk) with a summary tooltip
- [x] OpenSSH import: `~/.ssh/config` hosts (first value wins, `Host` patterns with `*`, `?`, `!`; `Match` skipped) with preview and pick; `known_hosts` keys trusted only where none is saved; read-only
- [x] Agent forwarding per host (migration 7), off by default with a warning; unasked agent channels refused
- [x] Copy a public key to a server: append to `authorized_keys` over SFTP after confirming; never rewrites, no duplicates, private permissions when created
- [x] Found and fixed: action handlers reading the workspace mid-update (deferred); a flaky SFTP UI test raced a large upload
- [x] Tests: 208 total
- [ ] The new stats loop run on a real Linux server (only `sh -n` checked; no container runtime was running)
- [ ] Snippets, monitoring popover, imports and key copy tried by hand in the app
- [ ] The multi-line-without-bracketed-paste warning has no automated test

## Phase 7: sync (done, 2026-12-11)

Decided: sync through a folder the user picks (iCloud Drive, Dropbox, Syncthing, a share), not a hosted server, so there's nothing to run and the folder's host sees only ciphertext. The transport is one module; a server can follow.

- [x] `termon-sync`: snapshots, per-record merge (newest wins, deletions as tombstones, deterministic ties), folder vault with Argon2id + XChaCha20-Poly1305, device files, removal with a new key
- [x] Migration 8: tombstones written by triggers; `sync_state`; vault key in the OS credential store
- [x] `SyncService`: turn on (start or join), sync, devices, remove a device (new passphrase), turn off; everything from other devices validated like form input; same-named groups converge
- [x] UI: Settings → Sync, dialogs, background sync (launch, every minute, **Sync now**), the status bar shows the state
- [x] Tests: sync +10 (crypto, merge, folder), storage +3, core +3 (two and three devices), UI +2 (226 total)
- [ ] Tried by hand with a real iCloud Drive / Dropbox folder on two computers
- [ ] Settings sync; a Termon sync server

## Phase 8: hardening and packaging

### Packaging (2026-12-11)

Decided: ad-hoc signed DMG for now (no Developer ID yet); Linux as .deb, AppImage and .tar.gz; CI on every push and draft releases from tags; no self-updating yet.

- [x] `make dmg` / `make dmg-universal`: Termon.app in a compressed DMG with an Applications link; checked: mounts, signature valid, both architectures in the universal binary, starts from the DMG
- [x] Linux: desktop entry, AppStream metainfo, hicolor icons; window app id `dev.termon.Termon`; `scripts/package-linux.sh` for .deb (cargo-deb), AppImage (appimagetool 1.9.0, checksum-pinned) and .tar.gz
- [x] GitHub Actions: `ci.yml` (fmt, clippy, tests on macOS and Ubuntu), `release.yml` (tag → universal DMG + Linux packages → draft release)
- [ ] Linux packages built and installed for real (no Linux machine or container was used; the first CI run will be the first build)
- [ ] CI green on GitHub. First run (2026-12-11): macOS passed; on Ubuntu fmt and clippy passed but 7 terminal UI tests failed (splits, find/zoom, snippets, stats, key copy, file editor, restored tabs). Not yet investigated
- [ ] Developer ID signing and notarization (needs an Apple Developer account)
- [ ] A `LICENSE` file (the manifests say Apache-2.0; packages should carry its text)
- [ ] Updates: a "check for updates" link, later self-updating with signed feeds

### Hardening

Not started: parser fuzzing, a security review of sync, imports and SFTP, a terminal benchmark.

## Themes: one format (2026-12-14)

- [x] Termon Dark and Termon Light are the defaults: the colours of Muxy's default themes (Apache-2.0)
- [x] One theme format, Termon's own (GPUI Kit JSON plus a `terminal` block); the Warp converter, YAML themes and Warp import are gone
- [x] The 19 Warp themes converted once into `assets/themes/extra/`; imports take `.json` theme files

## Phase 9: AI agent, Claude Code over ACP (in progress, 2026-12-12)

Plan: [AI_AGENT.md](AI_AGENT.md). Claude runs locally through `claude-agent-acp`. It works on the server only through Termon's own tools, served over ACP, which run on the tab's SSH connection and are gated by approvals.

- [x] Spike: spawn the adapter, prompt, stream updates; MCP-over-ACP tools; built-in tools off (run by hand against adapter 0.117.1 with a real Claude login)
- [x] `termon-agent` crate: adapter process, sessions, tool server, permission gate (tested against a scripted in-process ACP agent and a fake server)
- [x] Remote tools: `run_command`, `read_file`, `list_dir`, `write_file` on the tab's connection (`termon_core::ServerTools`, tested against the SSH/SFTP test server)
- [x] Agent panel (`⌘⇧I`), Zed-style: titled threads, model / effort / mode menus (incl. Bypass permissions), Ask AI in the bottom bar, fill-the-tab, chat, plan, Stop (and Esc), approval cards with diffs, ⌘Y / ⌘⌥Y / ⌘⌥Z answers, tool output in the thread (UI-tested with a scripted agent; run by hand with the real adapter, read-only)
- [ ] Settings → AI agent (adapter path, on/off), "Explain this" / "Fix this error" with the selection
- [ ] Audit log view, per-host policy, `read_screen` / `suggest_command`, SECURITY.md

## Fleet scope picker (done, 2026-12-14)

Spec: [fleet scope picker](superpowers/specs/2026-12-14-fleet-scope-picker-design.md).

- [x] `group:NAME` targets (name in any case, or id), for the scope and the agent's tools
- [x] Scope button and menu: search, Groups / Tags / Hosts with counts, All hosts; missing items struck through; arrows, Space, Escape
- [x] Nothing in scope until the user picks (no silent `all`); sending is blocked with "Choose hosts first"
- [x] The last choice is saved with each tick (`agent.fleet_scope`)

## Agent model and effort (done, 2026-12-14)

- [x] The picked model and effort are saved and applied to each new thread (tab and Fleet), model first; values no longer offered are skipped
- [x] The menus show before a session opens (last seen choices) and list each choice's description

## Fleet Bypass permissions (done, 2026-12-14)

Spec: [fleet bypass](superpowers/specs/2026-12-14-fleet-bypass-design.md).

- [x] Per-thread switch in the Fleet panel: Ask hosts run as Autonomous; Off / Read-only and the fixed rules unchanged; health checks stay read-only
- [x] Asks before turning on; ends with the session (New thread, scope or settings change, agent stopping); a session opened while on gets it
- [x] Jobs record it (`fleet_jobs.bypass`), shown in the job view and the Markdown export

## Any ACP agent (in progress, 2026-12-14)

Spec: [agent providers](superpowers/specs/2026-12-14-agent-providers-design.md). Details: [AI_AGENT.md](AI_AGENT.md#agents).

- [x] Profiles for Claude Code, Codex and Gemini CLI, and the user's own ACP agent (command, arguments, environment)
- [x] Every agent's own permission requests refused; Termon's tools over ACP, or MCP HTTP on 127.0.0.1 behind a per-session token
- [x] Termon does no sign-in and keeps no API key; an old saved key can be forgotten
- [x] Agent menu per thread and default in Settings; model and effort kept per agent; one adapter per agent
- [x] The user's own agent asks once per command and arguments, tab threads only (never Fleet)
- [x] Live test (`live_profiles.rs`) passed for Claude Code (2026-12-14, adapter 0.117.1)
- [ ] Live test for Codex and Gemini CLI; they're offered only once theirs passes

## GPUI Kit 1.0 (done, 2026-12-14)

- [x] `gpui-kit` `=0.13.0` → `=1.0.0`, which moves from `gpui-pre =0.3.16` to the official `gpui =0.3.0`. No code changes needed: Termon doesn't match `IconName` exhaustively and uses its own colour mixing, not `Colorize::mix`.
- [x] Full suite and clippy `-D warnings` green; the app opened and was looked at in a window (scratch data).

## Risks

| Risk | Mitigation |
| --- | --- |
| GPUI is pre-1.0 and re-exported by GPUI Kit; its API can change in GPUI Kit 1.x minors | Exact pins; UI integration tests on every upgrade; read each minor's "GPUI upgrade" notes; upgrade one minor at a time |
| `alacritty_terminal` is built for Alacritty's PTY event loop | Use only `Term` + `vte` processor; own the loop; record-and-replay tests |
| Terminal paint cost in GPUI | Canvas shapes one line per style run, relying on GPUI's frame-to-frame layout cache. Measured (release, 200×60): parsing 100–130 MB/s, a grid snapshot ~0.1 ms per frame. Side panels are cached views and long lists are virtualized, so they add little to a frame; damage-driven shaping is still open |
| Tokio (russh, SQLx) vs GPUI executor | Already solved: core-owned runtime, `JoinHandle` futures (tested) |
| Linux secret storage unavailable (headless, some Wayland sessions) | Prompt per use; never fall back to plaintext |
| DockArea may not fit terminal split semantics | Phase 4 spike before committing |
| Linux packaging (Wayland CSD, fonts, Vulkan) untested | Linux CI build in Phase 1 follow-up; manual X11 and Wayland runs before Phase 3 |
| Visual regressions are not automated | Adopt GPUI Kit 1.0's `driver` feature; manual review meanwhile |

## Future scope

Deferred on 2026-12-11; not scheduled.

- **Phase 5.2: tunnels.** Local and remote port forwarding per host, over the tab's existing connection, bound to `127.0.0.1` by default (SECURITY.md).
