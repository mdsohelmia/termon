# Terminal engine

Status: **implemented** (Phase 3, first cut). Crate: `termon-terminal`
(GPUI-free) over `alacritty_terminal` 0.26; the view lives in
`termon-ui/src/sessions`.

## Pipeline

```
SSH shell ─bounded mpsc─▶ SessionService ─bounded mpsc (256)─▶ SessionView task
   (core merges waiting output into chunks of up to 64 KiB; the view handles
    up to 512 events or 1 MiB of output per UI update, then yields a frame)
      Terminal::advance(bytes) ─▶ alacritty Term + vte Processor
         └─▶ Effect::Reply (DSR/DA/colour/size answers) ─▶ written back to the server
      cx.notify ─▶ canvas: prepaint measures + resizes, paint takes Terminal::screen()
GPUI key / mouse / wheel ─▶ encode_key / encode_paste / selection / scroll ─▶ SessionInput
```

Alacritty's `EventLoop` and PTY are not used: bytes come from SSH.

## Model (`termon-terminal`)

`lib.rs` holds `Terminal` and its modes; `screen.rs` the render snapshot,
`find.rs` search, `links.rs` link detection, and `keys.rs`, `mouse.rs`,
`palette.rs` input encoding and colours.

- `Terminal::new(GridSize, scrollback, Palette)`; scrollback defaults to
  10 000 lines, capped at 100 000.
- `screen()` returns rows of styled `Run`s (resolved RGB colours, bold/italic/
  underline/strikethrough, selection) and the cursor. Bold maps ANSI 0–7 to
  their bright variants; dim, inverse and hidden are applied. Wide characters
  are their own two-cell runs; combining marks stay with their base cell.
- 256 colours follow xterm's cube and grey ramp; OSC 4/10/11 overrides are honoured.
- Modes: application cursor, bracketed paste, alternate screen, alternate scroll.
- Selection: simple, word (double click), line (triple click); copied as text.
- **OSC 52 is disabled**: the server can't read or set the clipboard.
- `encode_key` follows xterm: CSI/SS3 arrows (DECCKM), `CSI 1;m X` modifiers,
  `CSI n~` editing and F5–F12 keys, Ctrl → C0 codes, Shift+Tab → `CSI Z`.
  `encode_paste` converts newlines to CR, and with bracketed paste strips any
  embedded end marker so a paste can't break out.

## View

- One GPUI `canvas` per tab paints background quads for non-default
  backgrounds, the cursor (block when focused, hollow when not; beam and
  underline shapes), and one shaped line per run with
  `force_width = cell width` so glyphs stay on the grid.
- Font: the theme's mono family and size; line height 1.3×; 10 px padding.
- Prepaint fits the grid to the tab and sends `window-change` when it changes.
- Keys: ⌘ shortcuts stay with the app; ⌘C / ⌘V copy and paste
  (Ctrl+Shift+C / V on Linux, where the app's plain Ctrl shortcuts are switched
  off inside the terminal). On macOS Option composes characters as in
  Terminal.app unless Settings → Terminal → "Use Option as Meta" is on; on
  Linux Alt is Meta.
- Text input: printable text goes through the platform text-input protocol
  (`EntityInputHandler`), not key events, so dead keys, Option-composed
  characters, emoji and input methods (Chinese, Japanese, Korean) work.
  Composing text is drawn underlined at the cursor and the candidate window
  sits there; only committed text is sent. Control keys, arrows and Meta
  combinations are encoded from key events as before.
- Cursor: blinks (530 ms) only when the program asks for it (DECSCUSR), and
  stays solid while typing.
- Focus reports (mode 1004) are sent on focus changes when a program asks.
- Title (OSC 0/2) shows as the tab's tooltip; the bell marks a background
  tab with a dot until it's opened.
- Mouse reporting (modes 1000/1002/1003; normal, UTF-8 and SGR encodings):
  clicks, drags, motion and wheel go to programs that ask (vim, tmux, htop).
  Shift keeps the pointer for selecting text, as in xterm.
- Links: ⌘-click (Ctrl-click on Linux) opens an OSC 8 hyperlink or a plain
  `http(s)://` URL under the pointer. Only `http`, `https` and `mailto` open;
  URLs wrapped across rows aren't joined.
- Right-click menu: Copy, Paste, Select All, Find…, Clear. ⌘A selects all,
  ⌘⇧K clears history (and the screen at a prompt, via Ctrl+L to the shell;
  ⌘K stays the command palette).
- Find (⌘F): plain text, case-insensitive unless it has capitals; Enter goes
  to the next older match, Shift+Enter newer, wrapping around; the match is
  selected and scrolled into view; Esc closes and leaves it selected.
- Font: Settings → Terminal sets the family and size (⌘+ / ⌘− / ⌘0 in a
  terminal), saved and applied to every tab; scrollback length (1 000 to
  100 000) applies to open tabs too. Copy on select is optional.
- Wheel scrolls the history; in full-screen programs with alternate scroll it
  sends arrow keys instead. Typing returns to the bottom.
- Colours: a theme file's own `terminal` block (16 ANSI colours, foreground,
  background, cursor, selection); other themes get a palette
  derived from their UI colours. Changing theme recolours open terminals.

## Completion menu

The engine is `termon-suggest` (pure, GPUI-free); the view decides when to
show its answers. Nothing is installed on the server. The full design (specs,
providers, fetching, quoting, keys) is in [COMPLETION.md](COMPLETION.md).

- **Prompt detection:** the shell's line editor turns bracketed paste on at a
  prompt and off while a command runs (bash/readline, zsh/zle). So the menu
  only appears with bracketed paste on, no alternate screen, and the view
  at the bottom. It's never shown in vim or less, or at password prompts.
- **Where input starts:** the cursor position when the shell draws its prompt
  (after Enter/Ctrl+C, from output). On the first prompt it's the cursor at
  the first key. Input is the prompt row's text from there to the cursor;
  text after the cursor counts too (up to a zsh right-hand prompt, cut at a
  4-space gap), and the menu stays closed with the cursor inside a word.
- **Long commands:** a command that wraps onto more rows is followed along
  the terminal's soft-wrap flags. The anchor keeps the prompt's own text,
  not a screen row, so it holds as the screen scrolls; input counts only
  while the cursor's line still starts with that prompt (a `> `
  continuation row doesn't).
- **Shell marks:** `marks.rs` picks OSC 7 (folder) and OSC 133 A/B/C/D
  (prompt, input, command, status) out of the output stream, across chunk
  boundaries; the emulator itself ignores them. Each becomes
  `Effect::Shell` with the cursor position where it ended. A body is capped
  at 4 KiB; folders with control characters are dropped, and a shell name
  must be alphanumeric (at most 16 characters). `Terminal::remove_lines_above`
  deletes rows above the cursor locally; it scrubs the integration hook's echo.
- **Keys:** Tab types the highlighted item, → or End types the grey hint, and
  ↑/↓ (PgUp/PgDn) move the highlight, after which Enter types the item and
  runs the line. Esc closes the menu until the input changes. With no menu,
  Tab and Shift+Tab go to the shell (bound in the `Terminal` key context,
  since GPUI Kit otherwise moves focus on Tab).
- **History:** a command is read from the screen at the line break after
  Enter, so it includes everything the shell echoed. Commands starting with
  a space, or that look like they carry a secret, aren't saved
  (`should_record`). Storage is `command_history` (migration 4), 500 per
  host, deleted with the host. Settings → Terminal turns suggestions off
  (and stops saving), turns shell integration on, and clears history.

## Not yet

Damage-driven re-shaping (all visible rows are shaped every frame; GPUI caches
line layouts between frames), hover underline for links, regex search and a
match count, URLs wrapped across rows, a visual bell for the active tab,
Kitty keyboard protocol.

## Performance

`cargo run --release -p termon-terminal --example throughput` (Apple
Silicon, release build, 2026-12-11) gives:

- parsing mixed `ls --color`, log and 256/true-colour output: ~160–180 MiB/s;
- `screen()` for a full 200×50 grid: ~88 µs (219 µs before runs were built
  without a `String` per cell).

These numbers cover the model only. Paint cost in GPUI hasn't been measured yet.

## Tests

16 unit tests in `termon-terminal` (including WCAG contrast) (grid text and cursor, SGR runs, wide
characters, query replies, OSC 52 ignored, scrollback/resize, modes,
selection, xterm key and paste encoding). The UI test
`double_clicking_a_host_opens_a_live_terminal` types into a real session and
reads the echo back from the grid, then cuts the connection and checks the
tab reconnects with its scrollback and accepts typing again.
`the_completion_menu_completes_with_tab_and_learns_commands` completes a command
and subcommand with Tab, records the command at Enter, offers it from history,
closes on Esc, runs a chosen item with ↓/Enter, and sends Tab to the shell with
no menu. `termon-suggest` and the prompt have their own tests; see
[COMPLETION.md](COMPLETION.md#tests).
`a_server_outage_keeps_the_tab_and_offers_reconnect_now` takes the server down,
checks the retry bar, types while down, brings it back, and checks "Reconnect
now" works and the offline keys were never sent. Manually checked against Ubuntu 24.04:
login banner, prompt, `ls --color`, `uname -a`, `stty size` matching the
window, `exit`.
