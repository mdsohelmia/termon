# Termon

A native SSH and infrastructure workstation for macOS and Linux, written in Rust
with [GPUI](https://gpui.rs) and [GPUI Kit](https://gpui-kit.com).

![Termon: hosts](docs/screenshots/hosts.png)

### Video tour

[![Watch the 2-minute Termon tour](docs/video/termon-features.jpg)](docs/video/termon-features.mp4)

A two-minute tour with voiceover: adding a host, the terminal, the AI agent
checking a server, host levels, Fleet, SFTP, snippets, sync and performance.
The server in the video is shown under a made-up name.

## Why Termon

Termon is an AI-native SSH workstation. Claude can check, fix and change
your servers, but it never holds your credentials. Passwords, passphrases
and private keys stay in your system keychain, and Termon keeps the
connection. Claude works only through Termon's own tools, and each host's
level (Off, Read-only, Ask or Autonomous) sets what it may do there.

Termon doesn't filter command output yet: if Claude runs a command that
prints a secret stored on the server, such as `cat .env`, Claude sees it.
See [docs/AI_AGENT.md](docs/AI_AGENT.md#security-rules).

## Core features

- **AI fleet agent:** ask Claude about one server or many. Read-only checks
  run in parallel. A change to several hosts runs as a plan that Termon
  checks, starting with one canary host, checking after every step and
  rolling back on failure. Commands on the forbidden list never run, and
  every action is recorded per host.
- **Credentials stay with you:** secrets are kept in the OS keychain and
  never passed to the AI. A new server's key is shown for you to trust, and
  a changed key is blocked.
- **Offline, no account:** everything is stored on your computer. Optional
  sync goes through a folder you choose, encrypted with your passphrase.
- **Native and fast:** Rust and GPUI, drawn on the GPU, not Electron.
- **Terminal workspace:** tabs, splits, reconnection after a drop, shell
  completion, and tabs that come back at launch.
- **Files and editing:** a two-pane SFTP browser, and editing server files
  in their own tab with safe saves.
- **Snippets:** saved commands with placeholders, ready-made packs, and
  drafting with AI.
- **Server health:** CPU, memory, disk and network for each session.

## Install

On macOS, with [Homebrew](https://brew.sh):

```sh
brew install --cask mdsohelmia/termon/termon
```

Homebrew checks the download against the cask's SHA-256, then clears the
quarantine flag, so Termon opens without the "Apple could not verify" prompt.
`brew upgrade --cask termon` updates it. Packages are also attached to each
[GitHub release](https://github.com/mdsohelmia/termon/releases):

| Platform | File | Notes |
| --- | --- | --- |
| macOS 12+ (Apple silicon and Intel) | `Termon-<version>-macos-universal.dmg` | Not notarized yet: see [First open on macOS](#first-open-on-macos). |
| Debian, Ubuntu (x86_64) | `termon_<version>-1_amd64.deb` | `sudo apt install ./termon_*.deb` |
| Other Linux (x86_64) | `Termon-<version>-linux-x86_64.AppImage` | `chmod +x` it and run |
| Other Linux (x86_64) | `termon-<version>-linux-x86_64.tar.gz` | See `INSTALL.txt` inside |

Linux needs a Wayland or X11 desktop with a working Vulkan driver, and a
Secret Service keyring (GNOME Keyring, KWallet) for saved passwords and keys.
Each file has a `.sha256` beside it.

### First open on macOS

Termon isn't signed with an Apple Developer ID or notarized yet, so macOS
warns the first time you open it ("Apple could not verify Termon…"). With
Homebrew you can skip this section.

1. Open the DMG and drag **Termon** to **Applications**.
2. Open Termon once. macOS refuses; click **Done**.
3. **macOS 15 or later:** System Settings → Privacy & Security, scroll to
   Security, click **Open Anyway** next to Termon, and confirm.
   **macOS 12–14:** right-click Termon in Applications, choose **Open**, then
   **Open** again.

After that it opens normally. If macOS says the app "is damaged", or you
prefer the terminal, remove the download flag instead:

```sh
xattr -dr com.apple.quarantine /Applications/Termon.app
```

Each new version is a new app to macOS: the first time it reads a saved
password or key, the keychain asks again. Choose **Always Allow**.

### AI agent

The AI agent is off until you turn it on in Settings → AI agent. It needs
Node.js 22 or later (it starts Claude Code's adapter with `npx`) and a Claude
login or API key; see [docs/AI_AGENT.md](docs/AI_AGENT.md). Termon reads your
login shell's `PATH` to find Node.

## Screenshots

Shown with the default Termon Dark theme and example hosts.

| | |
| --- | --- |
| ![Command palette](docs/screenshots/command-palette.png) **Command palette** (`⌘K`): every command and host, with its shortcut. | ![New host](docs/screenshots/new-host.png) **New host**: OS, group, tags, port, password or key (kept in the system keychain), notes, agent forwarding. |
| ![Snippets](docs/screenshots/snippets.png) **Snippets** (`⌘5`): saved commands with tags, `{{placeholders}}` and per-host scope, plus a library of ready-made packs. | ![Fleet agent](docs/screenshots/fleet-agent.png) **Fleet agent** (`⌘6`): Claude works across a scope of servers within each host's level; jobs, reports and **Check all servers**. |
| ![Settings](docs/screenshots/settings-appearance.png) **Settings**: light, dark or system mode, 34 bundled themes, theme import, terminal font and size. | ![AI agent settings](docs/screenshots/settings-agent.png) **AI agent**: Claude Code, or your own ACP agent for tab threads. Termon does no sign-in and keeps no API key. |

## Status

Phases 1–4, 6 and 7 are done; Phase 5 (SFTP) and Phase 9 (AI agent) are in
progress. See [docs/ROADMAP.md](docs/ROADMAP.md).

<details>
<summary>What works today, and what doesn't yet</summary>

| Works today | Not yet |
| --- | --- |
| SSH sessions in title-bar tabs: double-click a host, use its menu, or pick it in ⌘K. A new server's key question is keyboard-ready: Enter or Esc cancels, Tab then Enter trusts. Tabs share the bar's width (scrolling when there are many) and close with a middle click | |
| Sidebar: drag its edge to resize it (the width is remembered), or collapse it to an icon rail | |
| Splits: `⌘D` / `⌘⇧D` open another shell on the same connection beside or below; drag dividers to resize; `⌘⌥` arrows move between panes; `⌘⇧↩` zooms one; drag a tab onto a pane's edge to make it a split, or along the title bar to reorder | Moving one pane out to its own tab |
| Tabs and splits come back at launch; a tab connects when it's shown (the front tab at once, the others when you switch to them) | Restoring editor tabs |
| Host-key verification: fingerprint prompt for new servers, changed keys blocked | |
| Import from OpenSSH (**New host** menu or ⌘K): pick hosts from `~/.ssh/config`, and trust their keys from `known_hosts`; read-only, and a key already saved is never replaced | `Match` blocks, `ProxyJump`, hashed `known_hosts` entries |
| Sign in with a saved password or key, the SSH agent, or keyboard-interactive prompts | Folder transfers (Phase 5); tunnels (future scope) |
| Terminal: 256/true colour, Unicode, input methods, mouse reporting, ⌘-click links, find, selection and copy/paste, scrollback, resize | Kitty keyboard protocol |
| Files panel (SFTP) beside the terminal, on the tab's own connection: browse, upload (button or drop from the Finder), download, new folder, rename, delete | |
| SFTP page (`⌘4`): pick an open session or a host to see only its files, this Mac beside the server; sortable Name/Size/Modified columns, dot-file toggle (`⌘⇧.`), multi-select, keyboard in both panes (Tab switches), type a path (`⌘L`); copy by dragging, Enter or the `→`/`←` buttons | Folder transfers; dragging rows out to the Finder |
| Edit a server text file in its own tab (`⌘E` or **Edit**): highlighting for Bash, YAML, JSON, TOML, Markdown, Python, JavaScript; `⌘S` saves by swapping in a new copy that keeps permissions and owner; a change made on the server meanwhile is never overwritten without asking | Find and replace across files; files over 2 MB |
| Dropped connections reconnect in the background; the tab and scrollback stay, nothing typed is replayed | |
| Shell completion for Bash, Zsh and Fish: commands, subcommands, options, paths, git branches, containers, systemd units and more from the server; fuzzy matching, a grey inline hint (→), history; your own JSON specs ([docs/COMPLETION.md](docs/COMPLETION.md)). Optional shell integration (OSC 7/133) | Fish checked against a real Fish shell (unit-tested so far) |
| Host OS detected on first connect and shown as its logo | |
| Snippets (`⌘5`): saved commands with `{{placeholders}}` (`{{name:default}}`; spaces inside like `{{ host }}` are fine, and the form says what a command will ask for, or what's wrong, as you type), a library of ready-made packs added in one click (system, systemd, Docker, Compose, Kubernetes, nginx, install scripts, Go, Rust, network, Git, databases), and Draft with AI, tags, and per-host or per-group scope listed first; `⌘⇧S` types one at the prompt (or runs it, if set to), `⌘⌥⇧S` sends it to every pane of the tab after asking | Snippet sync |
| Status bar under the terminal: CPU, memory, load, disk use on `/`, network in/out per second; click it for uptime, five-minute graphs, every local disk and interface, and the busiest processes. Host cards show a health dot while connected (Linux servers; Settings → Terminal turns it off) | macOS/BSD servers; alerts |
| Hosts: add, edit, duplicate, favorite, delete; groups, tags, search (`tag:prod`); Enter in the search connects to the first match, or adds a typed `user@host` | |
| Sync (Settings → Sync): hosts, groups, tags, snippets and trusted host keys through a folder you pick (iCloud Drive, Dropbox, Syncthing…), encrypted with your passphrase before they leave the computer; devices listed and removable | Settings sync; a Termon sync server |
| Keys: import or generate Ed25519, all secrets in the OS keychain; **Copy Public Key to Server…** appends one to the server's `authorized_keys` after asking | Linux in-window menu bar |
| Fleet agent (`⌘6`, off until AI agent is on): ask Claude about the servers you pick (groups, tags or single hosts; none until you choose); it runs read-only checks on many hosts in parallel, changes one host at a time under that host's level (Off, Read-only, Ask, Autonomous, set per host or tag in Settings → AI agent), and changes several only through a plan Termon checks and runs: canary first, a read-only check after every step, rollback and stop on failure. Forbidden commands never run; **Stop all** cancels. Each thread is kept as a job with a per-host audit; **Write report** saves Claude's report with it, and **Check all servers** asks Claude for a read-only health check of the scope, saved as a report. [Details](docs/AI_AGENT.md#fleet-agent) | Plans not yet run against real servers (tests only); Kubernetes |
| Agent forwarding per host (host sheet → Advanced; off by default, with a warning) | |
| Light/dark/system theme; Termon Dark and Light by default (colours from Muxy's default themes), 34 bundled themes, import of Termon theme files (`.json`, see `assets/themes/README.md`) | Warp and other theme formats |
| SQLite persistence (WAL, private file permissions); native macOS menus | |

</details>

## Keyboard

| Shortcut (macOS / Linux) | Command |
| --- | --- |
| `⌘N` / `Ctrl+N` | New host… |
| `⌘⇧N` / `Ctrl+Shift+N` | New group… |
| `⌘K` / `Ctrl+K` (`Ctrl+Shift+P` in a terminal) | Command palette (every command and host) |
| `⌘F` / `Ctrl+F` | Search hosts |
| `⌘⇧L` / `Ctrl+Shift+L` | Toggle light/dark theme |
| `⌘1` `⌘2` `⌘3` `⌘4` `⌘5` `⌘6` | Hosts, Favorites, Keys, SFTP, Snippets, Fleet |
| `⌘⇧S` / `Ctrl+Shift+S` | Run a snippet in the focused pane |
| `⌘⌥⇧S` / `Ctrl+Alt+Shift+S` | Run a snippet in every pane of the tab |
| `⌘,` / `Ctrl+,` | Settings |
| `⌘W` / `Ctrl+Shift+W` | Close the focused pane (the tab with its last pane) or editor tab |
| `⌘D` / `Ctrl+Shift+D` | Split right: a new shell on the same server |
| `⌘⇧D` / `Ctrl+Alt+Shift+D` | Split down |
| `⌘⌥←→↑↓` / `Ctrl+Alt+Shift+arrows` | Move to the pane on that side |
| `⌘⇧↩` / `Ctrl+Shift+Enter` | Zoom the focused pane, or bring the others back |
| `⌘⌃=` / `Ctrl+Alt+Shift+=` | Equalize panes |
| `⌘⇧]` `⌘⇧[` / `Ctrl+PgDn` `Ctrl+PgUp` | Next / previous tab |
| `⌘C` `⌘V` / `Ctrl+Shift+C` `Ctrl+Shift+V` | Copy / paste in the terminal |
| `⌘⇧E` / `Ctrl+Shift+E` | Show or hide the Files panel |
| `⌘⇧I` / `Ctrl+Shift+I` | Show or hide Ask AI (the agent panel) |
| `⌘E` / `Ctrl+E` (Files) | Edit the selected server file in a tab |
| `⌘S` / `Ctrl+S` (editor) | Save the file to the server |
| `⌘Q` / `Ctrl+Q` | Quit |

## Build from source

```sh
cargo run
```

Use a throwaway data folder while developing:

```sh
TERMON_DATA_DIR=/tmp/termon-dev cargo run
```

## Documentation

- [ARCHITECTURE.md](ARCHITECTURE.md): crates, boundaries, data flow
- [DEVELOPMENT.md](DEVELOPMENT.md): toolchain, commands, testing
- [SECURITY.md](SECURITY.md): threat model and current guarantees
- [docs/UI_DESIGN_SYSTEM.md](docs/UI_DESIGN_SYSTEM.md): GPUI Kit usage rules
- [docs/SSH_ENGINE.md](docs/SSH_ENGINE.md), [docs/TERMINAL_ENGINE.md](docs/TERMINAL_ENGINE.md), [docs/SFTP.md](docs/SFTP.md), [docs/SYNC.md](docs/SYNC.md): SSH, terminal, file-transfer and sync engines as built
- [docs/ROADMAP.md](docs/ROADMAP.md): phases, checklist, risks
- [docs/AI_AGENT.md](docs/AI_AGENT.md): Claude Code as an agent over ACP: the Ask AI panel, the fleet agent and its security rules

## License

Apache-2.0. Bundled themes in `assets/themes` come from the GPUI Kit repository
(Apache-2.0, see `assets/themes/LICENSE-gpui-kit-themes`); icons are Lucide (ISC).
