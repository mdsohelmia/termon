//! Painting the terminal grid.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    App, BorderStyle, Bounds, Entity, Font, FontStyle, FontWeight, Hsla, IntoElement, Pixels,
    SharedString, StrikethroughStyle, Styled as _, TextAlign, TextRun, UnderlineStyle, Window,
    canvas, fill, font, outline, point, px, rgb, size,
};
use termon_terminal::{CursorShape, GridSize, Rgb, Run, Screen};

use super::view::{GridLayout, SessionView};

/// Space between the grid and the edges of the tab.
const PADDING: Pixels = px(10.);
const LINE_HEIGHT: f32 = 1.3;

pub(super) fn hsla(color: Rgb) -> Hsla {
    rgb((u32::from(color.r) << 16) | (u32::from(color.g) << 8) | u32::from(color.b)).into()
}

struct Metrics {
    font: Font,
    font_size: Pixels,
    cell: gpui_kit::Size<Pixels>,
}

fn metrics(window: &mut Window, cx: &App) -> Metrics {
    let theme = cx.theme();
    let settings = crate::settings::SettingsModel::global(cx)
        .read(cx)
        .settings()
        .terminal
        .clone();
    let family = settings
        .font_family
        .clone()
        .filter(|f| !f.trim().is_empty())
        .map(SharedString::from)
        .unwrap_or_else(|| theme.mono_font_family.clone());
    let font = font(family);
    let font_size = settings
        .font_size()
        .map_or(theme.mono_font_size, |size| px(f32::from(size)));
    let text = window.text_system();
    let font_id = text.resolve_font(&font);
    let width = text
        .advance(font_id, font_size, 'm')
        .map(|advance| advance.width)
        .unwrap_or(font_size * 0.6);
    let height = px((f32::from(font_size) * LINE_HEIGHT).round());
    Metrics {
        font,
        font_size,
        cell: size(width, height),
    }
}

/// The grid, sized to fill its parent. Resizing the parent resizes the
/// remote PTY.
pub(super) fn terminal_canvas(view: Entity<SessionView>, focused: bool) -> impl IntoElement {
    canvas(
        {
            let view = view.clone();
            move |bounds, window, cx| {
                let metrics = metrics(window, cx);
                let inner = bounds.size.width - PADDING * 2.;
                let cols = (inner / metrics.cell.width).floor().max(1.) as u16;
                let rows = ((bounds.size.height - PADDING * 2.) / metrics.cell.height)
                    .floor()
                    .max(1.) as u16;
                let layout = GridLayout {
                    origin: bounds.origin + point(PADDING, PADDING),
                    cell: metrics.cell,
                };
                view.update(cx, |view, _| view.fit(GridSize::new(cols, rows), layout));
                (metrics, layout)
            }
        },
        move |bounds, (metrics, layout), window, cx| {
            let (screen, cursor_shown, marked, ghost, focus) = {
                let view = view.read(cx);
                (
                    view.terminal.screen(),
                    view.cursor_shown(),
                    view.marked_text().map(str::to_owned),
                    view.ghost().map(str::to_owned),
                    view.focus_handle_ref().clone(),
                )
            };
            // Typed text arrives through the platform's text input (IME).
            window.handle_input(
                &focus,
                gpui_kit::ElementInputHandler::new(bounds, view.clone()),
                cx,
            );
            paint(&screen, &metrics, layout, focused, cursor_shown, window, cx);
            if let Some(marked) = marked {
                paint_marked(&screen, &marked, &metrics, layout, window, cx);
            } else if let Some(ghost) = ghost {
                paint_ghost(&screen, &ghost, &metrics, layout, window, cx);
            }
        },
    )
    .size_full()
}

fn run_font(base: &Font, run: &Run) -> Font {
    Font {
        weight: if run.style.bold {
            FontWeight::BOLD
        } else {
            FontWeight::NORMAL
        },
        style: if run.style.italic {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        },
        ..base.clone()
    }
}

fn paint(
    screen: &Screen,
    m: &Metrics,
    layout: GridLayout,
    focused: bool,
    cursor_shown: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let cell = m.cell;
    let at = |col: u16, row: u16| {
        layout.origin + point(cell.width * f32::from(col), cell.height * f32::from(row))
    };

    // Backgrounds that differ from the tab's.
    for (row, line) in screen.lines.iter().enumerate() {
        for run in &line.runs {
            if run.style.bg != screen.background {
                let bounds = Bounds::new(
                    at(run.col, row as u16),
                    size(cell.width * f32::from(run.cols), cell.height),
                );
                window.paint_quad(fill(bounds, hsla(run.style.bg)));
            }
        }
    }

    // Block cursor under the text, so the glyph can be redrawn over it.
    let cursor = screen.cursor.filter(|_| cursor_shown || !focused);
    if let Some(cursor) = cursor {
        let origin = at(cursor.col, cursor.row);
        let color = hsla(cursor.color);
        let bounds = Bounds::new(origin, cell);
        match (cursor.shape, focused) {
            (CursorShape::Block, true) => window.paint_quad(fill(bounds, color)),
            (CursorShape::Block | CursorShape::Hollow, _) => {
                window.paint_quad(outline(bounds, color, BorderStyle::Solid));
            }
            (CursorShape::Beam, _) => {
                window.paint_quad(fill(Bounds::new(origin, size(px(2.), cell.height)), color));
            }
            (CursorShape::Underline, _) => window.paint_quad(fill(
                Bounds::new(
                    origin + point(px(0.), cell.height - px(2.)),
                    size(cell.width, px(2.)),
                ),
                color,
            )),
        }
    }

    for (row, line) in screen.lines.iter().enumerate() {
        for run in &line.runs {
            if run.text.trim().is_empty() && !run.style.underline && !run.style.strike {
                continue;
            }
            let mut color = hsla(run.style.fg);
            let under_cursor = cursor.is_some_and(|c| {
                focused
                    && c.shape == CursorShape::Block
                    && c.row as usize == row
                    && (run.col..run.col + run.cols).contains(&c.col)
            });
            if under_cursor && run.cols == 1 {
                color = hsla(screen.background);
            }
            let text_run = TextRun {
                len: run.text.len(),
                font: run_font(&m.font, run),
                color,
                background_color: None,
                underline: run.style.underline.then(|| UnderlineStyle {
                    thickness: px(1.),
                    color: Some(color),
                    wavy: false,
                }),
                strikethrough: run.style.strike.then(|| StrikethroughStyle {
                    thickness: px(1.),
                    color: Some(color),
                }),
            };
            let force = (!run.wide).then_some(cell.width);
            let shaped = window.text_system().shape_line(
                SharedString::from(run.text.clone()),
                m.font_size,
                std::slice::from_ref(&text_run),
                force,
            );
            let _ = shaped.paint(
                at(run.col, row as u16),
                cell.height,
                TextAlign::Left,
                None,
                window,
                cx,
            );

            // Redraw the cell under a block cursor in the background color.
            if let Some(c) = cursor.filter(|_| under_cursor && run.cols > 1)
                && let Some(ch) = run.text.chars().nth(usize::from(c.col - run.col))
            {
                let glyph = window.text_system().shape_line(
                    SharedString::from(ch.to_string()),
                    m.font_size,
                    &[TextRun {
                        len: ch.len_utf8(),
                        color: hsla(screen.background),
                        underline: None,
                        strikethrough: None,
                        ..text_run
                    }],
                    Some(cell.width),
                );
                let _ = glyph.paint(
                    at(c.col, c.row),
                    cell.height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            }
        }
    }
}

/// Text being composed with an input method, drawn over the cursor with an
/// underline on the terminal's background, until the IME commits it.
fn paint_marked(
    screen: &Screen,
    marked: &str,
    m: &Metrics,
    layout: GridLayout,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(cursor) = screen.cursor else {
        return;
    };
    let origin = layout.origin
        + point(
            m.cell.width * f32::from(cursor.col),
            m.cell.height * f32::from(cursor.row),
        );
    let color = hsla(cursor.color);
    let run = TextRun {
        len: marked.len(),
        font: m.font.clone(),
        color,
        background_color: None,
        underline: Some(UnderlineStyle {
            thickness: px(1.),
            color: Some(color),
            wavy: false,
        }),
        strikethrough: None,
    };
    let shaped = window.text_system().shape_line(
        SharedString::from(marked.to_owned()),
        m.font_size,
        std::slice::from_ref(&run),
        None,
    );
    let width = shaped.width.max(m.cell.width);
    window.paint_quad(fill(
        Bounds::new(origin, size(width, m.cell.height)),
        hsla(screen.background),
    ));
    let _ = shaped.paint(origin, m.cell.height, TextAlign::Left, None, window, cx);
}

/// The completion hint: grey text from the cursor to the end of the row,
/// what → would type.
fn paint_ghost(
    screen: &Screen,
    ghost: &str,
    m: &Metrics,
    layout: GridLayout,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(cursor) = screen.cursor else {
        return;
    };
    let room = usize::from(screen.size.cols.saturating_sub(cursor.col));
    // One cell per character; wide characters would misplace the rest.
    let text: String = ghost
        .chars()
        .take_while(|c| !c.is_control())
        .take(room)
        .collect();
    if text.is_empty() {
        return;
    }
    let origin = layout.origin
        + point(
            m.cell.width * f32::from(cursor.col),
            m.cell.height * f32::from(cursor.row),
        );
    let mut color = hsla(cursor.color);
    color.a *= 0.4;
    let run = TextRun {
        len: text.len(),
        font: m.font.clone(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let shaped = window.text_system().shape_line(
        SharedString::from(text),
        m.font_size,
        std::slice::from_ref(&run),
        Some(m.cell.width),
    );
    let _ = shaped.paint(origin, m.cell.height, TextAlign::Left, None, window, cx);
}
