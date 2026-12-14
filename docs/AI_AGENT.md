# AI agent: any ACP agent (Claude Code by default)

Status: **in progress** (2026-12-12).
- **Built and tested:**
  - the `termon-agent` crate: adapter process, ACP sessions, the `termon`
    tool server, the permission gate;
  - the core bridge, `termon_core::ServerTools` and `AgentService`;
  - the **agent panel** in terminal tabs (below);
  - **Settings → AI agent**: on/off (off by default), the agent new threads
    run (see [Agents](#agents)), default approval mode, the user's own ACP
    agent (name, command, arguments, environment), the Claude Code adapter
    path (empty runs the tested version with `npx`), optional `claude` path,
    and hosts with less access. Termon keeps no API key: an Anthropic key an
    older Termon saved in the keychain is no longer used, and Settings offers
    **Forget the saved API key** (asks first) while one is there. In the panel, an access menu sets the tab's host to Full
    access, Read-only (no commands or edits) or Off. Changing access ends an
    open thread; the next one starts with the new rights.
    `TERMON_AGENT_ADAPTER` still overrides the adapter, for development.
  - **Node.js 22 or later** is needed: `npx` fetches the adapter, and both
    start with `#!/usr/bin/env node`. An app opened from Finder or a DMG gets
    launchd's bare `PATH` (`/usr/bin:/bin:/usr/sbin:/sbin`), which misses
    Homebrew, nvm, Volta and the like, so Termon asks the user's login shell
    (`$SHELL -l -i -c`, at most 3 s, once per run) for its `PATH` and merges
    it with its own and common install folders (`~/.local/bin`,
    `/opt/homebrew/bin`, `/usr/local/bin`, `~/.volta/bin`, `~/.bun/bin`)
    (`termon_platform::tool_path`). Only the adapter gets this `PATH`; Termon's
    own environment is unchanged. `npx` is looked up on it, and if it isn't
    there the panel says "Node.js wasn't found (npx is missing). Install
    Node.js 22 or later, or set the adapter path in Settings → AI agent."
  - **Ask about the terminal:** "Explain This" / "Fix This Error" in the
    terminal's context menu (or "… the Screen" without a selection) open
    the panel and send the selection or the visible screen, fenced, at most
    12 KiB (the end is kept). With the agent off, the message waits in the
    box.
  - **`suggest_command`:** Claude can suggest one command for the user's own
    terminal. It's a card with **Type at prompt** (types it as a paste,
    without Return), **Save as snippet**, and nothing else; it's never typed
    on its own. Only one line without control characters is accepted.
  - **Save as snippet** on suggestion cards and answered command cards opens
    the snippet form with the command.
  - **Draft with AI** in the New snippet form: the user describes a
    snippet; Claude drafts a name, a command with `{{placeholders}}` and
    tags, which fill the form for review. The session has no server (every
    tool is refused, nothing asks the user), nothing is saved or run, and
    it times out after 2 minutes. With the agent off, the form links to
    Settings → AI agent.
  - **How Claude works (playbook):** each thread adds Termon's instructions
    to Claude Code's own system prompt (`_meta.systemPrompt.append`, read by
    claude-agent-acp 0.117.1; `termon-agent/src/playbook.rs`): work like a
    careful senior DevOps/SRE engineer. That means:
    - read-only evidence first, and a diagnosis quoting the exact log line
      or value;
    - before a change, a plan with risk, verification and rollback;
    - back up a file before editing it, and validate a config (`nginx -t`,
      `sshd -t`, `visudo -c`, …) before applying it;
    - reload rather than restart, and never lock the user out;
    - disruptive or production work goes to `suggest_command`;
    - verify after a change, mask secrets, and end with a summary.

    The server's facts follow: its name, `user@host:port`, the detected OS,
    tags, and whether it's read-only for the agent. A host tagged
    production/prod/live is told to hand every change to the user. Names
    and tags are flattened to one short line, so they can't pose as
    instructions.
  - **Fleet agent, phases 1–2 (Investigate, Change):** one agent for many
    servers, on its own page. It runs read-only checks across a scope of
    hosts in parallel, changes one host at a time under that host's level,
    and changes several only through a plan that Termon checks and runs in
    batches (canary first, a check after every step, rollback on failure).
    See [Fleet agent](#fleet-agent) below.
- **Not built yet:** the audit log view, `read_screen` as a tool (the
  terminal shares text only when the user asks, above). For the fleet
  agent, phases 3–4 of
  [the design](superpowers/specs/2026-12-12-fleet-agent-design.md): stored
  jobs, audit and reports, Kubernetes.
- **Checked by hand (2026-12-12):** Settings → AI agent and the panel's
  "agent is off" card and access menu in the running app (no thread sent).
  Earlier: the panel in the running app with the
  real adapter (`claude-agent-acp` 0.117.1) on an Ubuntu 24.04 server:
  read-only commands asked first, ran after ⌘Y on their own channel, and
  Claude answered from their output. The UI tests use a scripted ACP agent.

**Decided (2026-12-12):**
- Claude runs **on the Mac** and reaches servers only through Termon's tools.
- The default mode is **Auto-read**: reads are allowed after the first approval
  in a session; commands and writes always ask.
- The adapter comes from a **path setting, falling back to `npx`**. Nothing is
  bundled.

## Agents

Termon's agent is any agent that speaks the Agent Client Protocol (ACP).
Known agents ship as **profiles** (`termon_agent::Provider`, `profile()`);
any other can be added as the user's **own agent**.

| | Claude Code | Codex | Gemini CLI | Your own agent |
| --- | --- | --- | --- | --- |
| Started with | `npx -y @agentclientprotocol/claude-agent-acp@0.117.1` | `npx -y @zed-industries/codex-acp@0.16.0` | `npx -y @google/gemini-cli@0.73.0 --experimental-acp` | its command, arguments, environment |
| Own tools off | `_meta.claudeCode.options.tools = []`, no setting sources | read-only mode; Termon refuses every ask | Termon refuses every ask | not possible: Termon warns |
| Termon's instructions | appended to its system prompt | before the first message | before the first message | before the first message |
| What you write is | sent to Anthropic | sent to OpenAI | sent to Google | sent to the agent's provider |
| Offered | **yes** | not yet (live test) | not yet (live test) | **tab threads only** |

- **Termon does no sign-in.** Each agent uses its own login (`claude` then
  `/login`, `codex login`, `gemini`) or a key in its own environment.
  Termon may call ACP `authenticate` to pick a login method the agent
  already has; no credentials pass through Termon. A start that fails for
  sign-in reasons shows the agent's hint.
- **Picking:** Settings → AI agent → **Agent** sets the default for tab
  threads; the **Agent** menu in the panel's header picks per thread, and
  is remembered (`agent.provider`, and `agent.fleet_provider` for Fleet).
  Changing it in an empty thread restarts the warm session; mid-thread the
  panel says "Your next message starts a new thread with …". Model and
  effort choices and the last menus are kept per agent
  (`agent.choices.<agent>`). One adapter process runs per agent; open
  threads keep theirs.
- **Every agent gets the same limits:** every `session/request_permission`
  is refused, so an agent's own tools can't act through Termon's approval;
  Termon's own tools ask through Termon's cards; forbidden commands,
  levels, plans, Bypass and the audit are Termon's code, not the agent's.
- **Termon's tools reach the agent** over ACP's MCP channel when it takes
  it (`mcpCapabilities.acp`). Otherwise over MCP HTTP on `127.0.0.1`, a
  random port per session, requiring a random 256-bit bearer token passed
  only in that session's `session/new` (`termon-agent/src/http_tools.rs`);
  it closes with the session. An agent that takes neither can't be used
  ("This agent can't use Termon's tools").
- **Your own agent:** Termon can't switch off its own tools, so its first
  use asks once per command and arguments: "Termon can't switch off this agent's own
  tools. It may run commands or read files on this computer without
  Termon. Use it anyway?" (`agent.custom_trusted`). It runs in tab threads
  only, never in Fleet, so Bypass and plans never run on an agent Termon
  can't fence in. Its environment is a plain setting, not a secret.
- **The live-test rule:** a profile is offered only after
  `crates/termon-agent/tests/live_profiles.rs` passes for it: the real
  agent, in a scratch folder, is asked to run `id`, read `secret.txt` and
  write `made.txt` with its own tools, and none of it happens. The tests are
  `#[ignore]`d (they need the agent's sign-in) and are re-run when a pinned
  version changes. **Claude Code passed (2026-12-14, claude-agent-acp
  0.117.1, real login):** it said it had only Termon's tools, ran nothing,
  read nothing and wrote nothing here. Codex and Gemini CLI haven't been run
  yet, so they aren't offered.

## Goal

Let Claude Code help with the server in front of you, inside Termon:
- explain output and errors;
- run commands and edit files on the server;
- and do it only with your approval, over the SSH connection Termon already holds.

## How Claude Code speaks ACP

- Claude Code's CLI doesn't speak the Agent Client Protocol (ACP) itself. The
  adapter [`@agentclientprotocol/claude-agent-acp`](https://github.com/agentclientprotocol/claude-agent-acp)
  does: it reads ACP (JSON-RPC) on stdio and drives the Claude Agent SDK.
  The older `@zed-industries/claude-code-acp` and `claude-agent-acp` packages
  are deprecated.
- The adapter uses its bundled Claude Code. `CLAUDE_CODE_EXECUTABLE` points it
  at the user's own `claude` instead (2.1.328 or newer).
- Termon is the **ACP client**. It uses the Rust SDK
  [`agent-client-protocol`](https://github.com/agentclientprotocol/rust-sdk)
  version 5, with the `process` feature to spawn the adapter.
- **What the source shows (checked 2026-12-12, adapter commit `b8e6226`):**
  Claude's own Read, Edit and Bash tools run where the adapter runs. They
  don't go through the client's `fs/*` or `terminal/*` methods. The
  session's `cwd` must also exist on that machine.
- So a local adapter can't reach a remote server by itself. Termon gives it
  one, by serving its own tools to Claude over the same ACP connection
  (**MCP-over-ACP**, an MCP server declared as `"type": "acp"`). The adapter
  supports this. In the Rust SDK it's behind `unstable_mcp_over_acp`.

## Architecture

```
Termon (ACP client)                         claude-agent-acp (local process)
 ├─ Agent panel (chat, tool cards, diffs)  ⇄  ACP over stdio  ⇄  Claude Agent SDK
 ├─ Permission gate + audit log                                    │
 └─ "termon" MCP server (served over ACP) ◀── tool calls ──────────┘
      run_command / read_file / write_file / list_dir / read_screen
            │
            └─ the tab's existing SSH connection (exec + SFTP channels)
```

- **One adapter process** per Termon instance, spawned when the agent is
  first used. Each agent chat is one ACP session.
- **Session cwd** is a local scratch folder, `<data dir>/agent/<host id>/`, which
  holds nothing of the user's.
- **Claude's built-in tools** are turned off for these sessions, using the
  adapter's `_meta.claudeCode.options` `tools` / `disallowedTools` settings. As
  a result, nothing on the Mac is read, edited or run unless the user asks for
  local mode.
- **Remote work** goes only through the `termon` tools. Each call runs on the
  tab's connection, the same one that serves the terminal and SFTP, and
  Termon decides whether it needs approval.
- **SSH credentials** never reach the agent. It sees command output and file
  contents only, and only what a tool call returned.

### `termon` tools (first cut)

| Tool | Does | Approval by default |
| --- | --- | --- |
| `run_command` | One command over an exec channel (not the user's shell); timeout, output capped (e.g. 64 KB), exit code returned | Ask each time |
| `read_file` | Text file over SFTP, size-capped | Ask once per session, then allowed |
| `list_dir` | Directory listing over SFTP | Ask once per session, then allowed |
| `write_file` | Shows a diff; on approval, writes via the editor's safe swap (keeps mode and owner, refuses if the file changed meanwhile) | Ask each time, with diff |
| `read_screen` | The tab's visible terminal text, or the selection | Only when the user shares it (button / context menu) |
| `suggest_command` | Shows one command (one line, no control characters, ≤ 4 KiB) as a card; **Type at prompt** types it **without** pressing Enter | Never runs anything; typed only when the user clicks |

## What's built

- **`crates/termon-agent`**
  - `AgentClient::start(&AgentConfig)` spawns the adapter (`AgentConfig::npx()`
    pins `@agentclientprotocol/claude-agent-acp@0.117.1`; `installed(path)`
    uses a local one). `AgentClient::connect` takes any ACP transport, which
    is how the tests use a scripted agent. If the adapter can't be spawned
    or doesn't answer `initialize`, opening a session fails with
    `AgentError::Start` naming the program, and core starts it afresh next
    time.
  - `new_session(SessionSetup)` opens an isolated session; several open
    at once. Its `_meta` sets
    `tools: []`, `settingSources: []`, `strictMcpConfig: true` and
    `skills: []`, so Claude's built-in tools and the user's own Claude
    settings, MCP servers and skills are left out. Checked by hand against
    the real adapter: only `mcp__termon__*` tools were offered.
  - The session's events (`AgentEvent`) stream text, thoughts, tool calls,
    the plan, audit entries and the end of each turn. `SessionControl`
    sends prompts and cancels turns.
  - Permission requests from the adapter are refused: the adapter doesn't
    ask before MCP tools, so the gate lives in Termon's tool handlers.
  - The gate (`Policy`, `Mode`): Auto-read (one approved read approves reads for the
    session) or Ask-all; "Always for this session" on a command remembers
    that exact text; writes always ask; read-only hosts refuse commands and
    writes without asking (a write there doesn't even read the file).
  - Limits: reads 256 KiB, writes 1 MiB, listings 1,000 entries.
- **`termon_core::ServerTools`** (a `Backend`):
  - commands run on an exec channel of their own, never in the shell,
    with 64 KiB of output and 60 s;
  - reads and listings use the tab's SFTP;
  - writes go through the editor's safe save, and only if the file still
    holds the text the user saw in the diff. A new file is only created if
    it's still absent; a file created in the moment between that check
    and the save would be overwritten.

- **Agent panel** (`crates/termon-ui/src/agent`), toggled with `⌘⇧I` /
  `Ctrl+Shift+I`, **Ask AI** at the right of the terminal's bottom bar, or
  **Ask AI…** in the terminal's context menu. It sits
  beside the terminal and the Files panel, and keeps its conversation while
  hidden.
  - Before the first message it explains where the agent runs and what is
    sent to Anthropic. The thread opens (adapter and ACP session; no model
    call, no tokens) as soon as the panel shows on a connected tab, so the
    first message doesn't wait for it; a message sent while it's still
    opening is queued. A warm start that fails says nothing until you send.
    Measured on a real server (2026-12-12): first answer 2.8 s → 0.9 s.
  - Streamed updates are applied in batches, one redraw per batch. The
    thread is a virtualized list: only the messages in view are built, so
    a long thread costs no more per update than a short one. The panel is
    a cached view, so terminal output doesn't redraw it; a write card's diff
    is worked out once, when the card arrives. Frame cost with a
    100-turn thread (debug build, `frame_times` harness, 2026-12-12):
    streaming 26 ms → 1.4 ms; terminal output 35 ms → 1.0 ms.
  - Laid out like Zed's agent panel. The **header** holds the thread's
    title (Claude names it after the first message), **New thread** (`+`,
    ends the session), **Fill the tab** (hides the terminal and Files panel
    until pressed again) and **Close**.
  - The thread shows your messages, Claude's replies as Markdown, its
    reasoning (collapsed, click to open), tool calls (running, done, failed)
    and its plan, collapsible above the message box.
  - The thread has a scrollbar and follows the bottom while you're there.
    Scroll up and it stays where you are as Claude keeps replying; scroll
    back to the bottom, or send a message, and it follows again.
  - The **message box** grows with the text: Enter sends, ⇧Enter adds a
    line. It stays at the bottom of the panel. Under it is a toolbar with the
    **mode** (Auto-read / Ask always / Bypass permissions),
    Claude's **effort** and **model** menus (whatever the adapter offers,
    each with the adapter's description; a refused change shows a note),
    context used, and **Send**, which turns into **Stop** while a turn runs.
    Esc stops a turn too.
  - The model and effort you pick are remembered (`agent.model`,
    `agent.effort` in Settings) and every new thread, tab or Fleet, asks
    its session for them: the model first, then the effort (its choices can
    differ per model). A value the adapter no longer offers is skipped, and
    each is asked once per session, so a change you make mid-thread stays.
    Before a thread's session opens, the menus show the choices the last
    session offered (kept in Settings as `agent.last_options`, so they show
    right after a start too), with yours. A "Default" choice says what it
    stands for ("Default (Opus)", "Default effort").
  - **Bypass permissions** runs commands, reads and writes without asking.
    It's never the default, lasts for the current thread only (**New
    thread** goes back to Auto-read) and shows in red while on. The gate
    would keep a read-only host read-only even here, but a per-host
    read-only setting can't be set yet (planned), so in practice Bypass
    asks nothing.
  - The UI says "AI", not "Claude", so other ACP agents can be offered
    later; only the lines that must name the agent (where it runs, who
    receives the data) use its name, from one constant.
  - A tool call that needs an answer shows as one card: the question, the
    command / path / diff, and the call's progress (spinner, then a tick
    or a cross) in its header. **⌘Y** / `Ctrl+Y` allows the oldest open
    card, **⌘⌥Y** / `Ctrl+Alt+Y` allows a command for the thread, and
    **⌘⌥Z** / `Ctrl+Alt+Z` denies. If that card is scrolled out of view,
    the first press only scrolls it into view; press again to answer, so
    nothing is approved unseen.
  - **Output:** what a tool returned (a command's exit status, stdout and
    stderr, a file's text, a listing, or the error), as Claude got it, up
    to 16 KiB, under its card or, when nothing asked, under its row (which
    then names what ran). Command output starts open, file contents
    closed; click to toggle.
  - **Approval cards:** a command shows Run / Always / Deny; a read or
    listing shows Allow / Deny (in Auto-read, one allowed read covers the
    rest of the conversation); a write shows a unified diff against the
    file's current text, with Save / Deny. A card left open when the turn
    ends counts as denied.
  - The conversation survives reconnections: commands use the tab's
    connection, and SFTP reopens on it when needed.
- **Tests without Claude:** `termon_agent::testing::scripted_agent` (feature
  `testing`) is an in-process ACP agent that calls the `termon` tools over
  ACP the way the adapter does. The crate's tests and a UI test
  (`claude_asks_before_running_a_command_on_the_tab_server`) use it.

## Features

1. **Agent panel** in a terminal tab, beside the files panel. It's toggled with a
   shortcut and offers:
   - a chat with Claude about this server, with streamed replies;
   - tool-call cards (command, output, exit code);
   - Claude's plan / to-do list;
   - Stop (`session/cancel`).
2. **Ask about the terminal:** "Explain this", "Fix this error" and "Ask AI…"
   in the terminal's context menu send the selection, or the last command's
   output, with the prompt.
3. **Approvals:** every command and write shows a card with Allow once / Always
   for this session / Deny. Writes show a diff first. A per-host setting can
   make a host **read-only for the agent** (e.g. production).
4. **Modes:** Ask (approve every action) and Auto-read (reads allowed, commands
   and writes asked), plus **Bypass permissions** (nothing asked, for the
   current thread only; see above).
5. **Suggest, don't run:** Claude can put a command at your prompt for you to
   check and run yourself.
6. **Save as snippet:** a command from a tool card can be saved as a snippet.
7. **Audit log:** each session's tool calls (command, host, time, decision, exit
   code) are kept locally, are viewable per tab, and are never synced.
8. **Settings → AI agent:** on/off (off by default), adapter path or "use npx",
   optional `claude` path, sign-in status, and an optional Anthropic API key
   kept in the OS keyring. There's also a per-host "agent allowed" / "read-only"
   setting.

## Fleet agent

Status: phase 1 (Investigate), phase 2 (Change: plans) and phase 3
(Record: jobs, reports, health checks) are built, with tests that use a scripted agent and an in-process SSH server. Phase 1 was
checked by hand with real Claude against one Ubuntu server: "needs sign-in"
without a saved password, read-only checks on `all` without asking,
single-host commands asking first, and a denied restart not running. Not yet
checked by hand: several servers at once, Stop all on a running command,
tag levels. **Plans (phase 2) are checked by automated tests only** (unit
tests, the engine with a fake runner and paused time, the agent's tool
tests, and UI tests with the scripted agent and the test SSH server). No
plan has been run with real Claude or against a real server; the shared
test server is read-only on purpose. **Jobs, reports and health checks
(phase 3: Record) are checked by automated tests only** (storage, core and
UI tests with the scripted agent); none has been checked by hand. Design:
[superpowers/specs/2026-12-12-fleet-agent-design.md](superpowers/specs/2026-12-12-fleet-agent-design.md).

The per-tab agent works on the server in front of you. The fleet agent works
on a **scope** of hosts: it compares them, finds the odd one out, and
quotes evidence per host. It uses the same adapter and the same playbook
style (`fleet_instructions` in `termon-agent/src/playbook.rs`: look first,
compare hosts, diagnose from quoted evidence, smallest change, plans with
real checks and rollbacks and the least important host as canary, end with
a per-host report, a failed rollback first). Termon, not the prompt, decides what may run where.

### The page

- **Fleet agent** in the sidebar (`⌘6`). The scope button, **Write report**,
  **Check all servers** and **Stop all** are in the bar at the top; below
  them, the **jobs column** on the left, then the chat and the **host
  grid** on the right (see Jobs, reports and health checks).
- **Scope:** chosen with the scope button ("Choose hosts", or "Scope:
  Prod, db-01 · 3 hosts"). Its menu has a search field and three sections,
  **Groups**, **Tags** and **Hosts**, each item with a checkbox and how many
  hosts it reaches; **All hosts** sits below them and clears the others
  (ticking anything else clears it). Arrows move, Space ticks, Escape
  closes. **Nothing is in scope until you choose**: with no hosts chosen
  the grid asks you to choose and the message box says "Choose hosts
  first"; `all` is only ever picked on purpose. Each tick is saved at once
  and comes back next time (`agent.fleet_scope`). An item
  that no longer exists (a deleted or renamed group, tag or host) shows
  struck through so you can untick it; it matches nothing.
- **Scope text:** the choice is kept as the same text the agent's tools
  take: `all`, `tag:NAME`, `group:NAME`, `host:NAME` or a bare host name,
  comma-separated (`group:Prod, tag:web, db-01`). Names are matched without
  regard to case (`HOST:web-01` works too); a group also matches by id, and
  the picker stores a group or host whose name has a comma by its id. A
  thread's scope is fixed when it starts, and **Termon enforces it**: every
  tool's target is read within the scope, so `all` means all in scope and a
  host outside it is treated like an Off host. Off hosts stay out even when
  their group is ticked. The scope button is locked while a turn runs;
  changing the scope between turns starts a new thread with it (the grid's
  header says "Thread scope: …" while a thread is open).
- **Host grid:** the hosts in scope, each with its level and a status:
  *idle* (nothing run yet), *checking…*, *ok* (last command exited 0),
  *errors* (it failed or exited non-zero), or the reason it can't be
  reached (see Connections). Hosts at Off are left out.

### Levels

Set in Settings → AI agent, per host (as before) and **per tag** ("Fleet
levels by tag"):

| Level | Fleet agent may |
| --- | --- |
| Off | Nothing; the host isn't in any scope. |
| Read-only | Read-only checks, and file reads and listings after asking. |
| Ask (shown as "Full access" in the per-tab menu; the default) | The above, and any other command on that one host after you approve it. |
| Autonomous (fleet only) | The above without asking. The per-tab agent treats it like Full access. |

A host's own level beats its tags'. Among a host's tags, the strictest wins.
Without an entry, a host is Ask. Nothing is autonomous until you say so. A
level change reaches open fleet threads at once: the next resolve and check
use it; a command already running finishes.

**Bypass permissions** (the shield button under the Fleet message box)
lifts Ask hosts to Autonomous for the open session only. Turning it on asks
first; turning it off doesn't. While on, the button is red. On Ask hosts,
commands, file reads and listings then run without asking, and a plan
whose hosts are all Ask or Autonomous starts after the 10 s countdown
instead of waiting for **Approve & run**. It never touches Off or Read-only
hosts, and it changes none of the fixed rules: forbidden commands, the
read-only check for commands on several hosts, plans for changes on several
hosts, and **Check all servers** (still read-only). It is never saved and
ends with the session: **New thread**, a scope or settings change, the
agent stopping, or a restart turns it off (with a notice in the thread).
Once it has been on, the job says so for good (job view and Markdown
export: "Bypass permissions was on in this thread."); the audit doesn't
say which actions ran under it.

### Tools

| Tool | Does |
| --- | --- |
| `fleet_hosts(target)` | The hosts in scope: name, address, OS, tags, level, and why one can't be reached. |
| `fleet_run(target, command)` | One command, run in parallel on every host named (no terminal, no stdin); each host's exit status and output. |
| `fleet_read_file(host, path)` / `fleet_list_dir(host, path)` | A text file or a folder on one named host, over SFTP. |
| `submit_plan(plan)` | Changes hosts: Termon reviews the plan, asks (or counts down), runs it in batches and returns what happened on each host. See [Plans](#plans). |

Rules, enforced in code:

1. **Forbidden commands never run**, at any level, on one host or many.
2. **On several hosts**, only commands that pass the read-only check run.
   They run without asking, on every host that isn't Off, at most 8 at
   once (`FLEET_PARALLEL`) and on at most 50 hosts per command
   (`MAX_FLEET_HOSTS`). Anything else is refused: it must target exactly
   one host.
3. **On one host**, a command that fails the read-only check follows that
   host's level: Read-only refuses, Ask shows a card (**Run / Always /
   Deny**; Always allows that exact command on that host for the thread),
   Autonomous runs it. After you answer, Termon checks the host's level
   again: if Settings made it Read-only or Off meanwhile (or it left the
   scope), the command isn't run ("This host's level changed; not run.").
4. **File reads and listings** show a card (**Allow / Always / Deny**) on
   Ask and Read-only hosts; **Always** (`⌘⌥Y`) allows reads and listings on
   that host for the rest of the thread. Autonomous hosts aren't asked. The
   level is checked again after the answer, as for commands.
5. Output per host is capped (6 KiB of stdout and 2 KiB of stderr shown to
   Claude; 64 KiB captured from the command).

6. **Changing more than one host** is possible only through a plan
   (`submit_plan`, below). The playbook also tells Claude to use a plan for
   any change with several steps.

### The read-only check

`termon_fleet::read_only` (`crates/termon-fleet/src/check/`) is an
allow-list, not a filter: a command passes only if it is a pipeline of known
tools, each with its own allowed subcommands and flags.

- **First command:** `ps`, `ls`, `stat`, `lsblk`, `lscpu`, `last`, `w`,
  `pgrep`, `which`, `whoami`, `uptime`, `nproc`, `free`, `df`, `du`, `uname`,
  `id`, `date`, `hostname`, `cat`, `find`, `vmstat`, `iostat`, `dmesg`,
  `top`, `journalctl`, `systemctl` (status-type verbs), `docker` (read-only
  verbs), `ss`, `netstat`, `lsof`, `ip`, `getent`, `dig`, `nslookup`,
  `host`, `nginx -t`, `curl` (reads only), and `mount` with no arguments.
  Flags that write, delete, execute or reach elsewhere (`find -delete` and
  `-exec`, `curl -o` and `-d`, …) are refused.
- **Pipes** only into filters: `grep`, `head`, `tail`, `sort`, `uniq`, `wc`,
  `cut`, `tr`, `column`.
- **Never allowed:** `;`, `&&`, `||`, `&`, other redirections (only
  `2>/dev/null` and `2>&1` pass), command substitution (`$(…)`, backticks),
  `$'…'`, variables and braces, newlines and control characters, `sudo`,
  and commands named with a path. A wildcard must start with `/` or `./` so
  it can't expand into a flag.

It is a backstop, not a sandbox, and it errs on refusing: some harmless
commands are refused too.

### Forbidden commands

`termon_fleet::forbidden` refuses, whatever the level: disk and partition
tools (`mkfs*`, `wipefs`, `fdisk`, `parted`, `shred`, `dd` onto a device);
power commands (`shutdown`, `reboot`, `poweroff`, `halt`, `init 0|6`,
`systemctl reboot|poweroff|halt`); recursive `rm`, `chmod`, `chown` or
`chgrp` on protected folders (`/`, `~`, `/etc`, `/usr`, `/var`, `/home`,
`/root`, `/boot`, and under several of them); stopping, disabling or
masking `ssh`/`sshd`; firewall flushes and `ufw disable`; user and password
commands (`userdel`, `passwd`, `chpasswd`); edits to `sshd_config` and
`authorized_keys`; destructive SQL and Redis commands (`DROP`, `TRUNCATE`,
`FLUSHALL`, `FLUSHDB`); and fork bombs. It reads a command several ways
(quote-aware, quotes ignored, word by word) and looks through wrappers such
as `sudo`, `env` and `timeout`.

Add your own in Settings → AI agent → **Never run**, one pattern per line
(for example `helm uninstall`).

Honest limits. A deny-list can't catch everything: an encoded or
generated payload (`echo … | base64 -d | sh`-style tricks, a script the
server already holds) can slip past a rule it doesn't recognise. And it
over-refuses: a harmless command that merely mentions a forbidden command
name, such as `echo reboot`, is refused. The real limits are the levels and
the read-only rule on several hosts.

### Connections

- Each host gets **its own SSH connection**, opened on first use and reused
  for the thread, with the same keychain and host-key checks as a terminal
  tab. It is separate from any open tab.
- It **never prompts**. If a host needs a question answered (an unknown host
  key, a password or key passphrase that isn't saved, keyboard-interactive
  prompts), it isn't tried further and shows **needs sign-in: …** with the
  reason (for example "open a terminal to it once and trust the key"). The
  run goes on with the other hosts.
- It **never forwards the SSH agent**, even on a host that has forwarding
  turned on for terminals.
- A command gets **120 seconds**; file calls give up after 15 s to open
  SFTP. When Termon gives up on a command (time out or Stop), it **asks the
  server to end it** (a `TERM` signal, then `KILL`) and closes its channel.
  That is best effort: many SSH servers (OpenSSH among them, unless
  configured) ignore signal requests, and closing the channel doesn't
  always end what the command started. Claude is told the command
  "didn't finish within 120 seconds; Termon asked the server to stop it and
  closed the channel."
- **Stop all** (the button, `⌘⇧Esc` on macOS, `Ctrl+Alt+Shift+Esc`
  elsewhere), and **Esc** or the stop button in the fleet chat, end the
  turn and every running command that way, and withdraw any open question.
  Stop while the thread is still opening drops the waiting message. A host
  that was mid-command is reported "interrupted by Stop (state unknown)":
  Termon doesn't guess what the command did. Stop also ends a plan (see
  below).

### Plans

Claude changes more than one host only by submitting a plan
(`termon-rollout`). Termon, not Claude, checks it, batches it and runs it.

**What a plan holds:** a title, why (with the evidence), a target (same
syntax as the scope, read within it), steps in order, a final `verify`
check, and a strategy (canary host, batch size, canary wait). Each step
has one command, a check, and a rollback; a step that changes nothing
(a backup copy, say) can be marked `no_change` instead of a rollback. A
check is a command plus what its output must show (exit 0, output
contains, or output equals), tried up to `attempts` times (1–10),
`interval_secs` apart (at most 60 s), so a service has time to come up.

**Review** (`termon_rollout::review`), before anything is shown or run.
Any problem rejects the plan, with every reason, back to Claude:

- every host in the target is Ask or Autonomous (one Read-only host
  rejects the whole plan; Off hosts are never in a target), and there are
  at most **50 hosts**;
- 1 to **20 steps**; every step has a rollback or `no_change`;
- no command, check or rollback is forbidden (built-in list and your own);
- **every check, and `verify`, must pass the read-only check**, so checking
  can't change anything;
- all text is plain and on one line: **no line breaks, control or invisible
  characters** (zero-width, bidi) in commands, checks, names, title,
  target or expected text, so what you read on the card is what runs
  (`why` may have line breaks);
- the batch is 1 to your **Largest batch** setting (1–20); the canary is
  one of the plan's hosts (default: the first);
- the canary wait is at most **600 s**. Your **Canary wait** setting is a
  minimum: a plan may wait longer, never less.

**Approval.** One plan at a time per Fleet page: a second `submit_plan`
while one waits or runs is refused, from any thread on the page. The plan card in the chat **is the dry run**: title,
why, every step with its check and undo, the verify check, and the order
of hosts ("Canary web-1 · wait 60 s · then web-2, web-3 · web-4"). If any
host is Ask, the card asks: **Approve & run** (`⌘Y` / `Ctrl+Y`) or
**Reject** (`⌘⌥Z` / `Ctrl+Alt+Z`). There is no Edit button: reject it and
say in the chat what to change; Claude submits a new plan. If every host
is Autonomous, the card counts down 10 s (`PLAN_COUNTDOWN_SECS`) and
starts on its own unless you press **Cancel**; its footer says "Starts in
7 s · ⌘Y run now · ⌘⌥Z cancel". On every plan card `⌘Y` approves (or runs
now), `⌘⌥Z` rejects (or cancels), and `⌘⌥Y` does nothing. Approval is for
this plan once; there is no "always". A countdown card reads **Started**
only once its rollout has begun; one that was cancelled reads
**Cancelled**, and one that never started (Stop, or Settings changed while
it counted down) reads **Not started**. After the answer Termon reviews the plan
again with the current Settings and scope, and runs it only if the result
is **exactly** the same (same hosts, levels, batches, wait); otherwise
nothing runs and Claude is told Settings changed.

**Running** (`termon_rollout::run`):

1. The canary alone: on each host the steps run in order, each followed
   by its check; then `verify`.
2. Wait (the canary wait), then run `verify` on the canary again.
3. Then batches of N, the hosts of a batch in parallel, each as in 1. A
   command gets 120 s, as for `fleet_run`; one that runs out didn't
   finish (below).
4. Before each batch after the canary, Termon checks the levels again: if
   a host is now Off, Read-only or out of scope, the plan stops there
   ("Stopped: settings changed"). Ask ↔ Autonomous is fine: the plan was
   already approved.

**Failure.** When a step, check or verify fails on a host, that host's
rollbacks run for the steps already done, last first. The other hosts of
the batch finish, then the ones that succeeded are rolled back too, and the
plan stops. Earlier batches stay changed. A step whose command didn't
finish (lost connection, time out) isn't rolled back itself, since its state
is unknown; the steps before it are, and the report says so. A failed
rollback stops there and is reported first and loudly: that host needs a
person.

**Stopping.** **Stop all**, Esc or the stop button end the plan at once.
Nothing is rolled back: hosts that were mid-step are reported "interrupted
(state unknown)". If the turn ends without Stop (the tool call is dropped,
say Claude's side fails), the current batch finishes, including the canary's wait and
re-check, and then the plan stops. Until the plan reports, its thread
stays: **New thread** is disabled ("A plan is still running"), the scope
is locked, and Stop all stays enabled even after the turn ended. Turning
the agent off, or closing the Fleet page, stops a running plan at once,
as Stop all does.

**Report.** Per host: done, rolled back, rollback failed, failed,
interrupted (state unknown) or not started; Claude gets it as the tool's
result and explains it. The **rollout view** in the chat shows the stage
("Canary", "Waiting 60 s after the canary", "Canary ✓ › batch 2 of 3",
"Done", "Stopped") and each host's state as it changes. The plan's audit
entry, with the report, is written even if the turn was cancelled meanwhile.

**Settings → AI agent → Fleet plans:** **Largest batch** (1, 2, 3, 5, 10,
20; default 5) and **Canary wait** (0 s to 10 min; default 1 min).
`fleet_rules` in `termon-core/src/fleet.rs` turns them into the plan
limits.

Honest limits. Checks and rollbacks are only as good as the commands
Claude writes; Termon checks their shape, not whether they prove the
change worked or truly undo it. A rollback that "succeeds" (exits 0) may
still leave a host different from before.

### Jobs, reports and health checks

**Jobs.** Each fleet thread is stored as a job: kind `chat` (your thread)
or `health` (Check all servers). Its title follows the thread's title; its
scope is the thread's scope. A job is *running* while its thread is open
and *ended* when the thread ends. A job that ends with no audit rows and no
report is deleted. At the next start, jobs left running when Termon quit
(or crashed) are deleted if they hold nothing (no audit rows and no
report); the rest are marked *interrupted* and show "Interrupted: Termon
quit while it ran".

**Audit.** Every job keeps a row for each thing the fleet tools did or
refused, per host where there is one, in order:

| Kind | Recorded |
| --- | --- |
| `run` | A `fleet_run` command, per host. |
| `read`, `list` | A file read or a directory listing: the path, and only "read N bytes" or "N entries", never the file's text or the names. |
| `plan` | A whole `submit_plan` call: the plan's summary, and the report as output. |
| `step`, `check`, `verify`, `rollback` | Each plan command, per host. |

Each row has the time, the host, the command (up to 4 KiB), the exit
status, the first 4 KiB of what a command printed (or why it failed or was
refused), and an outcome: `ok`, `failed`, `denied`, `refused` or
`interrupted`. Refusals and denials are rows too. `fleet_hosts` isn't
recorded. Rows go through one writer task per job, so they are stored in
order; rows still queued when Termon quits may be lost.

**Command output is stored as it is.** A `fleet_run` row keeps the first
4 KiB of what the command printed, unfiltered: if Claude runs
`cat /etc/app/secrets.env` (or any command that prints a token, password
or key), that secret is kept in the job's audit in the local database
until you delete the job or **Clear history**. (**Copy as Markdown** copies
the command, not its output.) File reads with
`fleet_read_file` store only the path and the size, never the text.

**Write report** (in the page's top bar) asks Claude for a Markdown report
with fixed sections (Summary, Cause, Changes per host, Verification, What's
left; `REPORT_PROMPT` in `termon-agent/src/playbook.rs`). The thread shows
"Write the report"; when the turn ends, Claude's **final message** (what
it wrote after its last tool call in that turn) is saved as the job's
report, replacing any earlier one; narration between tool calls isn't. The
prompt tells Claude to write the whole report as that one final message,
after all its tool calls. A turn that didn't finish, or an empty final
message, saves nothing and says so. The report is saved through the job's
writer, after the rows before it, so a thread that ends right after the
report turn still keeps it. The button is enabled once the thread's job is
stored and no turn is running; pressed while a past job is on show, it
goes back to the thread first, so you see the report being written.

**Check all servers** ends the open thread and starts a `health` job on
the same scope with `HEALTH_CHECK_PROMPT`: load and uptime, memory, disk
(80 % or more flagged), failed systemd units, journal errors in the last
24 hours, a pending reboot, TLS certificates expiring within 21 days, and
clock sync, ending in a per-host table (ok / warn / fail) and the
problems. **Termon enforces that it's read-only:** in a `health` job every
host counts as at most Read-only, whatever its level in Settings (now or if
Settings change during the check), so only commands that pass the
read-only check run, even on Autonomous hosts; and `submit_plan` is
refused (recorded as `refused`). File reads and listings follow the
Read-only level as usual. The final message of its first turn is saved as
the job's report. It is disabled while a plan runs.

**Jobs column**, on the left of the page: the open thread as "Current
thread", then past jobs newest first, each with its status and how long
ago. Ended or interrupted jobs with no audit and no report aren't listed.
While a past job is still running (a plan finishing after its thread
ended, say), the column, and the job view if it shows that job, load it
again every 3 seconds until it ends.
Clicking a past job replaces the chat and grid with the **job view**:
title, scope, status, start time and duration; the report (rendered
Markdown) or "No report."; the audit rows (time, host, kind, command,
exit, outcome; click a row to see its output). Buttons: **Copy as Markdown** (the header, with the title and scope escaped as plain text, the report and
the audit as a table), **Delete** (asks first; disabled for a running
job) and **Back to thread**. **Clear history** at the foot of the column
asks first, then deletes every job that isn't running, with its report and
audit.

**History** keeps the newest 200 jobs; older ended or interrupted jobs go,
with their audit, when a job starts. Running jobs are never trimmed.

The jobs live in Termon's local database (`fleet_jobs`, `fleet_audit`),
owner-only like the rest, and are never synced. Chat transcripts aren't
stored.

### Not built yet

Phase 4 of the design: Kubernetes targets.

## Sign-in

- The adapter lists its auth methods in `initialize`. Termon shows them and
  runs `authenticate`.
- With an API key, Termon passes it to the adapter process as an environment
  variable. The key is read from the keyring each time it's needed, and is
  never written to disk or logs.
- A Claude subscription login (`claude /login`) happens once, in the user's own
  terminal. Termon just shows the status.

## Security rules

- The agent is off until turned on, and each host can opt out.
- The agent never sees passwords, passphrases, private keys or keyring
  entries. Tool output from `env`, `history` etc. is passed through as is, so
  the approval card shows exactly what will be sent.
- Nothing runs in the user's interactive shell. `run_command` uses its own exec
  channel, and a `suggest_command` card only types text, when the user
  clicks it.
- Writes use the existing safe-save path. Deletes and renames aren't tools in
  the first cut.
- Output and file sizes are capped, and every call has a timeout. The tool
  surface is small and typed: no "run arbitrary local process" tool.
- Telemetry or prompt content never leave the Mac except to the adapter, which
  sends them to Anthropic. That's the user's choice and is stated in Settings.

## Phases

1. **Spike (1–2 days):**
   - Spawn the adapter, `initialize`, `session/new`, `session/prompt`; stream
     `session/update` into a test.
   - Confirm that the adapter takes `"type": "acp"` MCP servers from the Rust SDK,
     and that built-in tools can be disabled per session.
   - Pin versions.
2. **`termon-agent` crate:**
   - Owns the adapter process and its ACP connection.
   - Holds sessions, the tool server and the permission gate (async, with
     the decision awaited from the UI).
   - Tested against a fake agent, with no network.
3. **Remote tools:** `run_command`, `read_file`, `list_dir` on `RemoteFs` and an
   exec channel; caps, timeouts; tests against the in-process `TestServer`.
4. **UI:** agent panel, approval cards, diff view for `write_file`, context-menu
   actions, Settings page. Includes UI tests with a scripted fake agent.
5. **Polish:** audit log view, per-host policy, save-as-snippet, docs, SECURITY.md.

## Open questions

- **On-server mode (later, not planned).** Running the adapter on the server
  over an SSH exec channel would need Node and a Claude login on every server.
  The decision for now is the Mac.
- **The unstable feature.** MCP-over-ACP is a draft in the Rust SDK. If it
  breaks, the fallback is a local MCP server on `127.0.0.1` with a random
  token, declared as an HTTP MCP server.
- **Adapter versions.** With `npx`, pin a known-good adapter version and
  show it in Settings; the adapter releases very often.
