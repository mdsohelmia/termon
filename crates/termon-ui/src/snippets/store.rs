use gpui_kit::{App, AppContext as _, Context, Entity, Global, Subscription, Task};
use termon_core::{CoreError, Snippet, SnippetDraft, SnippetId, SnippetService};

use crate::hosts::{HostStore, LoadState};

/// The saved snippets, shared by every view.
pub(crate) struct SnippetStore {
    service: SnippetService,
    snippets: Vec<Snippet>,
    state: LoadState,
    /// Host and group counts last seen: deleting either changes scopes.
    catalog: (usize, usize),
    _load: Task<()>,
    _hosts: Option<Subscription>,
}

struct GlobalSnippetStore(Entity<SnippetStore>);

impl Global for GlobalSnippetStore {}

pub(crate) fn init(cx: &mut App) {
    let service = crate::core(cx).snippets();
    let store = cx.new(|cx| {
        let mut store = SnippetStore {
            service,
            snippets: Vec::new(),
            state: LoadState::Loading,
            catalog: (0, 0),
            _load: Task::ready(()),
            _hosts: None,
        };
        store._hosts = Some(cx.observe(
            &HostStore::global(cx),
            |store: &mut SnippetStore, hosts, cx| {
                let hosts = hosts.read(cx);
                let catalog = (hosts.hosts().len(), hosts.groups().len());
                let shrunk = catalog.0 < store.catalog.0 || catalog.1 < store.catalog.1;
                store.catalog = catalog;
                if shrunk {
                    store.reload(cx);
                }
            },
        ));
        store.reload(cx);
        store
    });
    cx.set_global(GlobalSnippetStore(store));
}

impl SnippetStore {
    pub(crate) fn global(cx: &App) -> Entity<SnippetStore> {
        cx.global::<GlobalSnippetStore>().0.clone()
    }

    pub(crate) fn state(&self) -> &LoadState {
        &self.state
    }

    /// Every snippet, by name.
    pub(crate) fn snippets(&self) -> &[Snippet] {
        &self.snippets
    }

    pub(crate) fn snippet(&self, id: SnippetId) -> Option<&Snippet> {
        self.snippets.iter().find(|s| s.id == id)
    }

    /// Re-reads the list, e.g. after hosts or groups were deleted.
    pub(crate) fn reload(&mut self, cx: &mut Context<Self>) {
        let load = self.service.list();
        self._load = cx.spawn(async move |this, cx| {
            let result = load.await;
            this.update(cx, |store, cx| {
                match result {
                    Ok(snippets) => {
                        store.snippets = snippets;
                        store.state = LoadState::Ready;
                    }
                    Err(error) => {
                        tracing::error!(%error, "loading snippets failed");
                        store.state = LoadState::Failed(error.to_string().into());
                    }
                }
                cx.notify();
            })
            .ok();
        });
    }

    /// Saves a new snippet (`id` `None`) or replaces one, then reloads.
    pub(crate) fn save(
        &mut self,
        id: Option<SnippetId>,
        draft: SnippetDraft,
        cx: &mut Context<Self>,
    ) -> Task<Result<SnippetId, CoreError>> {
        let save = self.service.save(id, draft);
        cx.spawn(async move |this, cx| {
            let id = save.await?;
            this.update(cx, |store, cx| store.reload(cx)).ok();
            Ok(id)
        })
    }

    pub(crate) fn delete(
        &mut self,
        id: SnippetId,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), CoreError>> {
        let delete = self.service.delete(id);
        cx.spawn(async move |this, cx| {
            delete.await?;
            this.update(cx, |store, cx| {
                store.snippets.retain(|s| s.id != id);
                cx.notify();
            })
            .ok();
            Ok(())
        })
    }
}
