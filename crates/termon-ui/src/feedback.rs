//! Telling the user how background work went: failed saves and deletes, and
//! a store that is still loading or couldn't load.

use std::fmt::Display;

use gpui_kit::component::{
    ActiveTheme as _, WindowExt as _, notification::Notification, spinner::Spinner,
};
use gpui_kit::{
    AnyElement, App, IntoElement, ParentElement as _, SharedString, Styled as _, Task, Window, div,
};

use crate::store::LoadState;

/// Waits for `task` and, if it fails, says so in a notification:
/// “Couldn’t {what}. {error}”.
pub(crate) fn report_err<T: 'static, E: Display + 'static>(
    task: Task<Result<T, E>>,
    what: &'static str,
    window: &Window,
    cx: &App,
) {
    window
        .spawn(cx, async move |cx| {
            if let Err(error) = task.await {
                cx.update(|window, cx| {
                    window.push_notification(
                        Notification::error(format!("Couldn’t {what}. {error}")),
                        cx,
                    )
                })
                .ok();
            }
        })
        .detach();
}

/// What a page shows instead of its list while its store isn't ready: a
/// spinner, or why loading failed. `None` once the store is ready.
pub(crate) fn load_state_view(state: &LoadState, noun: &str, cx: &App) -> Option<AnyElement> {
    match state {
        LoadState::Loading => Some(
            gpui_kit::component::h_flex()
                .p_6()
                .justify_center()
                .child(Spinner::new())
                .into_any_element(),
        ),
        LoadState::Failed(error) => Some(
            div()
                .p_6()
                .text_color(cx.theme().danger)
                .child(SharedString::from(format!("Couldn’t load {noun}. {error}")))
                .into_any_element(),
        ),
        LoadState::Ready => None,
    }
}
