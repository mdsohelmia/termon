# Fleet agent: Bypass permissions

## Why

The tab agent has a per-thread **Bypass permissions** mode. The Fleet agent
has none: to stop it asking, the user has to set hosts to Autonomous in
Settings, for good. The user wants the same one-thread switch on Fleet.

## Goals

- One switch, per thread, that stops the Fleet agent asking on hosts in scope.
- Off by default, obvious while on, gone with **New thread**.
- The stored job records that it was on.

## Non-goals / anti-goals

- No path where Bypass gives more access than the user set: Off stays Off,
  Read-only stays Read-only.
- No change to the fixed rules: forbidden commands, the read-only check for
  commands on several hosts, plans for changes on several hosts, the 10 s
  countdown for all-Autonomous plans, and read-only **Check all servers**.
- Not a setting: never remembered across threads or restarts.

## Approaches

- **A. Lift Ask to Autonomous for the thread (chosen).** Keeps the user's
  Off / Read-only choices.
- B. Treat every in-scope host as Autonomous: would override Read-only.
- C. A global setting: easy to forget on.

The user approved A.

## Design

- **Core** (`termon-core/src/fleet.rs`): `FleetServers::set_bypass(bool)`.
  While on, a host whose level is Ask resolves as Autonomous. This is in
  `hosts_at`, which every tool and every plan review and batch re-check use.
  A health check stays read-only (it wins over Bypass). It takes effect from
  the next resolve; commands already running finish.
- **Job record**: a new migration adds `fleet_jobs.bypass` (0/1, default 0).
  Turning Bypass on marks the job (it stays marked if turned off again).
  `Job.bypass`; the job view and the Markdown export say "Bypass permissions
  was on in this thread."
- **UI** (Fleet panel toolbar): a toggle button `agent-bypass`, "Bypass
  permissions", red with a shield-off icon while on. Turning it on asks first
  (alert: "Bypass permissions for this thread?", "Hosts at Ask run commands
  without asking you. Off and Read-only hosts, forbidden commands, plans and
  the countdown still apply."). Turning it off doesn't ask. The thread gets
  a notice either way. Ending the session (**New thread**, a scope or settings
  change, the agent stopping) turns it off. A session opened while
  it's on gets it at once.
- **Docs**: AI_AGENT.md (Fleet), SECURITY.md (Fleet row), README if it lists
  modes.

## Left to the builder

- Exact notice wording; icon choice within the design system.
