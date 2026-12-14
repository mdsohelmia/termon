# Fleet scope picker

## Why

A Fleet agent thread starts with its scope set to `all`: every host not set
to Off is in reach. An empty scope box also means `all`
(`AgentPanel::scope_text`). The user doesn't want the agent able to touch
every server by default. They want to choose the hosts it works on, mainly
by host group, which the scope can't name today (only `all`, `tag:NAME` and
host names).

## Goals

- The scope is chosen by clicking, not typing: groups, tags and single
  hosts, several at once.
- Nothing is in scope until the user picks something. No silent `all`.
- Host groups can be a scope (`group:NAME`), for the agent's own targets
  too.
- The last choice is remembered.

## Non-goals

- Excluding hosts ("all web except web-3").
- Nested groups (groups are flat).
- Changing levels (Off / Read-only / Ask / Autonomous); they still decide
  what the agent may do on each host in scope.

## Anti-goals

- Any path where an empty or unparseable scope widens to all hosts.
- A scope that changes under a running thread (it stays fixed per session,
  as today).

## Approaches

- **A. Scope picker (chosen).** A button opens a list of groups, tags and
  hosts with checkboxes, plus "All hosts". Nothing selected by default;
  the last choice is remembered.
- B. Keep the text box, add `group:NAME`, suggestions while typing, and an
  empty default. Cheaper, but still typed names.
- C. One group per thread, chosen up front. Simplest, but can't combine
  groups or add a single host.

The user picked A.

## Design

### Targets (`termon-fleet`)

- `Target::Group(String)`, parsed from `group:NAME`. It matches a host
  whose group's name equals NAME (any case) or whose group id equals NAME.
- `HostInfo` gains `group: Option<(id, name)>`; `termon-core` (`fleet.rs`
  `hosts_at`) and `termon-ui` (`fleet/mod.rs` `cards`) fill it from the
  host catalog's groups.
- `scope_text` in `termon-core/src/fleet.rs` writes `group:NAME` back, so
  jobs, the audit and the Markdown export name the group.
- Group names may contain commas, which split targets. The picker writes
  `group:<id>` for such a group; the text shown to the user uses the name.
- The agent's tool docs (the `target` parameter) mention `group:NAME`.

### Empty means nothing

- `scope_text` in `agent/panel.rs` no longer turns "" into `all`. With no
  scope, the thread can't start: the message box shows "Choose hosts
  first" and sending is disabled. `all` is only ever chosen explicitly.
- The host grid shows "Choose which hosts the agent works on" instead of
  cards.

### The picker (`termon-ui/src/fleet/`)

- The scope text box is replaced by a button: "Scope: Production,
  staging-api" (or "Choose hosts" when empty), with the in-scope host
  count.
- It opens a popover with a search field and three sections, each item
  with a checkbox and a host count: **Groups**, **Tags**, **Hosts**. A
  separate "All hosts" item at the bottom, which clears the others when
  ticked (and is cleared by ticking anything else).
- Ticking updates the host grid at once. The selection is stored as the
  same scope text the session takes today (`group:…, tag:…, host:…`), so
  `Target::parse`, sessions, jobs and the audit are unchanged.
- A scope that names something since deleted (a group, tag or host) shows
  that item as missing, struck through, so the user can untick it; it
  matches nothing.
- Keyboard: arrows move, Space toggles, Escape closes.

### Remembering

- Settings `agent.fleet_scope: String` (serde default ""), saved when the
  popover closes. The Fleet page starts with it. Old documents load with
  "", so after this update the scope starts empty, not `all`.

### Errors and edges

- A thread already running keeps its scope; changing the picker ends an
  idle session, as typing does today (`scope_changed`).
- Hosts at Off stay out even if their group is ticked (unchanged).

## Testing

- `termon-fleet`: `group:` parsing, matching by name (any case) and id,
  mixing with tags and hosts, no match for unknown groups.
- `termon-core`: hosts outside a group scope are treated as Off by every
  tool; `scope_text` round-trips `group:`.
- `termon-ui`: empty scope blocks sending and shows the prompt; ticking a
  group fills the grid with its hosts; "All hosts" clears the rest; the
  choice survives a settings save and load; old settings start empty.

## Left to the builder

- Popover layout details, within the design system (`docs/UI_DESIGN_SYSTEM.md`).
- Whether tags and hosts with no hosts in them are shown (suggest: hide
  empty tags; always list hosts).
