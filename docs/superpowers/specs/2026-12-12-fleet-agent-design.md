# Fleet agent: design

Status: approved design; phases 1–3 built (Investigate, Change: plans,
Record). Phase 4 not built. Phase 2 is checked by automated tests only (unit
tests, the engine with a fake runner and paused time, agent tool tests, UI
tests with the scripted agent and the test SSH server); no plan has been
run with real Claude or against a real server, since the shared test server
is read-only on purpose. Phase 3 is checked by automated tests only
(storage, core and UI tests). Date: 2026-12-12. What users see:
[docs/AI_AGENT.md](../../AI_AGENT.md#fleet-agent).

## As built (phase 2)

Deviations from this design, on purpose:

- **Checks must be read-only.** Every step check and `verify` must pass the
  read-only check, so checking can't change anything.
- `Check.repeat` is **`attempts`** (1–10) with **`interval_secs`** (at most
  60): the check passes on the first of up to N tries.
- `strategy.max_failures` is dropped (it was always 0): any failure stops.
- **No Edit button.** The user rejects and says what to change in the
  chat; Claude submits a new plan. **The card itself is the dry run**: it
  lists every command and the host order, batch by batch.
- **No line breaks, control or invisible characters** (zero-width, bidi)
  in plan text: one line per command (`why` may have line breaks).
- A step whose command **didn't finish** (lost connection, timeout) isn't
  rolled back itself (its state is unknown); the steps before it are, and
  the report says so.
- Batch size and canary wait are Settings → AI agent → **Fleet plans**
  choices (Largest batch 1–20, default 5; Canary wait 0 s–10 min, default
  1 min). The user's canary wait is a **minimum**: a plan may wait longer,
  never less. A plan's batch has no parallel cap beyond its size.
- **The turn ending** (without Stop) lets the current batch finish,
  including the canary's wait and re-check, then stops. Claude's errors
  don't otherwise touch a running plan.
- **Levels are checked again before each batch** after the canary: Off,
  Read-only or out of scope stops the plan; Ask ↔ Autonomous is fine.
- After approval (or the countdown) the plan is reviewed again and runs
  only if the result is **exactly** the same; otherwise nothing runs.
- **Stop doesn't roll back**: hosts mid-step are "interrupted (state
  unknown)". Stop all is `⌘⇧Esc` / `Ctrl+Alt+Shift+Esc` (since phase 1),
  not `⌘⇧.`.
- **One plan at a time**; a second `submit_plan` is refused while one waits
  or runs.
- The plan's audit entry is written even if the turn was cancelled. It
  isn't stored yet (phase 3).
- Limits: at most **50 hosts**, **20 steps**, batch ≤ the user's setting
  (1–20), canary wait ≤ **600 s**; commands at most 2000 bytes, title 120
  characters.

## As built (phase 3)

Plan: [2026-12-12-fleet-agent-phase-3.md](../plans/2026-12-12-fleet-agent-phase-3.md).
Deviations from this design and that plan, on purpose:

- **A job is one fleet thread.** `fleet_jobs.kind` is `chat` or `health`,
  not incident / deploy / audit: Termon can't tell them apart; Claude's
  title says it. Status is `running`, `ended` or `interrupted`.
- `fleet_audit.kind` is run, read, list, plan, step, check, verify,
  rollback; refused is an **outcome** (ok, failed, denied, refused,
  interrupted), not a kind. Each row also keeps the host's name.
- **Reads and listings store no content**: only the path and "read N
  bytes" or "N entries".
- **Empty jobs are deleted when they end** (no audit rows and no report),
  so a thread that never used a fleet tool leaves nothing.
- **Trim keeps 200 jobs in total**, running ones included in the count;
  only ended or interrupted jobs are deleted.
- **Clear history and Delete ask first.** **Delete is disabled** for a
  running job (its audit is still being written); the store refuses it too.
- **The jobs column hides empty ended or interrupted jobs** (no audit and
  no report).
- `FleetJobs::interrupt_running` was added: what each start does to jobs
  left running, as a service call (the UI tests use it).
  `AppCore::start_with_memory_secrets` was added so tests can start a core
  over a real data folder without the keychain.
- Records go through one writer task per job. Records still queued when
  Termon quits may be lost. At the next start, jobs left running are
  deleted if empty (no audit, no report), as an ending job would be, and
  the rest are marked interrupted.
- **Reports go through the same writer** when the thread is still open, so
  a report saved just before the thread ends is written before the job is
  finished (and an empty job isn't deleted under it).
- **The report is the final message only**: what Claude wrote after its
  last tool call in the report turn. `REPORT_PROMPT` and
  `HEALTH_CHECK_PROMPT` tell Claude to write the whole report as that one
  final message.
- **Health checks are enforced read-only**, not just labelled: in a
  `health` job `FleetServers` caps every host at Read-only (also after new
  Settings), the fleet tools treat the job as read-only
  (`FleetBackend::read_only`), and `submit_plan` is refused and audited as
  refused.
- **`fleet_run` output is stored as is**, up to 4 KiB per row: a command
  that prints a secret stores it in the job's audit.
- **Job titles and scopes are escaped** in Copy as Markdown, so they can't
  add links, images or HTML.
- **Running past jobs are polled**: the jobs column (and a job view showing
  a running job) loads again every 3 s until nothing it shows is running.
  The open thread's own job doesn't count; the panel's events reload it.

## Goal

One AI agent that works across many servers at once — troubleshooting
incidents, rolling out changes, and auditing health — the way a careful
DevOps / SRE engineer would. Today's agent works on one server, in one tab;
the fleet agent works on a scope of hosts (a group, a tag, a list, or all;
none until the user picks, see 2026-12-14-fleet-scope-picker-design.md)
and, later,
on Kubernetes clusters through a control host.

It may act fully on its own, but only inside limits that Termon enforces in
code, not limits that a prompt asks Claude to respect:

- autonomy per host and per tag,
- changes on more than one host only through a plan that Termon runs in
  batches (canary first, health check after each batch, automatic rollback
  and stop on failure),
- a forbidden-commands list,
- a kill switch and an audit log of every action.

## Non-goals

- Replacing the per-tab agent. It stays as is.
- Kubernetes in the first phases (phase 4).
- Monitoring or alerting. The agent looks when asked; it doesn't watch.
- Running anything without a saved credential and a trusted host key. The
  fleet never prompts for passwords or new host keys mid-job.

## Approach

Claude investigates with fleet-wide, read-mostly tools, and **proposes**
changes as a structured plan. **Termon** validates and runs the plan. Claude
can't change more than one host except through a plan, so batching, checks,
rollback and the kill switch don't depend on Claude's judgment.

## Architecture

### `termon-fleet` (new crate): targets and connections

- `Target`: `all`, `tag:NAME`, `host:NAME`, or a list of these. Resolved
  against `HostStore` to a set of hosts. Hosts whose access is `Off` are
  never in a resolved set.
- `Fleet`: a pool of SSH sessions keyed by host id, opened on first use and
  reused for the job. Same connect path, keyring and strict host-key checks
  as a terminal tab. At most 8 hosts work at once (setting). Per-command
  timeout: 120 s by default, 600 s at most.
- A host that can't be reached without asking the user (unknown host key,
  no saved credential, key with a passphrase not in the keyring) is skipped
  and marked `needs sign-in` with the reason; the job goes on with the rest.
- Commands run with `exec` (no PTY, no stdin). Output is capped per host as
  today (`OUTPUT_SHOWN`).
- Results come back grouped per host: exit status, stdout/stderr (capped),
  duration, or the error.

### Read-only command check (in `termon-fleet`)

`fleet_run` on more than one host only accepts a command that passes a
conservative check:

- First word in a built-in list: `uptime`, `nproc`, `free`, `df`, `du`,
  `ps`, `top -bn1`, `ss`, `ip addr|route|link`, `uname`, `hostname`,
  `whoami`, `id`, `date`, `cat`, `head`, `tail`, `ls`, `stat`, `find`
  (without `-delete`/`-exec`), `journalctl`, `systemctl
  status|is-active|is-enabled|list-units|--failed`, `docker ps|stats
  --no-stream|inspect|logs`, `nginx -t`, `curl` (GET only, no `-o`/`-O`/`-d`/
  `-T`/`-X` other than GET), `dig`, `getent`, `lsblk`, `mount` (no args),
  `vmstat`, `iostat`, `dmesg`, `kubectl get|describe|logs|top` (phase 4).
- Pipes allowed only into filters: `grep`, `head`, `tail`, `sort`, `uniq`,
  `wc`, `cut`, `tr`, `column`.
- Rejected anywhere: `;`, `&&`, `||`, `&`, `>`, `>>`, `<(`, backticks,
  `$(`, `sudo`, `tee`, and `sed`, `awk`, `xargs`, `perl`, `python`, `sh`,
  `bash` as any word.

This is a backstop, not a sandbox: it errs on refusing. A refused command
returns "Run this on one host, or submit a plan." to Claude.

### Forbidden commands (in `termon-fleet`)

Refused in `fleet_run` and in any plan step, check or rollback, whatever the
autonomy level:

- `rm -rf` (or `-fr`, `--recursive --force`) on `/`, `/*`, `~`, `/etc`,
  `/usr`, `/var`, `/home`, `/root`, `/boot`;
- `mkfs*`, `wipefs`, `dd … of=/dev/…`, `fdisk`, `parted`, `shred`;
- `shutdown`, `reboot`, `poweroff`, `halt`, `init 0|6`, `systemctl
  reboot|poweroff|halt`;
- stopping, disabling or masking `ssh`/`sshd`; `iptables -F`, `nft flush`,
  `ufw disable|reset`; `userdel`, `passwd`, `chpasswd`, edits to
  `/etc/ssh/sshd_config` or `authorized_keys`;
- `chmod -R` / `chown -R` on `/`;
- `DROP DATABASE`, `DROP TABLE`, `TRUNCATE`, `FLUSHALL`, `FLUSHDB`;
- a fork bomb pattern;
- plus the user's own patterns (Settings → AI agent → Fleet).

Matching is on normalised words (collapsed spaces, quotes removed), and is
case-insensitive for SQL. Like the read-only check, it is a backstop; the
real limits are autonomy, batching and checks.

### `termon-rollout` (new crate): plans and the engine

```text
Plan {
  title, why,                       // shown to the user
  target: Target,                   // hosts it may touch
  steps: [Step { name, command, check, rollback }],
  verify: Check,                    // after all steps, per host
  strategy: { canary: [host] | 1, batch: N (default 2),
              wait_after_canary: secs (default 60), max_failures: 0 },
}
Check { command, expect: exit 0 | stdout equals S | stdout contains S,
        repeat: N (default 1), interval: secs }
```

Validation before anything runs (any failure rejects the plan, with
reasons, back to Claude):

- every host in the target resolves and isn't `Off` or `ReadOnly`;
- no command, check or rollback is forbidden;
- every step has a check and a rollback (rollback may be `none` only for a
  step marked `no_change`, e.g. a backup copy);
- batch size ≥ 1 and ≤ the setting's maximum (default 5); canary is 1 host.

Running:

1. If any host in the plan is `Ask` (today's `Full`), the plan waits for one
   approval of the whole plan. If all hosts are `Autonomous`, it starts
   after a 10-second countdown the user can cancel.
2. Canary batch, then batches of N. Within a batch, hosts run in parallel;
   on each host the steps run in order, each followed by its check.
3. A failed step or check on a host runs that host's rollbacks for the steps
   already done, in reverse. Any failure in a batch rolls back every host of
   that batch and stops the plan. Earlier batches stay as they are.
4. After the canary, wait `wait_after_canary`, then re-run `verify` on it.
5. The outcome goes back to Claude as the result of `submit_plan` (per host:
   done / rolled back / failed rollback / not started), and Claude explains
   it in the chat.

A rollback that itself fails is reported loudly (red, top of the report) and
nothing more runs.

**Kill switch** (`Stop all`, ⌘⇧. anywhere in the app): cancels the running
plan and every running `fleet_run`, closes the exec channels, and ends the
agent's turn. Hosts mid-step are marked `interrupted` (no automatic
rollback: the state is unknown, so the report says so).

### Agent tools (in `termon-agent`, fleet session only)

| Tool | What it does |
|---|---|
| `fleet_hosts(target)` | Facts per host: name, address, OS, tags, autonomy, reachable or `needs sign-in`. |
| `fleet_run(target, command)` | More than one host: must pass the read-only check. One host: follows that host's autonomy (`ReadOnly` refuses, `Ask` asks, `Autonomous` runs). Forbidden commands always refused. |
| `fleet_read_file(host, path)`, `fleet_list_dir(host, path)` | Same as today's tools, on a named host. |
| `submit_plan(plan)` | Validates, asks or counts down, runs, returns the outcome. The only way to change more than one host. |
| `suggest_command` | As today (for the user to run). |

The fleet session gets its own instructions: today's playbook adapted to
many hosts (compare hosts to find the odd one out, quote evidence per host,
smallest change, plans with real checks and rollbacks, a report at the end).

### Autonomy

`HostAccess` gains `Autonomous`: `{ Full, ReadOnly, Off, Autonomous }`.
`Full` keeps its stored name and is shown as **Ask** in the fleet UI; no
settings migration. The per-tab agent treats `Autonomous` like `Full`.

`AgentSettings` gains:

- `tags: BTreeMap<String, HostAccess>` — level per tag. A host's own entry
  overrides its tags; with several tags, the most restrictive wins
  (`Off` < `ReadOnly` < `Full` < `Autonomous`).
- `fleet: FleetSettings { parallel: 8, max_batch: 5, canary_wait: 60,
  forbidden: Vec<String> }`.

Default for hosts and tags without an entry stays `Full` (Ask). Nothing is
autonomous until the user says so.

### Storage

New migration (applied migrations are not edited):

- `fleet_jobs(id, title, scope, kind, started_at, ended_at, report_md)`
- `fleet_audit(id, job_id, at, host_id, kind, command, exit_status,
  output_head, outcome)` — `kind`: run, read, list, plan_step, check,
  rollback, refused; `output_head`: first 4 KiB.

Chat transcripts aren't stored (as today); jobs, reports and the audit are.

### UI (`termon-ui/src/fleet/`)

- **Fleet agent** sidebar item and tab. Sidebar lists jobs (incident,
  deploy, audit) with status.
- Left: the chat. Message, tool and approval components move from
  `agent/panel.rs` into a shared module used by both panels. Multi-host
  tool results render as one card per call ("6 hosts · 2 with errors"),
  collapsed, with hits per host.
- Right: scope picker (`tag:web · 6 hosts ▾`), host grid (status, version
  when known, autonomy), activity feed. Clicking a host filters the chat to
  that host's output; double-click opens its terminal tab.
- Plan card: title, why, steps × check × rollback table, strategy, Termon's
  validation results, buttons **Approve & run**, Edit, Dry run (commands per
  host), Reject. Autonomous plans show the countdown with Cancel.
- Rollout view: Canary → Batch n → Done bar, per-host progress table.
- Report: cause, changes per host, verification, what's left; Copy as
  Markdown; link to the audit log.
- Settings → AI agent → Fleet: autonomy table per tag and host, parallel,
  max batch, canary wait, own forbidden patterns.
- **Stop all** in the Fleet tab bar and as ⌘⇧. (Ctrl+Shift+. elsewhere).

Mockups: `.superpowers/brainstorm/*/content/fleet-detail.html` (not in git).

### Kubernetes (phase 4)

A host can be marked as a **k8s control host** with a context name.
`k8s:CONTEXT` targets run `kubectl`/`helm` on that host. The read-only list
gains `kubectl get|describe|logs|top`; plans use checks like `kubectl
rollout status deploy/X --timeout=120s` and rollbacks like `kubectl rollout
undo deploy/X` or `helm rollback R`. Batching applies to hosts, not pods; a
k8s plan step counts as one host.

## Errors

- Unreachable / `needs sign-in` hosts: skipped, shown in the grid and in tool
  results; never prompts.
- Timeouts: the command is reported as timed out on that host; in a plan, a
  timeout is a failure.
- Adapter or Claude errors: as today (the thread ends with the error); a
  running plan keeps running to the end of its current batch, then stops,
  since Termon, not Claude, runs it.
- App quit during a plan: the plan stops; on next start the job shows
  `interrupted` with the audit up to that point.

## Testing

- `termon-fleet`: target resolution (tags, overrides, most-restrictive
  wins, `Off` excluded); read-only check and forbidden list as table tests,
  including bypass attempts (`ls; rm`, `$(…)`, quotes, `\` newlines).
- `termon-rollout`: engine against a fake backend — canary then batches,
  stop and batch rollback on a failed check, failed rollback, timeout, kill
  switch mid-step, countdown cancel, approval for `Ask` hosts.
- `termon-agent`: fleet tools with the scripted ACP agent (new words for
  `fleet_run`, `submit_plan`).
- `termon-ui`: Fleet page with scripted agent — grid updates, multi-host
  cards, plan card approve/reject, rollout view, Stop all, settings table.
- Live check on the test server, read-only only (one host): `fleet_hosts`,
  multi-command read-only investigation. No plan is run against it.

## Phases

1. **Investigate**: `termon-fleet`, read-only check, forbidden list,
   `fleet_hosts` / `fleet_run` / read tools, fleet session and playbook,
   Fleet page (chat, grid, activity, scope, Stop all for `fleet_run`),
   `Autonomous` level and tag levels in Settings.
2. **Change**: `termon-rollout`, `submit_plan`, plan card, rollout view,
   countdown, kill switch for plans.
3. **Record**: `fleet_jobs` / `fleet_audit`, reports, job list, health-audit
   job ("check all servers").
4. **Kubernetes**: control hosts, `k8s:` targets, kubectl read-only list,
   k8s checks and rollbacks.

Each phase ships on its own with tests and docs (`docs/AI_AGENT.md`,
`SECURITY.md`).
