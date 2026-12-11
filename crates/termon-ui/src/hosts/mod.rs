//! Host management: the shared host store, the Hosts and Favorites
//! pages, the host sheet and the group dialog.
//!
//! Every host command is a function here, so cards, rows, menus and key
//! bindings run identical code.

mod form;
mod group_form;
mod import;
mod page;
pub(crate) mod store;

use gpui_kit::component::{WindowExt as _, button::ButtonVariant, notification::Notification};
use gpui_kit::{App, SharedString, Window};
use termon_hosts::{GroupId, HostId};

pub(crate) use form::{HostFormMode, open_host_sheet, open_host_sheet_with};
pub(crate) use group_form::open_group_dialog;
pub(crate) use import::open_openssh_import;
#[cfg(test)]
pub(crate) use import::open_openssh_import_from;
pub(crate) use page::HostsPage;
pub(crate) use store::{HostStore, LoadState};

/// Which hosts a page shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HostScope {
    All,
    Favorites,
}

/// Key context of the host cards and rows.
pub(crate) const HOST_LIST_CONTEXT: &str = "HostList";

gpui_kit::actions!(
    hosts,
    [
        /// Select the previous card or row.
        SelectLeft,
        /// Select the next card or row.
        SelectRight,
        /// Select the card above (the previous row in the list).
        SelectUp,
        /// Select the card below (the next row in the list).
        SelectDown,
        /// Connect to the selected host, or open the selected group.
        OpenSelected,
        /// Edit the selected host.
        EditSelected,
        /// Delete the selected host or group (asks first).
        DeleteSelected,
        /// Back to the search field.
        BackToSearch,
    ]
);

pub(crate) fn init(cx: &mut App) {
    store::init(cx);
    let list = Some(HOST_LIST_CONTEXT);
    cx.bind_keys([
        gpui_kit::KeyBinding::new("left", SelectLeft, list),
        gpui_kit::KeyBinding::new("right", SelectRight, list),
        gpui_kit::KeyBinding::new("up", SelectUp, list),
        gpui_kit::KeyBinding::new("down", SelectDown, list),
        gpui_kit::KeyBinding::new("enter", OpenSelected, list),
        gpui_kit::KeyBinding::new("escape", BackToSearch, list),
        gpui_kit::KeyBinding::new("delete", DeleteSelected, list),
    ]);
    if cfg!(target_os = "macos") {
        cx.bind_keys([
            gpui_kit::KeyBinding::new("cmd-e", EditSelected, list),
            gpui_kit::KeyBinding::new("cmd-backspace", DeleteSelected, list),
        ]);
    } else {
        cx.bind_keys([gpui_kit::KeyBinding::new("ctrl-e", EditSelected, list)]);
    }
}

fn notify_error(window: &mut Window, cx: &mut App, message: String) {
    window.push_notification(Notification::error(message), cx);
}

pub(crate) fn edit_host(id: HostId, window: &mut Window, cx: &mut App) {
    open_host_sheet(HostFormMode::Edit(id), window, cx);
}

pub(crate) fn duplicate_host(id: HostId, window: &mut Window, cx: &mut App) {
    let task = HostStore::global(cx).update(cx, |store, cx| store.duplicate(id, cx));
    window
        .spawn(cx, async move |cx| {
            if let Err(error) = task.await {
                cx.update(|window, cx| {
                    notify_error(window, cx, format!("Couldn’t duplicate the host. {error}"))
                })
                .ok();
            }
        })
        .detach();
}

pub(crate) fn toggle_favorite(id: HostId, window: &mut Window, cx: &mut App) {
    let store = HostStore::global(cx);
    let Some(favorite) = store.read(cx).host(id).map(|host| !host.favorite) else {
        return;
    };
    let task = store.update(cx, |store, cx| store.set_favorite(id, favorite, cx));
    window
        .spawn(cx, async move |cx| {
            if let Err(error) = task.await {
                cx.update(|window, cx| {
                    notify_error(window, cx, format!("Couldn’t update the host. {error}"))
                })
                .ok();
            }
        })
        .detach();
}

/// Asks for confirmation, then deletes. Deleting is irreversible, so it uses
/// an alert dialog that names the host.
pub(crate) fn confirm_delete_host(id: HostId, window: &mut Window, cx: &mut App) {
    let Some(name) = HostStore::global(cx)
        .read(cx)
        .host(id)
        .map(|host| SharedString::from(host.name.clone()))
    else {
        return;
    };
    window.open_alert_dialog(cx, move |alert, _, _| {
        alert
            .title(SharedString::from(format!("Delete “{name}”?")))
            .description("Its saved connection details are removed from this computer. This can’t be undone.")
            .confirm()
            .ok_text("Delete")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, window, cx| {
                // Deleting from the edit sheet closes it; the host is gone.
                if window.has_active_sheet(cx) {
                    window.close_sheet(cx);
                }
                let task = HostStore::global(cx).update(cx, |store, cx| store.delete(id, cx));
                window
                    .spawn(cx, async move |cx| {
                        if let Err(error) = task.await {
                            cx.update(|window, cx| {
                                notify_error(window, cx, format!("Couldn’t delete the host. {error}"))
                            })
                            .ok();
                        }
                    })
                    .detach();
                true
            })
    });
}

/// Asks for confirmation, then deletes a group. Its hosts are kept and
/// become ungrouped, which the alert says.
pub(crate) fn confirm_delete_group(
    id: GroupId,
    name: SharedString,
    window: &mut Window,
    cx: &mut App,
) {
    window.open_alert_dialog(cx, move |alert, _, _| {
        alert
            .title(SharedString::from(format!("Delete group “{name}”?")))
            .description("Its hosts are kept and move to Ungrouped.")
            .confirm()
            .ok_text("Delete group")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, window, cx| {
                let task = HostStore::global(cx).update(cx, |store, cx| store.delete_group(id, cx));
                window
                    .spawn(cx, async move |cx| {
                        if let Err(error) = task.await {
                            cx.update(|window, cx| {
                                notify_error(
                                    window,
                                    cx,
                                    format!("Couldn’t delete the group. {error}"),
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
