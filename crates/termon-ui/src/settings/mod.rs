//! Application preferences: the shared settings model and the Settings page.

mod page;

use gpui_kit::{App, AppContext as _, Context, Entity, Global, Task, Window};
use termon_core::CoreError;
use termon_settings::Settings;

pub(crate) use page::SettingsPage;

use crate::theme;

/// The application's settings, shared by every window.
///
/// Edits apply immediately and are persisted in the background.
pub(crate) struct SettingsModel {
    settings: Settings,
}

struct GlobalSettings(Entity<SettingsModel>);

impl Global for GlobalSettings {}

pub(crate) fn init(settings: Settings, cx: &mut App) {
    theme::apply(&settings.appearance, None, cx);
    let model = cx.new(|_| SettingsModel { settings });
    cx.set_global(GlobalSettings(model));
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
        let save = crate::core(cx).settings().save(self.settings.clone());
        cx.background_spawn(save)
    }

    /// Re-resolves the System appearance after the OS appearance changed.
    pub(crate) fn sync_system_appearance(window: &Window, cx: &mut App) {
        let appearance = Self::global(cx).read(cx).settings.appearance.clone();
        if appearance.theme == termon_settings::ThemePreference::System {
            theme::apply(&appearance, Some(window), cx);
        }
    }
}
