//! A searchable list in a dialog, shared by the command palette and the
//! snippet and key pickers.

use std::{cell::Cell, rc::Rc};

use gpui_kit::component::{
    WindowExt as _,
    command::{Command, CommandState},
};
use gpui_kit::{
    App, AppContext as _, Entity, Focusable as _, ParentElement as _, Styled as _, Window, px,
};

use crate::theme::tokens::RADIUS_LG;

/// Opens a [`Command`] list near the top of the window, like Spotlight, so
/// results grow downward, with its query field focused. `build` adds the
/// groups, empty state and confirm handling to the styled list on every
/// render; it gets the list's state for reading the query.
pub(crate) fn open_command_picker(
    placeholder: &'static str,
    aria_label: &'static str,
    window: &mut Window,
    cx: &mut App,
    build: impl Fn(Command, &Entity<CommandState>, &mut Window, &mut App) -> Command + 'static,
) {
    let state = cx.new(|cx| CommandState::new(window, cx));
    let focused = Rc::new(Cell::new(false));
    let build = Rc::new(build);
    window.open_dialog(cx, move |dialog, _, _| {
        let (state, focused, build) = (state.clone(), focused.clone(), build.clone());
        dialog
            .close_button(false)
            .p_0()
            .width(px(620.))
            .margin_top(px(72.))
            .content(move |content, window, cx| {
                if !focused.replace(true) {
                    let state = state.clone();
                    window.defer(cx, move |window, cx| {
                        state.read(cx).focus_handle(cx).focus(window, cx);
                    });
                }
                let command = Command::new(&state)
                    .bordered(false)
                    .rounded(RADIUS_LG)
                    .placeholder(placeholder)
                    .aria_label(aria_label)
                    .max_h(gpui_kit::rems(28.));
                content.child(build(command, &state, window, cx))
            })
    });
}
