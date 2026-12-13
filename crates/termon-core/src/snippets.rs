//! Saved commands: listing, saving and deleting.

use std::collections::HashSet;

use termon_snippets::{Pack, Snippet, SnippetDraft, SnippetId, ValidatedSnippet};
use termon_storage::SnippetRepository;

use crate::{AppCore, CoreError, HostService};

/// What adding a library pack did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackAdded {
    pub added: usize,
    /// Already saved under the same name (any case): left as they are.
    pub skipped: usize,
}

#[derive(Clone)]
pub struct SnippetService {
    core: AppCore,
    repo: SnippetRepository,
}

impl SnippetService {
    pub(crate) fn new(core: AppCore, repo: SnippetRepository) -> Self {
        Self { core, repo }
    }

    /// Every snippet, by name.
    pub fn list(&self) -> impl Future<Output = Result<Vec<Snippet>, CoreError>> + use<> {
        let repo = self.repo.clone();
        self.core.run(async move {
            let mut snippets = repo.list().await?;
            snippets.sort_by_cached_key(|s| (s.name.to_lowercase(), s.id));
            Ok(snippets)
        })
    }

    /// Saves a new snippet (`id` `None`) or replaces one.
    pub fn save(
        &self,
        id: Option<SnippetId>,
        draft: SnippetDraft,
    ) -> impl Future<Output = Result<SnippetId, CoreError>> + use<> {
        let repo = self.repo.clone();
        let hosts = self.core.hosts();
        let validated = draft.validate();
        self.core.run(async move {
            let input =
                without_deleted(validated.map_err(CoreError::InvalidSnippet)?, &hosts).await?;
            match id {
                Some(id) => {
                    repo.update(id, &input).await?;
                    Ok(id)
                }
                None => Ok(repo.create(&input).await?),
            }
        })
    }

    /// Saves the pack's snippets that aren't saved yet (by name, any
    /// case); the user's own versions are never replaced.
    pub fn add_pack(
        &self,
        pack: &Pack,
    ) -> impl Future<Output = Result<PackAdded, CoreError>> + use<> {
        let repo = self.repo.clone();
        let drafts: Vec<SnippetDraft> = pack.drafts().collect();
        self.core.run(async move {
            let mut names: HashSet<String> = repo
                .list()
                .await?
                .into_iter()
                .map(|s| s.name.to_lowercase())
                .collect();
            let mut added = PackAdded {
                added: 0,
                skipped: 0,
            };
            for draft in drafts {
                if !names.insert(draft.name.to_lowercase()) {
                    added.skipped += 1;
                    continue;
                }
                let input = draft.validate().map_err(CoreError::InvalidSnippet)?;
                repo.create(&input).await?;
                added.added += 1;
            }
            Ok(added)
        })
    }

    pub fn delete(&self, id: SnippetId) -> impl Future<Output = Result<(), CoreError>> + use<> {
        let repo = self.repo.clone();
        self.core.run(async move { Ok(repo.delete(id).await?) })
    }
}

/// Drops hosts and groups deleted while the form was open.
async fn without_deleted(
    mut input: ValidatedSnippet,
    hosts: &HostService,
) -> Result<ValidatedSnippet, CoreError> {
    if input.hosts.is_empty() && input.groups.is_empty() {
        return Ok(input);
    }
    let catalog = hosts.catalog().await?;
    let host_ids: HashSet<_> = catalog.hosts.iter().map(|h| h.id).collect();
    let group_ids: HashSet<_> = catalog.groups.iter().map(|g| g.id).collect();
    input.hosts.retain(|h| host_ids.contains(h));
    input.groups.retain(|g| group_ids.contains(g));
    Ok(input)
}
