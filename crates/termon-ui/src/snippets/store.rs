use gpui_kit::{App, AppContext as _, Context, Entity, Global, Subscription, Task};
use termon_core::{
    CoreError, PackAdded, Snippet, SnippetDraft, SnippetId, SnippetPack, SnippetService,
};

use crate::hosts::{HostStore, HostStoreEvent};
use crate::store::LoadState;

/// The saved snippets, shared by every view.
pub(crate) struct SnippetStore {
    service: SnippetService,
    snippets: Vec<Snippet>,
    state: LoadState,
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
            _load: Task::ready(()),
            _hosts: None,
        };
        // Storage drops deleted hosts and groups from snippet scopes.
        store._hosts = Some(cx.subscribe(
            &HostStore::global(cx),
            |store: &mut SnippetStore, _, event: &HostStoreEvent, cx| match event {
                HostStoreEvent::Deleted(_)
                | HostStoreEvent::GroupDeleted(_)
                | HostStoreEvent::Reloaded => store.reload(cx),
                HostStoreEvent::Saved(_) => {}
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

    /// Adds a library pack's missing snippets, then reloads.
    pub(crate) fn add_pack(
        &mut self,
        pack: &SnippetPack,
        cx: &mut Context<Self>,
    ) -> Task<Result<PackAdded, CoreError>> {
        let add = self.service.add_pack(pack);
        cx.spawn(async move |this, cx| {
            let added = add.await?;
            this.update(cx, |store, cx| store.reload(cx)).ok();
            Ok(added)
        })
    }

    /// How many of `pack`'s snippets aren't saved yet (by name, any case).
    pub(crate) fn missing(&self, pack: &SnippetPack) -> usize {
        pack.snippets
            .iter()
            .filter(|entry| {
                !self
                    .snippets
                    .iter()
                    .any(|s| s.name.eq_ignore_ascii_case(entry.name))
            })
            .count()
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
