use std::future::Future;

use termon_settings::Settings;
use termon_storage::SettingsRepository;

use crate::{AppCore, CoreError};

/// Loads and persists application preferences.
#[derive(Clone)]
pub struct SettingsService {
    core: AppCore,
    repo: SettingsRepository,
}

impl SettingsService {
    pub(crate) fn new(core: AppCore, repo: SettingsRepository) -> Self {
        Self { core, repo }
    }

    /// Loads settings synchronously. Used once at startup, before the first
    /// window opens, so the initial frame already uses the saved theme.
    pub fn load_blocking(&self) -> Result<Settings, CoreError> {
        let repo = self.repo.clone();
        self.core
            .inner
            .runtime
            .block_on(async move { Ok(repo.load().await?) })
    }

    pub fn save(&self, settings: Settings) -> impl Future<Output = Result<(), CoreError>> + use<> {
        let repo = self.repo.clone();
        self.core
            .run(async move { Ok(repo.save(&settings).await?) })
    }
}
