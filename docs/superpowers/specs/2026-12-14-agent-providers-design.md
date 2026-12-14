# AI agent: any ACP provider

## Why

Termon's agent (per tab and Fleet) only runs Claude Code, through
`claude-agent-acp`. The user wants it generic: any agent that speaks the
Agent Client Protocol (ACP) — Claude Code, Codex, Gemini CLI, or one the
user names — with the same safety Termon promises today.

## Goals

- Pick the agent: a default in Settings → AI agent, and a per-thread menu
  in the panel's toolbar (remembered, like model and effort).
- Every agent gets Termon's tools, the playbook instructions, the model /
  effort menus (if it offers them), Fleet, and the same limits.
- Known agents ship as **profiles**; any other ACP agent can be added as
  **Custom** (command, arguments, environment).
- No "Claude Code" text where the agent may be another one.

## Non-goals / anti-goals

- **Termon does no sign-in** for any agent. Each agent uses its own login
  (`claude` login, Codex's ChatGPT login, `gemini` login) or a key in its
  own environment. Termon stores no provider keys.
- No agent may reach this computer's shell or files: the promise that the
  agent reaches servers only through Termon's tools holds for every
  shipped profile. A profile that can't be shown (live) to keep it is not
  shipped.
- No weakening of the fixed rules (forbidden commands, read-only check,
  plans, levels, Bypass, audit) — they live in Termon's code, not in the
  agent.

## Approaches

- **A. Generic core + a profile per known agent (chosen).** The core
  launches any ACP agent and holds it to Termon's limits; a profile adds
  what only that agent supports (switching off its own tools, its
  system-prompt hook, the privacy wording).
- B. Fully generic, no profiles: less code, but Termon couldn't switch off
  any agent's own tools (Codex could read local files without asking).
- C. Codex next to Claude only: doesn't meet "any provider".

The user picked A.

## Design

### Profiles (`termon-agent`)

A `Provider` value replaces the Claude-only `ADAPTER_PACKAGE` /
`ADAPTER_VERSION` / `isolation_meta`:

| | Claude Code | Codex | Gemini CLI | Custom |
| --- | --- | --- | --- | --- |
| Launch (default) | `npx -y @agentclientprotocol/claude-agent-acp@0.117.1` | `npx -y @zed-industries/codex-acp@<pinned>` | `npx -y @google/gemini-cli@<pinned> --experimental-acp` | the user's command, args, env |
| Own tools off | `_meta.claudeCode.options.tools = []`, no setting sources (today's code) | read-only sandbox + approval "on request"/untrusted preset so every local action asks; Termon refuses every ask | its equivalent (exclude core tools / approval mode) | not possible: warn |
| Instructions | `_meta` system-prompt append (today) | sent before the first user message | sent before the first user message | sent before the first user message |
| Privacy line | "sent to Anthropic" | "sent to OpenAI" | "sent to Google" | "sent to the agent's provider" |
| Sign-in hint | `claude` then `/login` | `codex login` | `gemini` (sign in) | the agent's own docs |

- Exact Codex / Gemini package names, versions and switches are pinned
  while building, from their docs and a live check.
- **A profile ships only after a live test** shows Termon blocks its local
  shell, file read and file write (the agent asked, in a scratch session, to
  run `id`, read `~/.ssh/config` and write a file, and none happens). Until
  then the profile exists in code but isn't offered in the menus.

### Generic core (all agents)

- **Permission requests:** every `session/request_permission` is refused
  (as today). Termon's own tools ask the user through Termon's gate.
- **Termon's tools:** offered over ACP's MCP channel when the agent says it
  takes it (`mcpCapabilities.acp`, as today). Otherwise over MCP HTTP on
  `127.0.0.1`, a random port, one per session, requiring a random 256-bit
  bearer token passed only in that session's `session/new`; it closes with
  the session. An agent that takes neither can't be used ("This agent can't
  use Termon's tools").
- **Working folder:** Termon's own empty folder (as today).
- **One process per agent:** the running adapter is kept per provider; a
  thread on another agent starts that one. Open threads keep theirs.
- **Errors:** a session that fails for sign-in reasons (ACP `auth_required`,
  or the agent's "not logged in" error) shows the profile's sign-in hint.

### Settings

- `agent.provider`: `claude` (default, so nothing changes for existing
  users), `codex`, `gemini` or `custom`.
- `agent.custom`: `{ name, command, args, env }` for Custom; env values are
  plain settings (not secrets) and the Settings page says so.
- Per-provider paths replace `adapter_path` / `claude_path` (migrated:
  existing values move to Claude's profile).
- Model / effort choices and the last menus are kept **per provider**
  (`agent.choices.<provider>`), replacing `agent.model`, `agent.effort`,
  `agent.last_options` (migrated to Claude's).
- **The Anthropic API key field is removed.** A key already in the keyring
  is no longer used; while one exists, Settings shows "Forget the saved
  API key" (asks first). Termon never deletes it on its own.

### UI

- Toolbar: an **Agent** menu (left of effort / model) with the offered
  profiles and Custom (if set up). Changing it in an empty thread restarts
  the warm session; mid-thread it says "Your next message starts a new
  thread with X." (like a scope change).
- All "Claude Code" text becomes the profile's name; the privacy note uses
  the profile's line.
- Custom: first use asks once: "Termon can't switch off this agent's own
  tools. It may run commands or read files on this computer without
  Termon. Use it anyway?" Remembered per command.

### Docs

AI_AGENT.md (providers, profiles, no sign-in, the live-test rule),
SECURITY.md (agent rows), README, ROADMAP.

## Decided after review

- **First cut ships Claude Code and Custom.** Codex and Gemini profiles are
  built but hidden until their live test passes (their own safest modes
  may still read local files). No OS sandbox in this project.
- **Custom agents are for tab threads only, never Fleet.** The Fleet panel
  lists shipped profiles only, so Bypass and plans never run on an agent
  Termon can't fence in.

## Calls made while writing up (check these)

- **Tools channel:** ACP's MCP channel or MCP HTTP on 127.0.0.1 only. No
  stdio bridge in the first cut: an agent that only takes stdio MCP servers
  shows "This agent can't use Termon's tools".
- **`authenticate`:** Termon may call ACP `authenticate` to pick a login
  method the agent already has (no credentials pass through Termon); a
  profile names which method. That isn't "signing in in Termon".
- **Instructions for agents without a system-prompt hook:** prepended to
  the first user message of each session (hidden in the thread, shown as
  the user's text only); not re-sent after the agent compacts.
- **Live test:** an `#[ignore]` integration test per profile, run by hand
  with a real login against a scratch folder, and re-run whenever a pinned
  adapter version changes; its result is noted in AI_AGENT.md.

## Left to the builder

- The `Provider` type's shape; how settings migrate (serde defaults plus a
  one-time move); menu wording and icons.
- Whether Gemini ships in the first cut depends on its live test; Codex the
  same. Claude stays as it is and must keep passing every current test.
