# Themes

Every theme is a Termon theme file: GPUI Kit's theme JSON, plus an optional
`terminal` block per theme with the session colours (`ansi`: sixteen colours,
black to bright white; `foreground`, `background`, `cursor`, `selection`).
Without the block, the terminal colours are derived from the UI colours.

- `termon.json`: Termon Dark and Termon Light, the defaults. Their colours
  are those of Muxy's default themes ("Muxy" and "Muxy Light") from
  [muxy-app/muxy](https://github.com/muxy-app/muxy), Apache License 2.0,
  Copyright 2026 Muxy and its contributors (see `extra/LICENSE` for the
  licence text). The UI colours were derived from them.
- `warm.json`: Warm, Termon's earlier house style.
- `tokyonight.json`, `catppuccin.json`, `gruvbox.json`, `solarized.json`:
  from GPUI Kit (`LICENSE-gpui-kit-themes`).
- `extra/`: converted from Warp's theme collection (see `extra/README.md`).
