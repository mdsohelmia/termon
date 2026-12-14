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
mixing its background toward its foreground. Text roles then keep a floor of
contrast over both the background and the surface: fg_2 7:1, muted 4.5:1
(WCAG AA), meta 3:1, or the theme's own foreground where that is softer.
GPUI Kit's muted, tab, sidebar and button text use the same roles.
No amber anywhere.

## Tokens (`tokens.rs`)

- Spacing `SPACE_*` on a 4px grid.
- Radius: XS 4, SM 6, IMG 8 (OS tiles), MD 12 (cards), LG 14 (menus,
  palette), CTA 50, FULL.
- Text sizes `TEXT_*`; weights 400 and 500 only.
- Borders are 1px only.
- Sidebar: `SIDEBAR_WIDTH` 220 (dragged within `SIDEBAR_MIN_WIDTH` 180 to
  `SIDEBAR_MAX_WIDTH` 480 by an 8px `SIDEBAR_RESIZE_HANDLE`),
  `SIDEBAR_COMPACT_WIDTH` 44 (the rail). Rows: `SIDEBAR_ROW_HEIGHT` 28,
  `SIDEBAR_COMPACT_ROW` 34 (rail cells, `SIDEBAR_RAIL_RADIUS` 9),
  `SIDEBAR_ICON` 16, `SIDEBAR_ICON_GAP` 10. Fills: `SIDEBAR_ACTIVE_ALPHA`
  8% and `SIDEBAR_HOVER_ALPHA` 6% of the foreground; the active rail cell's
  ring is `SIDEBAR_RAIL_RING` 1.5px in `highlight`.
- Title-bar tabs: `TAB_MIN_WIDTH` 44 to `TAB_MAX_WIDTH` 200, icon only under
  `TAB_ICON_ONLY_BELOW` 80, `TAB_UNDERLINE` 2.
- Shadows (none is the default: no shadow call):
  - ring (1px spread, the active state);
  - raised (floating layers only);
  - focus (2px spread).

## Components (`components.rs`)

- `section_label`: uppercase muted 12px (`TEXT_LABEL`).
- Buttons are GPUI Kit `Button`s; the design system has no button helper.
- `text_input`: GPUI Kit `Input`, styled.
- `card`: hover adds the veil and a lighter border.
- `tab`, `tab_width`, `tab_title`, `tab_close`, `tab_icon_or_close`:
  title-bar tabs (see Title bar).
- `menu_surface`: the completion menu.
- `status_dot`: a 6px dot in a status colour (a live connection, a terminal
  bell, unsaved changes).
- `divider`.

## Title bar (`shell/mod.rs`)

- The start of the bar (the traffic lights on macOS and the sidebar toggle)
  takes the sidebar's fill and width while the sidebar is shown, so the
  sidebar reads as one column from the top of the window. It eases with the
  sidebar when toggled. With no sidebar (a session tab in front), or where
  the lights alone are wider than the rail (macOS, compact), it keeps the
  title bar's own look.
- No line runs under that column. The line under the rest of the bar, and
  the one between the column and the tabs, appear only where the two
  backgrounds don't differ, in the faint `divider` colour.
- Tabs (the library first, then sessions and files) share the free width
  equally, each 44–200px; below 44 the strip scrolls and "+" stays outside
  it. The room is measured each frame and shared out on the next.
- The active tab has a lighter fill, primary text and a 2px underline in
  `highlight` (the theme's accent); no outline. Inactive tabs are flat and
  take the veil on hover.
- The close button shows on the active tab and on a hovered one; hidden ones
  keep their place. A middle click closes a tab the same way (a file with
  unsaved changes asks first).
- Under 80px a tab shows only its icon; on hover the close button takes its
  place.
- Tabs drag to reorder; a tab dropped on a pane's edge becomes a split.

## Sidebar (`shell/sidebar.rs`)

- 220px wide by default on the surface colour, with no edge line: the fill
  against the page is the edge.
- Its right edge drags the width, 180–480px: an invisible 8px band with a
  resize cursor and a faint line while hovered or dragged. The width is saved
  when the drag ends, as `layout.sidebar_width` (clamped when loaded).
- Hosts, Favorites, Keys, SFTP and Snippets sit at the top. Hosts, Favorites,
  Keys and Snippets show a count, but only when it isn't zero. Settings sits
  at the bottom, below a divider.
- Where data lives (Local only, Synced…) is shown once, in the status bar.
- Rows are 28px with 6px corners, a 16px icon and 14px labels (`TEXT_NAV`),
  the size of list text, so navigation doesn't outweigh the content. The
  active row has a soft fill (8% of the foreground), a hovered row a lighter
  one (6%) that eases in and out; keyboard focus shows the focus shadow.
- Rows are tab stops. ↑/↓ move between them; Enter or Space opens one and
  keeps focus in the sidebar.
- Compact mode is a 44px rail of 34px icon cells with 9px corners; each names
  itself in a tooltip. The active cell has a 1.5px ring in `highlight`
  instead of the fill. The rail can't be dragged wider.
  - Windows under 1100pt are always compact; the title-bar toggle expands one
    for now, and that choice isn't saved.
  - In wider windows the toggle switches compact mode and saves it as
    `layout.sidebar_collapsed`. The width eases between the two (instantly
    with Reduce Motion on).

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
- `the_sidebar_edge_drags_its_width_within_range_and_saves_it`
- `the_collapsed_sidebar_is_a_44_px_rail_without_a_resize_edge`
- `tabs_share_the_width_between_44_and_200_px_and_scroll_past_that`
- `a_middle_click_closes_a_tab`
- `the_library_tab_is_a_design_tab`
