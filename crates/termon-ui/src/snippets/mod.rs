//! Saved commands: the Snippets page, the snippet form, and running a
//! snippet in the terminal (see [`run`]).

mod form;
mod page;
mod run;
mod store;

use gpui_kit::component::{WindowExt as _, button::ButtonVariant, notification::Notification};
use gpui_kit::{App, KeyBinding, SharedString, Window};
use termon_core::SnippetId;

pub(crate) use form::open_snippet_sheet;
pub(crate) use page::SnippetsPage;
pub(crate) use run::{Reach, open_picker, run, snippet_row};
pub(crate) use store::SnippetStore;

gpui_kit::actions!(
    snippets,
    [
        /// Pick a snippet and type it into the focused pane.
        RunSnippet,
        /// Pick a snippet and type it into every pane of the tab.
        RunSnippetOnAllPanes,
    ]
);

pub(crate) fn init(cx: &mut App) {
    store::init(cx);
    let ctx = Some(crate::actions::WORKSPACE_CONTEXT);
    if cfg!(target_os = "macos") {
        cx.bind_keys([
            KeyBinding::new("cmd-shift-s", RunSnippet, ctx),
            KeyBinding::new("cmd-alt-shift-s", RunSnippetOnAllPanes, ctx),
        ]);
    } else {
        cx.bind_keys([
            KeyBinding::new("ctrl-shift-s", RunSnippet, ctx),
            KeyBinding::new("ctrl-alt-shift-s", RunSnippetOnAllPanes, ctx),
        ]);
    }
}

/// Asks for confirmation, then deletes a snippet.
pub(crate) fn confirm_delete_snippet(id: SnippetId, window: &mut Window, cx: &mut App) {
    let Some(name) = SnippetStore::global(cx)
        .read(cx)
        .snippet(id)
        .map(|s| SharedString::from(s.name.clone()))
    else {
        return;
    };
    window.open_alert_dialog(cx, move |alert, _, _| {
        alert
            .title(SharedString::from(format!("Delete snippet “{name}”?")))
            .description("This can’t be undone.")
            .confirm()
            .ok_text("Delete snippet")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, window, cx| {
                let task = SnippetStore::global(cx).update(cx, |store, cx| store.delete(id, cx));
                window
                    .spawn(cx, async move |cx| {
                        if let Err(error) = task.await {
                            cx.update(|window, cx| {
                                window.push_notification(
                                    Notification::error(format!(
                                        "Couldn’t delete the snippet. {error}"
                                    )),
                                    cx,
                                )
                            })
                            .ok();
                        }
                    })
                    .detach();
                true
            })
    });
}
