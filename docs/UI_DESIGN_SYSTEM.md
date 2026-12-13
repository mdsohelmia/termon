# UI design system

Status: **implemented** (Phase 3.2). Code: `crates/termon-ui/src/theme/`
(`tokens.rs`, `colors.rs`, `components.rs`) and `shell/sidebar.rs`.

## Colours (`colors.rs`)

Roles live in `DesignColors`, read with `colors(cx)`. They map onto GPUI Kit's
theme; there is no second theme global.

| Role | Warm Dark | Use |
| --- | --- | --- |
| bg | `#161412` | window, title bar, status bar |
| surface | `#1f1d1b` | sidebar, cards, inputs, menus |
| fg / fg_2 | `#faf9f6` / `#afaeac` | primary / secondary text |
| muted / meta | `#868584` / `#666469` | counts, status, hints |
| border | `#e2e2e259` | every 1px line |
| veil | `#ffffff0a` | hover and active fills |
| accent (+ on, hover, active) | `#353534` (`#afaeac`, `#454545`, `#2c2c2b`) | primary buttons |
| focus_ring | `#faf9f680` | keyboard focus |
| success / warn / danger | `#16a34a` / `#eab308` / `#dc2626` | status only |

Warm Dark uses these exact values. Every other theme gets values derived by
mixing its background toward its foreground. No amber anywhere.

## Tokens (`tokens.rs`)

- Spacing `SPACE_*` on a 4px grid.
- Radius: XS 4, SM 6, IMG 8 (OS tiles), MD 12 (cards), LG 14 (menus,
  palette), CTA 50, FULL.
- Text sizes `TEXT_*`; weights 400 and 500 only.
- Borders are 1px only.
- Sidebar rows: `SIDEBAR_ROW_HEIGHT` 32, `SIDEBAR_COMPACT_ROW` 40,
  `SIDEBAR_ICON` 16, `SIDEBAR_ICON_GAP` 10.
- Shadows (none is the default: no shadow call):
  - ring (1px spread, the active state);
  - raised (floating layers only);
  - focus (2px spread).

## Components (`components.rs`)

- `section_label`: uppercase muted 12px (`TEXT_LABEL`).
- Buttons are GPUI Kit `Button`s; the design system has no button helper.
- `text_input`: GPUI Kit `Input`, styled.
- `card`: hover adds the veil and a lighter border.
- `tab`: title-bar tabs; the active one gets the veil and fg.
- `menu_surface`: the completion menu.
- `status_dot`: a 6px dot in a status colour (a live connection, a terminal
  bell, unsaved changes).
- `divider`.

## Sidebar (`shell/sidebar.rs`)

- 220px wide on the surface colour, with a 1px right border.
- Hosts, Favorites, Keys, SFTP and Snippets sit at the top. Hosts, Favorites,
  Keys and Snippets show a count, but only when it isn't zero. Settings sits
  at the bottom, below a divider.
- Where data lives (Local only, Synced…) is shown once, in the status bar.
- Rows are 32px with a 16px icon and 14px labels (`TEXT_NAV`), the size of
  list text, so navigation doesn't outweigh the content. Hover shows the veil;
  the active row adds the ring; keyboard focus shows the focus shadow.
- Rows are tab stops. ↑/↓ move between them; Enter or Space opens one and
  keeps focus in the sidebar.
- Compact mode is 64px wide with 40px icon-only rows and tooltips.
  - Windows under 1100pt are always compact; the title-bar toggle expands one
    for now, and that choice isn't saved.
  - In wider windows the toggle switches compact mode and saves it as
    `layout.sidebar_collapsed`.

## Settings (`settings/page.rs`)

- Built on GPUI Kit's `setting::Settings`: a 200px sidebar with a search box
  (it matches titles, descriptions and keywords) and one page at a time —
  Appearance, Terminal, Sync, Data. A page's groups are outlined cards.
- Each row puts the title and a one-line description on the left and the
  control on the right; narrow windows stack them.
- A setting that differs from its default gets a reset button, and the page
  header resets the whole page.
- Theme mode is a System / Light / Dark button group. The terminal font group
  ends with a live preview in the chosen font and size.
- The status bar's sync state opens Settings → Sync.

## Deviations from the spec

- GPUI Kit `PopupMenu`, `Select`, the command palette dialog and the
  `DropdownButton` keep their own surfaces and shadow. Only the palette's
  radius was changed.
- Icons are Lucide `IconName`s; no new SVG files.
- No letter-spacing (GPUI has none) and no motion.
- Hover states were checked in code only. Automated review is keyboard-only,
  so a pointer hover can't be screenshotted.

## Tests

- `the_sidebar_navigates_by_click_and_keyboard_and_shows_counts`
- `the_sidebar_toggle_saves_compact_mode_and_hides_counts`
- `a_narrow_window_is_compact_and_the_toggle_expands_it_without_saving`
- `the_library_tab_is_a_design_tab`
