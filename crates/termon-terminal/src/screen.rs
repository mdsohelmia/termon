//! Render snapshots: rows of styled runs with resolved colors, plus the
//! cursor.

use alacritty_terminal::{
    term::cell::Flags,
    vte::ansi::{Color, CursorShape as VteCursor, NamedColor},
};

use crate::{GridSize, Rgb, Terminal, is_spacer};

impl Terminal {
    /// Everything visible, one line per row with trailing spaces trimmed.
    pub fn visible_text(&self) -> String {
        self.screen()
            .lines
            .iter()
            .map(|line| {
                line.runs
                    .iter()
                    .map(|run| run.text.as_str())
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// A render snapshot of the visible rows.
    pub fn screen(&self) -> Screen {
        let content = self.term.renderable_content();
        let offset = content.display_offset as i32;
        let palette = &self.palette;
        let colors = content.colors;
        let resolve = |color: Color, bold: bool| -> Rgb {
            match color {
                Color::Spec(rgb) => rgb.into(),
                Color::Indexed(i) => {
                    let i = if bold && i < 8 { i + 8 } else { i };
                    colors[usize::from(i)]
                        .map(Rgb::from)
                        .unwrap_or_else(|| palette.indexed(i))
                }
                Color::Named(name) => {
                    let index = name as usize;
                    let index = if bold && index < 8 { index + 8 } else { index };
                    if let Some(rgb) = colors[index] {
                        return rgb.into();
                    }
                    match name {
                        NamedColor::Foreground | NamedColor::BrightForeground => palette.foreground,
                        NamedColor::Background => palette.background,
                        NamedColor::Cursor => palette.cursor,
                        NamedColor::DimForeground => palette.foreground.dim(),
                        n if (n as usize) < 16 => palette.ansi[index.min(15)],
                        // DimBlack … DimWhite follow the dim foreground.
                        n => palette.ansi[(n as usize - NamedColor::DimBlack as usize) % 8].dim(),
                    }
                }
            }
        };

        let mut lines: Vec<ScreenLine> =
            (0..self.size.rows).map(|_| ScreenLine::default()).collect();
        for indexed in content.display_iter {
            let row = indexed.point.line.0 + offset;
            let Some(line) = usize::try_from(row).ok().and_then(|r| lines.get_mut(r)) else {
                continue;
            };
            let cell = indexed.cell;
            let flags = cell.flags;
            if is_spacer(cell) {
                continue;
            }
            let bold = flags.contains(Flags::BOLD);
            let mut fg = resolve(cell.fg, bold);
            let mut bg = resolve(cell.bg, false);
            if flags.contains(Flags::DIM) {
                fg = fg.dim();
            }
            if flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if flags.contains(Flags::HIDDEN) {
                fg = bg;
            }
            if content.selection.is_some_and(|s| s.contains(indexed.point)) {
                bg = palette.selection;
            }
            let style = Style {
                fg,
                bg,
                bold,
                italic: flags.contains(Flags::ITALIC),
                underline: flags.intersects(Flags::ALL_UNDERLINES),
                strike: flags.contains(Flags::STRIKEOUT),
            };
            let wide = flags.contains(Flags::WIDE_CHAR);
            let col = indexed.point.column.0 as u16;
            let extends = line.runs.last().is_some_and(|run| {
                !wide && !run.wide && run.style == style && run.col + run.cols == col
            });
            if !extends {
                line.runs.push(Run {
                    col,
                    cols: 0,
                    // Most runs are short; avoid regrowing for typical words.
                    text: String::with_capacity(16),
                    style,
                    wide,
                });
            }
            if let Some(run) = line.runs.last_mut() {
                run.text.push(if cell.c == '\t' { ' ' } else { cell.c });
                if let Some(extra) = cell.zerowidth() {
                    run.text.extend(extra);
                }
                run.cols += if wide { 2 } else { 1 };
            }
        }

        let cursor = content.cursor;
        let cursor_row = cursor.point.line.0 + offset;
        let cursor = (cursor.shape != VteCursor::Hidden
            && (0..i32::from(self.size.rows)).contains(&cursor_row))
        .then(|| CursorView {
            col: cursor.point.column.0 as u16,
            row: cursor_row as u16,
            shape: match cursor.shape {
                VteCursor::Underline => CursorShape::Underline,
                VteCursor::Beam => CursorShape::Beam,
                VteCursor::HollowBlock => CursorShape::Hollow,
                _ => CursorShape::Block,
            },
            color: colors[NamedColor::Cursor as usize]
                .map(Rgb::from)
                .unwrap_or(palette.cursor),
        });

        Screen {
            size: self.size,
            background: palette.background,
            lines,
            cursor,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Style {
    pub fg: Rgb,
    pub bg: Rgb,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
}

/// Consecutive cells with one style. A wide (CJK, emoji) character is always
/// its own run, two cells wide.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub col: u16,
    pub cols: u16,
    pub text: String,
    pub style: Style,
    pub wide: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScreenLine {
    pub runs: Vec<Run>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorShape {
    Block,
    Underline,
    Beam,
    Hollow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CursorView {
    pub col: u16,
    pub row: u16,
    pub shape: CursorShape,
    pub color: Rgb,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Screen {
    pub size: GridSize,
    pub background: Rgb,
    pub lines: Vec<ScreenLine>,
    pub cursor: Option<CursorView>,
}
