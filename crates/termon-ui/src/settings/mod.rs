//! Application preferences: the shared settings model and the Settings page.

mod agent;
mod page;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use gpui_kit::{App, AppContext as _, Context, Entity, Global, Task, Window};
use termon_core::CoreError;
use termon_settings::Settings;

pub(crate) use page::{Section as SettingsSection, SettingsPage};

use crate::theme;

/// The application's settings, shared by every window.
///
/// Edits apply immediately and are persisted in the background, one save at a
/// time, so the last edit is always the one left on disk.
pub(crate) struct SettingsModel {
    settings: Settings,
    save: Save,
    /// The most recent save; the next one waits for it to finish.
    last_save: Task<()>,
}

type SaveFuture = Pin<Box<dyn Future<Output = Result<(), CoreError>> + Send>>;

/// Writes one settings snapshot to storage.
type Save = Arc<dyn Fn(Settings) -> SaveFuture + Send + Sync>;

struct GlobalSettings(Entity<SettingsModel>);

impl Global for GlobalSettings {}

pub(crate) fn init(settings: Settings, cx: &mut App) {
    theme::apply(&settings.appearance, None, cx);
    let service = crate::core(cx).settings();
    let save: Save = Arc::new(move |settings| Box::pin(service.save(settings)));
    let model = cx.new(|_| SettingsModel {
        settings,
        save,
        last_save: Task::ready(()),
    });
    cx.set_global(GlobalSettings(model));
}

/// Changes the settings from anywhere in the app and reports a failed save.
pub(crate) fn change(edit: impl FnOnce(&mut Settings), window: &mut Window, cx: &mut App) {
    let task = SettingsModel::global(cx).update(cx, |model, cx| model.update(edit, window, cx));
    window
        .spawn(cx, async move |cx| {
            if let Err(error) = task.await {
                tracing::error!(%error, "saving settings failed");
                cx.update(|window, cx| {
                    use gpui_kit::component::{WindowExt as _, notification::Notification};
                    window.push_notification(
                        Notification::error(format!("Couldn’t save settings. {error}")),
                        cx,
                    );
                })
                .ok();
            }
        })
        .detach();
}

impl SettingsModel {
    pub(crate) fn global(cx: &App) -> Entity<SettingsModel> {
        cx.global::<GlobalSettings>().0.clone()
    }

    pub(crate) fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Applies `edit`, updates the theme, and saves. The returned task reports
    /// whether saving succeeded; the in-memory change stays either way so the
    /// interface keeps reflecting what the user chose.
    pub(crate) fn update(
        &mut self,
        edit: impl FnOnce(&mut Settings),
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), CoreError>> {
        let before = self.settings.clone();
        edit(&mut self.settings);
        if self.settings == before {
            return Task::ready(Ok(()));
        }
        if self.settings.appearance != before.appearance {
            theme::apply(&self.settings.appearance, Some(window), cx);
        }
        cx.notify();
        let previous = std::mem::replace(&mut self.last_save, Task::ready(()));
        let save = self.save.clone();
        let snapshot = self.settings.clone();
        let (done, result) = termon_core::oneshot::channel();
        self.last_save = cx.background_spawn(async move {
            previous.await;
            let _ = done.send(save(snapshot).await);
        });
        cx.background_spawn(async move { result.await.unwrap_or(Err(CoreError::ShutDown)) })
    }

    /// Applies an `edit` that doesn't touch appearance, and saves it, from
    /// where there's no window; a failed save is logged.
    pub(crate) fn update_in_background(
        &mut self,
        edit: impl FnOnce(&mut Settings),
        cx: &mut Context<Self>,
    ) {
        let before = self.settings.clone();
        edit(&mut self.settings);
        debug_assert_eq!(self.settings.appearance, before.appearance);
        if self.settings == before {
            return;
        }
        cx.notify();
        let previous = std::mem::replace(&mut self.last_save, Task::ready(()));
        let save = self.save.clone();
        let snapshot = self.settings.clone();
        self.last_save = cx.background_spawn(async move {
            previous.await;
            if let Err(error) = save(snapshot).await {
                tracing::error!(%error, "saving settings failed");
            }
        });
    }

    /// Replaces how snapshots are written, so tests can control timing.
    #[cfg(test)]
    pub(crate) fn set_save(
        &mut self,
        save: impl Fn(Settings) -> SaveFuture + Send + Sync + 'static,
    ) {
        self.save = Arc::new(save);
    }

    /// Re-resolves the System appearance after the OS appearance changed.
    pub(crate) fn sync_system_appearance(window: &Window, cx: &mut App) {
        let appearance = Self::global(cx).read(cx).settings.appearance.clone();
        if appearance.theme == termon_settings::ThemePreference::System {
            theme::apply(&appearance, Some(window), cx);
        }
    }
}
