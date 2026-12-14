# Fleet Bypass Permissions Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A per-thread Bypass permissions switch for the Fleet agent that lifts Ask hosts to Autonomous and is recorded on the job.

**Architecture:** The lift lives in `FleetServers::hosts_at`, the one place every fleet tool, plan review and batch re-check gets host levels. The job records it in a new `fleet_jobs.bypass` column. The Fleet panel toolbar gets a confirm-first toggle.

**Tech Stack:** Rust 2024, sqlx/SQLite, GPUI Kit 1.0.

**Spec:** `docs/superpowers/specs/2026-12-14-fleet-bypass-design.md`

## Global Constraints

- Never edit applied migrations; add `migrations/20261214000001_fleet_job_bypass.sql`.
- Off and Read-only levels never change under Bypass; a health check stays read-only.
- Bypass is never saved in settings; New thread turns it off.
- Checks via `rtk proxy cargo …`; one build at a time; no Co-Authored-By lines.

## Review Focus

1. Bypass on, host at Read-only: still read-only (Task 1 `bypass_lifts_only_ask_hosts`).
2. Bypass on during a health check: still read-only (Task 1, same test).
3. Bypass turned on then off: job stays marked (Task 2 `a_job_remembers_bypass_once_on`).
4. Bypass on, then New thread: off again, and the new session isn't lifted (Task 3 `fleet_bypass_is_for_one_thread`).
5. Cancelling the confirm leaves it off (Task 3, same test).

---

### Task 1: Core lift

**Files:** Modify `crates/termon-core/src/fleet.rs`; test `crates/termon-core/tests/fleet.rs`.

**Produces:** `FleetServers::set_bypass(&self, on: bool)`; `FleetServers::bypass(&self) -> bool`.

- [ ] Failing test `bypass_lifts_only_ask_hosts`: hosts A (default Ask), B (Read-only), C (Off) via `FleetRules.levels`; `resolve(All)` levels are Ask/ReadOnly and C absent; after `set_bypass(true)`: Autonomous/ReadOnly, C absent; after `set_bypass(false)`: Ask again. A `JobKind::Health` backend with bypass on: A is ReadOnly.
- [ ] Implement: `bypass: Arc<AtomicBool>`; in `hosts_at` level = read_only ? min(ReadOnly) : (bypass && Ask ? Autonomous : level).
- [ ] Run `rtk proxy cargo test -p termon-core --test fleet bypass` → PASS. Commit "Fleet: bypass lifts Ask hosts for the thread".

### Task 2: Job record

**Files:** Create `migrations/20261214000001_fleet_job_bypass.sql`; modify `crates/termon-storage/src/fleet.rs` (`Job.bypass`, `mark_bypass`), `crates/termon-core/src/fleet_jobs.rs` (recorder `Write::Bypass`, `job_markdown`), `crates/termon-core/src/fleet.rs` (`set_bypass(true)` marks the job); tests in `crates/termon-storage/tests/fleet.rs`, core.

- [ ] Failing tests: storage `a_job_remembers_bypass_once_on` (`mark_bypass` → `job(id).bypass == true`, default false); core: after `set_bypass(true)` then `(false)`, the stored job has `bypass` and `job_markdown` contains "Bypass permissions was on in this thread."
- [ ] Implement: `ALTER TABLE fleet_jobs ADD COLUMN bypass INTEGER NOT NULL DEFAULT 0 CHECK (bypass IN (0, 1));` column in `job_columns!`; recorder queues the mark in order.
- [ ] Run storage + core tests → PASS. Commit "Fleet: jobs record bypass".

### Task 3: Panel toggle

**Files:** Modify `crates/termon-ui/src/agent/panel.rs` (state, toolbar button `agent-bypass`, confirm, reset in `reset_thread`, apply to new `FleetServers`), `crates/termon-ui/src/fleet/jobs.rs` (job view line); tests `crates/termon-ui/src/tests.rs`.

**Produces:** `AgentPanel::fleet_bypass(&self) -> bool`; `#[cfg(test)] set_fleet_bypass_for_test(on, cx)` that skips the dialog.

- [ ] Failing test `fleet_bypass_is_for_one_thread`: fleet page (`show_fleet`), `agent-bypass` exists, `agent-mode` still doesn't; click `agent-bypass` opens a dialog; cancelling leaves `fleet_bypass() == false`; confirming sets it, the thread shows the notice, the open backend's `bypass()` is true; New thread → false. Host-tab panels have no `agent-bypass`.
- [ ] Implement per the spec; update the `…has_no_mode_menu` test comment only.
- [ ] `rtk proxy cargo test -p termon-ui --lib` → PASS. Commit "Fleet: Bypass permissions switch".

### Task 4: Docs

- [ ] AI_AGENT.md Fleet section, SECURITY.md Fleet row, ROADMAP entry. Commit "Docs: fleet bypass".
