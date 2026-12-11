//! Copying a public key to a server, as `ssh-copy-id` does: pick one of the
//! saved keys, confirm, and it's appended to `~/.ssh/authorized_keys` over
//! the pane's own connection (SFTP). Nothing in the file is changed or
//! removed, and a key already there isn't added twice.

use std::rc::Rc;

use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _, WindowExt as _,
    button::ButtonVariant,
    command::{Command, CommandGroup, CommandItem, CommandState},
    h_flex,
    notification::Notification,
    v_flex,
};
use gpui_kit::{
    App, AppContext as _, Entity, Focusable as _, ParentElement as _, SharedString, Styled as _,
    Window, div, prelude::FluentBuilder as _, px,
};
use termon_core::{Authorized, SftpError};
use termon_keys::{KeyId, SshKey};

use super::KeyStore;
use crate::hosts::HostStore;
use crate::sessions::SessionView;

/// Keys for the picker: the host's own key first, then by name.
fn ordered(keys: &[SshKey], host_key: Option<KeyId>) -> Vec<SshKey> {
    let mut keys = keys.to_vec();
    keys.sort_by_key(|key| (Some(key.id) != host_key, key.name.to_lowercase()));
    keys
}

/// What the notification says once the server answered.
pub(crate) fn outcome(result: &Result<Authorized, SftpError>, key: &str, server: &str) -> String {
    match result {
        Ok(Authorized::Added) => format!("“{key}” was added to {server}."),
        Ok(Authorized::AlreadyThere) => format!("{server} already accepts “{key}”."),
        Err(error) => format!("Couldn’t add “{key}” to {server}: {error}"),
    }
}

fn key_row(key: &SshKey, is_host_key: bool) -> CommandItem {
    let name = SharedString::from(key.name.clone());
    let detail = SharedString::from(format!("{} · {}", key.algorithm, key.fingerprint));
    CommandItem::new()
        .label(name.clone())
        .keywords(vec![key.fingerprint.clone(), key.algorithm.clone()])
        .child(move |_, cx| {
            let muted = cx.theme().muted_foreground;
            h_flex()
                .w_full()
                .gap_2()
                .child(
                    Icon::new(gpui_kit::assets::IconName::KeyRound)
                        .small()
                        .text_color(muted),
                )
                .child(
                    div()
                        .flex_none()
                        .text_sm()
                        .font_medium()
                        .child(name.clone()),
                )
                .when(is_host_key, |this| {
                    this.child(
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(muted)
                            .child("This host’s key"),
                    )
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(muted)
                        .child(detail.clone()),
                )
        })
}

/// Opens the key picker for `pane`'s server.
pub(crate) fn open_authorize_picker(pane: Entity<SessionView>, window: &mut Window, cx: &mut App) {
    if !pane.read(cx).is_connected() {
        window.push_notification(
            Notification::warning("Connect to the server first, then copy a key to it."),
            cx,
        );
        return;
    }
    let host_key = HostStore::global(cx)
        .read(cx)
        .host(pane.read(cx).host_id())
        .and_then(|host| host.key_id);
    let keys = ordered(KeyStore::global(cx).read(cx).keys(), host_key);
    if keys.is_empty() {
        window.push_notification(
            Notification::warning(
                "There are no saved keys yet. Add or generate one on the Keys page.",
            ),
            cx,
        );
        return;
    }
    let items: Vec<CommandItem> = keys
        .iter()
        .map(|key| key_row(key, Some(key.id) == host_key))
        .collect();
    let keys = Rc::new(keys);
    let state = cx.new(|cx| CommandState::new(window, cx));
    let focused_once = Rc::new(std::cell::Cell::new(false));
    let title = "Copy a public key to this server";
    window.open_dialog(cx, move |dialog, _, _| {
        let (state, items, keys, focused_once, pane) = (
            state.clone(),
            items.clone(),
            keys.clone(),
            focused_once.clone(),
            pane.clone(),
        );
        dialog
            .close_button(false)
            .p_0()
            .width(px(620.))
            .margin_top(px(72.))
            .content(move |content, window, cx| {
                if !focused_once.replace(true) {
                    let state = state.clone();
                    window.defer(cx, move |window, cx| {
                        state.read(cx).focus_handle(cx).focus(window, cx);
                    });
                }
                let (keys, pane) = (keys.clone(), pane.clone());
                content.child(
                    Command::new(&state)
                        .bordered(false)
                        .rounded(crate::theme::tokens::RADIUS_LG)
                        .placeholder(title)
                        .aria_label(title)
                        .max_h(gpui_kit::rems(28.))
                        .group(CommandGroup::new().label("Keys").items(items.clone()))
                        .empty(|state, _, cx| {
                            v_flex()
                                .py_8()
                                .items_center()
                                .text_sm()
                                .child(format!("No key matches “{}”", state.query(cx).trim()))
                        })
                        .on_confirm(move |index, window, cx| {
                            let Some(key) = keys.get(index.row).cloned() else {
                                return;
                            };
                            window.close_dialog(cx);
                            let pane = pane.clone();
                            window.defer(cx, move |window, cx| confirm(key, pane, window, cx));
                        }),
                )
            })
    });
}

/// Asks before writing to the server.
fn confirm(key: SshKey, pane: Entity<SessionView>, window: &mut Window, cx: &mut App) {
    let server = server_name(&pane, cx);
    let title: SharedString = format!("Add “{}” to {server}?", key.name).into();
    let description: SharedString = format!(
        "Its public key ({}) is appended to ~/.ssh/authorized_keys on {server}, so it can sign \
         in with this key. The folder and file are created with private permissions if \
         missing; nothing already in the file is changed.",
        key.fingerprint
    )
    .into();
    window.open_alert_dialog(cx, move |alert, _, _| {
        let (key, pane, focus_back) = (key.clone(), pane.clone(), pane.clone());
        alert
            .title(title.clone())
            .description(description.clone())
            .confirm()
            .ok_text("Add key")
            .ok_variant(ButtonVariant::Primary)
            .on_ok(move |_, window, cx| {
                authorize(key.clone(), pane.clone(), window, cx);
                true
            })
            .on_close(move |_, window, cx| {
                window.focus(&focus_back.read(cx).focus_handle(cx), cx);
            })
    });
}

fn server_name(pane: &Entity<SessionView>, cx: &App) -> String {
    HostStore::global(cx)
        .read(cx)
        .host(pane.read(cx).host_id())
        .map(|host| host.address())
        .unwrap_or_else(|| pane.read(cx).name().to_string())
}

/// Appends the key over the pane's connection and says how it went.
pub(crate) fn authorize(key: SshKey, pane: Entity<SessionView>, window: &mut Window, cx: &mut App) {
    let server = server_name(&pane, cx);
    let Some(input) = pane.read(cx).session_input() else {
        window.push_notification(
            Notification::warning("The connection closed before the key could be added."),
            cx,
        );
        return;
    };
    let public_key = key.public_key.clone();
    let name = key.name.clone();
    window
        .spawn(cx, async move |cx| {
            let result = async {
                let files = input.open_files().await?;
                files.authorize_key(public_key).await
            }
            .await;
            if let Err(error) = &result {
                tracing::warn!(%error, "adding a key to authorized_keys failed");
            }
            let message = outcome(&result, &name, &server);
            let _ = cx.update(|window, cx| {
                let notification = if result.is_ok() {
                    Notification::success(message)
                } else {
                    Notification::error(message)
                };
                window.push_notification(notification, cx);
            });
        })
        .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_outcome_reads_plainly() {
        assert_eq!(
            outcome(&Ok(Authorized::Added), "laptop", "root@web"),
            "“laptop” was added to root@web."
        );
        assert_eq!(
            outcome(&Ok(Authorized::AlreadyThere), "laptop", "root@web"),
            "root@web already accepts “laptop”."
        );
        assert!(
            outcome(&Err(SftpError::PermissionDenied), "laptop", "root@web")
                .starts_with("Couldn’t add")
        );
    }
}
