# Fleet Scope Picker Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Choose the Fleet agent's hosts by clicking groups, tags and hosts, with nothing in scope until the user picks.

**Architecture:** `termon-fleet` gains a `group:` target and a host's group. The Fleet page keeps its scope as text in the existing `scope: Entity<InputState>` (which `AgentPanel` already observes), no longer rendered. A new picker reads that text into a selection and writes changes back, so sessions, jobs and the audit keep working on the same scope text. An empty scope no longer means `all`.

**Tech Stack:** Rust 2024, GPUI Kit 0.13 (`gpui_kit`), serde.

**Spec:** `docs/superpowers/specs/2026-12-14-fleet-scope-picker-design.md`

## Global Constraints

- Run checks only through rtk: `rtk proxy cargo fmt --all`, `rtk proxy cargo clippy --workspace --all-targets -q -- -D warnings`, `rtk proxy cargo test --workspace`. One build at a time.
- An empty or unparseable scope never widens to all hosts.
- A running thread's scope stays fixed (existing `scope_changed` behaviour).
- Hosts at Off stay out even when their group is ticked.
- Settings documents from older versions must load; `agent.fleet_scope` defaults to `""`.
- Name the product "Termon". Commit only when the user asks; no Co-Authored-By or "Generated with" lines.
- Tests must not touch the real `~/.ssh` or user data.

## Review Focus

1. A group renamed after it was picked: the old name shows struck through as missing and matches nothing (Task 5 test `a_renamed_group_shows_as_missing`).
2. Group names differing only in case, and beyond ASCII (`Prod` vs `prod`, `Ünits`): `group:` matches any case (Task 1 test `groups_match_by_name_in_any_case_or_by_id`).
3. A group name with a comma: stored as `group:<id>`, shown by name, round-trips (Task 5 test `a_group_with_a_comma_is_stored_by_id`).
4. A scope that parses but matches no host (empty group, all hosts Off): the grid says "No hosts in this scope." and sending is allowed but tools find nothing; only an empty scope blocks (Task 4 test `only_an_empty_scope_blocks_sending`).
5. Settings saved by 0.1.2 (no `fleet_scope`): the page starts with nothing chosen, not `all` (Task 3 test `old_settings_start_with_no_fleet_scope`).

---

### Task 1: `group:` targets in termon-fleet

**Files:**
- Modify: `crates/termon-fleet/src/target.rs` (Target, parse, matches, HostInfo, tests)
- Modify every `HostInfo { … }` literal: `crates/termon-agent/src/fleet.rs:1354`, `crates/termon-core/src/fleet.rs:296`, `crates/termon-ui/src/fleet/mod.rs:266`
- Modify: `crates/termon-agent/src/fleet.rs:300,308,838` (tool docs: add `group:NAME`)

**Interfaces:**
- Produces: `Target::Group(String)` (the text after `group:`, trimmed, case kept); `HostInfo { id: String, name: String, tags: Vec<String>, group: Option<HostGroupInfo> }`; `pub struct HostGroupInfo { pub id: String, pub name: String }`.

- [ ] **Step 1: Write the failing tests** in `target.rs` tests:
  - `groups_parse`: `Target::parse("group:Prod")` == `Target::Group("Prod")`; `"group:"` is an error containing "names no group"; `"tag:web, group:Prod"` == `Any([Tag("web"), Group("Prod")])`; `"GROUP:Prod"` parses as a group.
  - `groups_match_by_name_in_any_case_or_by_id`: a host in group `{id:"g1", name:"Ünits"}` matches `group:ünits`, `group:ÜNITS`, `group:g1`; not `group:other`; a host with no group matches no `group:` target.
  - `resolving_a_group_leaves_out_off_hosts`: group of two hosts, one at Off, resolves to the other.
- [ ] **Step 2: Run** `rtk proxy cargo test -p termon-fleet` — expect compile failure (`Group` undefined).
- [ ] **Step 3: Implement** the variant, parse branch (same shape as `host:`), `matches` (name compared with `to_lowercase()` like hosts, or exact id), the `group` field, and `group: None` / the real group at the three literals (core and UI fill it from the catalog's groups by `group_id`; agent tests use `None`). Update the parse error text to "use all, tag:NAME, group:NAME, or a host name." and the tool docs to list `group:NAME`.
- [ ] **Step 4: Run** `rtk proxy cargo test -p termon-fleet -p termon-agent` — PASS.
- [ ] **Step 5: Commit** `Fleet: group:NAME targets`.

### Task 2: Core names and enforces groups

**Files:**
- Modify: `crates/termon-core/src/fleet.rs` (`scope_text` ~256, `hosts_at` ~286)
- Test: existing test module for `fleet.rs` in termon-core

**Interfaces:**
- Consumes: Task 1 `Target::Group`, `HostGroupInfo`.
- Produces: `scope_text(&Target::Group(g)) == format!("group:{g}")`.

- [ ] **Step 1: Write the failing tests:**
  - `scope_text_names_groups`: `scope_text(&Target::parse("group:Prod, host:db").unwrap()) == "group:Prod, host:db"`.
  - `hosts_outside_a_group_scope_are_off`: thread scope `group:Prod`; a host not in Prod targeted by name resolves to nothing (follow the existing scope-as-Off test in this file).
- [ ] **Step 2: Run** `rtk proxy cargo test -p termon-core fleet` — FAIL.
- [ ] **Step 3: Implement** the `Group` arm in `scope_text`; in `hosts_at` load the catalog once and fill `group` from `catalog.groups` by `h.group_id`.
- [ ] **Step 4: Run** the same — PASS.
- [ ] **Step 5: Commit** `Core: fleet scopes and jobs name groups`.

### Task 3: Remember the scope in settings

**Files:**
- Modify: `crates/termon-settings/src/lib.rs` (`AgentSettings`, its `Default`, tests)

**Interfaces:**
- Produces: `AgentSettings::fleet_scope: String` (serde default `""`).

- [ ] **Step 1: Failing test** `old_settings_start_with_no_fleet_scope`: `Settings::from_json(r#"{"agent":{"enabled":true}}"#)` has `agent.fleet_scope == ""`; a document with `"fleet_scope":"group:Prod"` round-trips through `to_json`/`from_json`.
- [ ] **Step 2: Run** `rtk proxy cargo test -p termon-settings` — FAIL.
- [ ] **Step 3: Implement** the field (doc comment: "The Fleet agent's last scope, as scope text; empty until the user picks.").
- [ ] **Step 4: Run** — PASS.
- [ ] **Step 5: Commit** `Settings: remember the fleet scope`.

### Task 4: Empty means nothing

**Files:**
- Modify: `crates/termon-ui/src/agent/panel.rs` (`scope_text` ~515, `Gate` enum and its message, `gate` ~459)
- Modify: `crates/termon-ui/src/fleet/mod.rs` (`new`: start from `agent.fleet_scope`, drop `.default_value("all")`; `shown_scope`/grid: empty → prompt)
- Test: `crates/termon-ui/src/tests.rs` (near the fleet tests ~5230)

**Interfaces:**
- Consumes: Task 3 `fleet_scope`.
- Produces: `Gate::NoScope`, shown as "Choose hosts first."; grid prompt text "Choose which hosts the agent works on." with element id `fleet-scope-empty`.

- [ ] **Step 1: Failing tests:**
  - `the_fleet_starts_with_no_hosts_in_scope`: a fresh Fleet page shows `fleet-scope-empty` and no host cards; sending "hi" leaves the thread with no user message and shows "Choose hosts first.".
  - `only_an_empty_scope_blocks_sending`: `set_scope("tag:nothing-here")` shows "No hosts in this scope." and does not show the gate.
  - Update existing fleet tests that relied on the `all` default to call `set_scope("all", …)` first.
- [ ] **Step 2: Run** `rtk proxy cargo test -p termon-ui --lib fleet` — FAIL.
- [ ] **Step 3: Implement**: `scope_text` returns `None` for an empty fleet scope (callers treat `None` as "no session"); `gate` returns `Gate::NoScope` for a fleet panel whose scope is empty; the Fleet page's initial value is the saved `fleet_scope`.
- [ ] **Step 4: Run** — PASS, and `rtk proxy cargo test -p termon-ui --lib` all green.
- [ ] **Step 5: Commit** `Fleet: no hosts until the user chooses`.

### Task 5: The scope picker

**Files:**
- Create: `crates/termon-ui/src/fleet/scope.rs` (selection model + picker view)
- Modify: `crates/termon-ui/src/fleet/mod.rs` (render the picker where `Input::new(&self.scope)` is, ~402; save on close)
- Test: unit tests in `scope.rs`; UI tests in `tests.rs`

**Interfaces:**
- Consumes: Task 1 targets, Task 3 `fleet_scope`, the `scope: Entity<InputState>` text.
- Produces:
  - `pub(crate) struct Selection { all: bool, groups: Vec<String>, tags: Vec<String>, hosts: Vec<String> }` (stored target strings, in order).
  - `Selection::parse(scope: &str) -> Selection` (unknown parts kept, so they show as missing); `Selection::to_scope(&self) -> String` (`"all"` when `all`, else `group:…, tag:…, host:…` joined by `", "`, empty when nothing).
  - `Selection::toggle(&mut self, item: Item)` with `enum Item { All, Group(String), Tag(String), Host(String) }`: ticking `All` clears the rest; ticking anything else clears `All`.
  - `fn group_target(group: &HostGroup) -> String`: `group.name` unless it contains `,`, then the group id.
  - `ScopePicker` view: button id `fleet-scope-button` with label "Scope: <names>" or "Choose hosts", plus "· N hosts"; popover id `fleet-scope-menu` with a search input and sections `Groups`, `Tags`, `Hosts`, each row id `("fleet-scope-item", "<kind>:<target>")` with a checkbox and host count; "All hosts" row id `fleet-scope-all`; missing items rendered struck through. Arrows move, Space toggles, Escape closes.

- [ ] **Step 1: Failing unit tests** in `scope.rs`:
  - `selection_round_trips`: `Selection::parse("group:Prod, tag:web, host:db").to_scope()` is the same string; `parse("")` is empty and `to_scope()` is `""`.
  - `ticking_all_clears_the_rest_and_back`.
  - `a_group_with_a_comma_is_stored_by_id`: group `{id, name:"a,b"}` → `group_target` is the id.
- [ ] **Step 2: Failing UI tests** in `tests.rs` (two hosts in group "Prod", one in "Staging", one tagged web):
  - `ticking_a_group_fills_the_grid`: open `fleet-scope-button`, click the Prod item: the grid shows exactly Prod's hosts; the button reads "Scope: Prod · 2 hosts".
  - `the_scope_choice_is_saved_when_the_menu_closes`: tick Prod, press Escape: `SettingsModel` has `agent.fleet_scope == "group:Prod"`; a new Fleet page starts with it.
  - `a_renamed_group_shows_as_missing`: saved scope `group:Old` with no such group: the menu shows a struck-through "Old" item; unticking it empties the scope.
- [ ] **Step 3: Run** `rtk proxy cargo test -p termon-ui --lib scope` — FAIL.
- [ ] **Step 4: Implement** `scope.rs` and wire it in `fleet/mod.rs`: on change, `self.scope.set_value(selection.to_scope())`; on close, save `fleet_scope` through the settings save path used elsewhere in `fleet/mod.rs`/`settings`. Hide tags with no hosts; list all hosts. Follow `docs/UI_DESIGN_SYSTEM.md` (tokens, `RADIUS_POPOVER`, no extra borders).
- [ ] **Step 5: Run** `rtk proxy cargo test -p termon-ui --lib` — PASS; then the full workspace checks from Global Constraints.
- [ ] **Step 6: Commit** `Fleet: choose the scope from groups, tags and hosts`.

### Task 6: Docs

**Files:**
- Modify: `README.md` (Fleet agent row of the feature table), `docs/ROADMAP.md` (new entry), `docs/superpowers/specs/2026-12-12-fleet-agent-design.md` (scope grammar adds `group:NAME`; empty scope means none)

- [ ] **Step 1:** Update the three docs to match Tasks 1–5.
- [ ] **Step 2: Commit** `Docs: fleet scope picker`.
