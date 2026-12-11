//! SSH key management: the key library page, importing and generating keys.
//!
//! Private keys and passphrases go straight to the OS credential store via
//! [`termon_core::KeyService`]; this module only ever holds public data,
//! apart from the text in the import form while it is open.

mod authorize;
mod generate;
mod import;
mod page;
mod store;

use gpui_kit::component::{WindowExt as _, button::ButtonVariant, notification::Notification};
use gpui_kit::{App, ClipboardItem, SharedString, Window};
use termon_keys::KeyId;

pub(crate) use authorize::open_authorize_picker;
pub(crate) use generate::open_generate_dialog;
pub(crate) use import::open_import_sheet;
pub(crate) use page::KeysPage;
pub(crate) use store::KeyStore;

use crate::hosts::HostStore;

pub(crate) fn init(cx: &mut App) {
    store::init(cx);
}

/// Copies a key's public half, ready for `authorized_keys`.
pub(crate) fn copy_public_key(id: KeyId, window: &mut Window, cx: &mut App) {
    let Some(public_key) = KeyStore::global(cx)
        .read(cx)
        .key(id)
        .map(|key| key.public_key.clone())
    else {
        return;
    };
    cx.write_to_clipboard(ClipboardItem::new_string(public_key));
    window.push_notification(
        Notification::success("Public key copied. Add it to ~/.ssh/authorized_keys on a server."),
        cx,
    );
}

/// How many hosts use a key.
pub(crate) fn hosts_using(id: KeyId, cx: &App) -> usize {
    HostStore::global(cx)
        .read(cx)
        .hosts()
        .iter()
        .filter(|host| host.key_id == Some(id))
        .count()
}

/// Asks for confirmation, then deletes a key and its keychain entries.
pub(crate) fn confirm_delete_key(id: KeyId, window: &mut Window, cx: &mut App) {
    let Some(name) = KeyStore::global(cx)
        .read(cx)
        .key(id)
        .map(|key| SharedString::from(key.name.clone()))
    else {
        return;
    };
    let description: SharedString = match hosts_using(id, cx) {
        0 => "The private key is removed from your system keychain. This can’t be undone.".into(),
        1 => "1 host uses this key and will need another way to sign in. The private key is removed from your system keychain. This can’t be undone.".into(),
        n => format!("{n} hosts use this key and will need another way to sign in. The private key is removed from your system keychain. This can’t be undone.").into(),
    };
    window.open_alert_dialog(cx, move |alert, _, _| {
        alert
            .title(SharedString::from(format!("Delete key “{name}”?")))
            .description(description.clone())
            .confirm()
            .ok_text("Delete key")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, window, cx| {
                let task = KeyStore::global(cx).update(cx, |store, cx| store.delete(id, cx));
                window
                    .spawn(cx, async move |cx| {
                        if let Err(error) = task.await {
                            cx.update(|window, cx| {
                                window.push_notification(
                                    Notification::error(format!(
                                        "Couldn’t delete the key. {error}"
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
