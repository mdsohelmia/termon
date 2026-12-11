//! Command history for the terminal's completion menu.

use termon_hosts::HostId;
use termon_storage::HistoryRepository;
pub use termon_suggest::HistoryEntry;

use crate::{AppCore, CoreError};

/// Commands loaded for a session's suggestions, across all hosts.
const LOAD_LIMIT: u32 = 2000;

#[derive(Clone)]
pub struct HistoryService {
    core: AppCore,
    repo: HistoryRepository,
}

impl HistoryService {
    pub(crate) fn new(core: AppCore, repo: HistoryRepository) -> Self {
        Self { core, repo }
    }

    /// Recent commands from every host, marked for `host`.
    pub fn load(
        &self,
        host: HostId,
    ) -> impl Future<Output = Result<Vec<HistoryEntry>, CoreError>> + use<> {
        let repo = self.repo.clone();
        self.core.run(async move {
            Ok(repo
                .recent(LOAD_LIMIT)
                .await?
                .into_iter()
                .map(|record| HistoryEntry {
                    this_host: record.host == host,
                    command: record.command,
                    uses: record.uses,
                    last_used: record.last_used_at.unix_timestamp(),
                })
                .collect())
        })
    }

    /// Saves a command run on `host`, unless it's private or looks like it
    /// carries a secret ([`termon_suggest::should_record`]). Returns whether
    /// it was saved.
    pub fn record(
        &self,
        host: HostId,
        command: &str,
    ) -> impl Future<Output = Result<bool, CoreError>> + use<> {
        let repo = self.repo.clone();
        let keep = termon_suggest::should_record(command);
        let command = command.trim().to_owned();
        self.core.run(async move {
            if keep {
                repo.record(host, &command).await?;
            }
            Ok(keep)
        })
    }

    /// Forgets every saved command.
    pub fn clear(&self) -> impl Future<Output = Result<u64, CoreError>> + use<> {
        let repo = self.repo.clone();
        self.core.run(async move { Ok(repo.clear().await?) })
    }
}
