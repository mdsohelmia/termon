//! Sync: the Settings section, its dialogs, and the status shown in the
//! sidebar and status bar. The work is in `termon_core::SyncService`.

mod form;
mod model;

use gpui_kit::component::{WindowExt as _, button::ButtonVariant};
use gpui_kit::{App, PathPromptOptions, SharedString, Window};
use termon_core::SyncStatus;
use time::OffsetDateTime;

pub(crate) use form::{Mode, open_sync_dialog};
pub(crate) use model::SyncModel;

pub(crate) fn init(cx: &mut App) {
    model::init(cx);
}

/// “just now”, “5 min ago”, “3 h ago”, “2 days ago”.
pub(crate) fn ago(at: OffsetDateTime, now: OffsetDateTime) -> String {
    let secs = (now - at).whole_seconds().max(0);
    match secs {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", secs / 60),
        3600..86_400 => format!("{} h ago", secs / 3600),
        _ => {
            let days = secs / 86_400;
            format!("{days} day{} ago", if days == 1 { "" } else { "s" })
        }
    }
}

/// How the sidebar and status bar describe sync.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Badge {
    Local,
    Syncing,
    Synced,
    Attention,
}

pub(crate) fn badge(cx: &App) -> (Badge, SharedString, SharedString) {
    let model = SyncModel::global(cx).read(cx);
    match model.status() {
        None | Some(SyncStatus::Off) => (
            Badge::Local,
            "Local only".into(),
            "Sync is off. Your data is stored only on this computer.".into(),
        ),
        Some(SyncStatus::NeedsPassphrase { .. }) => (
            Badge::Attention,
            "Sync paused".into(),
            "The sync passphrase changed on another device. Enter it in Settings → Sync.".into(),
        ),
        Some(SyncStatus::On { last_synced_at, .. }) => {
            if model.syncing() {
                return (
                    Badge::Syncing,
                    "Syncing…".into(),
                    "Syncing with your other devices.".into(),
                );
            }
            if let Some(Err(error)) = model.last() {
                return (
                    Badge::Attention,
                    "Sync failed".into(),
                    format!("The last sync failed: {error}").into(),
                );
            }
            let when = last_synced_at
                .map(|at| ago(at, OffsetDateTime::now_utc()))
                .unwrap_or_else(|| "not yet".into());
            (
                Badge::Synced,
                "Synced".into(),
                format!("End-to-end encrypted sync; last synced {when}.").into(),
            )
        }
    }
}

/// Asks for the sync folder, then opens the dialog to start or join there.
pub(crate) fn choose_folder(window: &mut Window, cx: &mut App) {
    let paths = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some("Use for Sync".into()),
    });
    window
        .spawn(cx, async move |cx| {
            if let Ok(Ok(Some(mut paths))) = paths.await
                && let Some(folder) = paths.pop()
            {
                cx.update(|window, cx| {
                    let joining = termon_core::folder_has_vault(&folder);
                    open_sync_dialog(Mode::TurnOn { folder, joining }, window, cx);
                })
                .ok();
            }
        })
        .detach();
}

/// Asks, then turns sync off on this device.
pub(crate) fn confirm_turn_off(window: &mut Window, cx: &mut App) {
    window.open_alert_dialog(cx, |alert, _, _| {
        alert
            .title("Turn off sync on this device?")
            .description(
                "Its copy leaves the sync folder and the sync key leaves this computer. Your \
                 hosts and snippets stay here; other devices keep syncing.",
            )
            .confirm()
            .ok_text("Turn off sync")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(|_, window, cx| {
                let model = SyncModel::global(cx);
                let task = model.read(cx).service().turn_off();
                window
                    .spawn(cx, async move |cx| {
                        let result = task.await;
                        cx.update(|window, cx| {
                            if let Err(error) = result {
                                window.push_notification(
                                    gpui_kit::component::notification::Notification::error(
                                        format!("Couldn’t turn sync off. {error}"),
                                    ),
                                    cx,
                                );
                            }
                            model.update(cx, |model, cx| model.turned_off(cx));
                        })
                        .ok();
                    })
                    .detach();
                true
            })
    });
}

#[cfg(test)]
mod tests {
    use time::macros::datetime;

    use super::ago;

    #[test]
    fn times_read_plainly() {
        let now = datetime!(2026-12-11 12:00 UTC);
        assert_eq!(ago(now, now), "just now");
        assert_eq!(ago(datetime!(2026-12-11 11:55 UTC), now), "5 min ago");
        assert_eq!(ago(datetime!(2026-12-11 09:00 UTC), now), "3 h ago");
        assert_eq!(ago(datetime!(2026-12-10 12:00 UTC), now), "1 day ago");
        assert_eq!(
            ago(datetime!(2026-12-12 12:00 UTC), now),
            "just now",
            "clock skew"
        );
    }
}
