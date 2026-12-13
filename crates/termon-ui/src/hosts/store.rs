use gpui_kit::{App, AppContext as _, Context, Entity, EventEmitter, Global, Task};
use termon_core::{CoreError, HostCatalog, HostService, PasswordChange};
use termon_hosts::{GroupId, Host, HostDraft, HostGroup, HostId};

use crate::store::LoadState;

/// Something changed in the catalog. Views use this to keep selection and
/// focus on the affected host; stores that refer to hosts or groups use it to
/// drop references to ones that are gone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HostStoreEvent {
    Saved(HostId),
    Deleted(HostId),
    GroupDeleted(GroupId),
    /// The whole catalog was re-read; any host or group may have changed.
    Reloaded,
}

/// The application's host catalog: a single shared snapshot that every host
/// view renders from. Mutations go through [`HostService`] and update the
/// snapshot only after they succeed.
pub(crate) struct HostStore {
    service: HostService,
    catalog: HostCatalog,
    state: LoadState,
    _load: Task<()>,
}

impl EventEmitter<HostStoreEvent> for HostStore {}

struct GlobalHostStore(Entity<HostStore>);

impl Global for GlobalHostStore {}

pub(crate) fn init(cx: &mut App) {
    let service = crate::core(cx).hosts();
    let store = cx.new(|cx| {
        let mut store = HostStore {
            service,
            catalog: HostCatalog::default(),
            state: LoadState::Loading,
            _load: Task::ready(()),
        };
        store.reload(cx);
        store
    });
    cx.set_global(GlobalHostStore(store));
}

impl HostStore {
    pub(crate) fn global(cx: &App) -> Entity<HostStore> {
        cx.global::<GlobalHostStore>().0.clone()
    }

    pub(crate) fn state(&self) -> &LoadState {
        &self.state
    }

    pub(crate) fn hosts(&self) -> &[Host] {
        &self.catalog.hosts
    }

    pub(crate) fn groups(&self) -> &[HostGroup] {
        &self.catalog.groups
    }

    pub(crate) fn host(&self, id: HostId) -> Option<&Host> {
        self.catalog.hosts.iter().find(|host| host.id == id)
    }

    pub(crate) fn group(&self, id: GroupId) -> Option<&HostGroup> {
        self.catalog.groups.iter().find(|group| group.id == id)
    }

    /// Reloads the catalog from storage, keeping the previous snapshot visible
    /// until the new one arrives. Also used after something outside the store
    /// changed hosts (for example deleting a key, which unlinks it from its hosts).
    pub(crate) fn reload(&mut self, cx: &mut Context<Self>) {
        if self.state != LoadState::Ready {
            self.state = LoadState::Loading;
        }
        let load = self.service.catalog();
        self._load = cx.spawn(async move |this, cx| {
            let result = load.await;
            this.update(cx, |store, cx| {
                match result {
                    Ok(catalog) => {
                        store.catalog = catalog;
                        store.state = LoadState::Ready;
                        cx.emit(HostStoreEvent::Reloaded);
                    }
                    Err(error) => {
                        tracing::error!(%error, "loading hosts failed");
                        store.state = LoadState::Failed(error.to_string().into());
                    }
                }
                cx.notify();
            })
            .ok();
        });
        cx.notify();
    }

    pub(crate) fn create(
        &mut self,
        draft: HostDraft,
        password: PasswordChange,
        cx: &mut Context<Self>,
    ) -> Task<Result<Host, CoreError>> {
        let save = self.service.create(draft, password);
        cx.spawn(async move |this, cx| {
            let host = save.await?;
            this.update(cx, |store, cx| store.upsert(host.clone(), cx))
                .ok();
            Ok(host)
        })
    }

    pub(crate) fn update(
        &mut self,
        id: HostId,
        draft: HostDraft,
        password: PasswordChange,
        cx: &mut Context<Self>,
    ) -> Task<Result<Host, CoreError>> {
        let save = self.service.update(id, draft, password);
        cx.spawn(async move |this, cx| {
            let host = save.await?;
            this.update(cx, |store, cx| store.upsert(host.clone(), cx))
                .ok();
            Ok(host)
        })
    }

    pub(crate) fn duplicate(
        &mut self,
        id: HostId,
        cx: &mut Context<Self>,
    ) -> Task<Result<Host, CoreError>> {
        let save = self.service.duplicate(id);
        cx.spawn(async move |this, cx| {
            let host = save.await?;
            this.update(cx, |store, cx| store.upsert(host.clone(), cx))
                .ok();
            Ok(host)
        })
    }

    pub(crate) fn set_favorite(
        &mut self,
        id: HostId,
        favorite: bool,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), CoreError>> {
        let save = self.service.set_favorite(id, favorite);
        cx.spawn(async move |this, cx| {
            save.await?;
            this.update(cx, |store, cx| {
                if let Some(host) = store.catalog.hosts.iter_mut().find(|h| h.id == id) {
                    host.favorite = favorite;
                    cx.emit(HostStoreEvent::Saved(id));
                    cx.notify();
                }
            })
            .ok();
            Ok(())
        })
    }

    pub(crate) fn delete(
        &mut self,
        id: HostId,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), CoreError>> {
        let delete = self.service.delete(id);
        cx.spawn(async move |this, cx| {
            delete.await?;
            this.update(cx, |store, cx| {
                store.catalog.hosts.retain(|host| host.id != id);
                cx.emit(HostStoreEvent::Deleted(id));
                cx.notify();
            })
            .ok();
            Ok(())
        })
    }

    pub(crate) fn create_group(
        &mut self,
        name: String,
        cx: &mut Context<Self>,
    ) -> Task<Result<HostGroup, CoreError>> {
        let save = self.service.create_group(name);
        cx.spawn(async move |this, cx| {
            let group = save.await?;
            this.update(cx, |store, cx| {
                store.catalog.groups.push(group.clone());
                store
                    .catalog
                    .groups
                    .sort_by_key(|group| group.name.to_lowercase());
                cx.notify();
            })
            .ok();
            Ok(group)
        })
    }

    /// Deletes a group. Its hosts are kept and become ungrouped.
    pub(crate) fn delete_group(
        &mut self,
        id: GroupId,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), CoreError>> {
        let delete = self.service.delete_group(id);
        cx.spawn(async move |this, cx| {
            delete.await?;
            this.update(cx, |store, cx| {
                store.catalog.groups.retain(|group| group.id != id);
                for host in &mut store.catalog.hosts {
                    if host.group_id == Some(id) {
                        host.group_id = None;
                    }
                }
                cx.emit(HostStoreEvent::GroupDeleted(id));
                cx.notify();
            })
            .ok();
            Ok(())
        })
    }

    fn upsert(&mut self, host: Host, cx: &mut Context<Self>) {
        let id = host.id;
        match self.catalog.hosts.iter_mut().find(|h| h.id == id) {
            Some(existing) => *existing = host,
            None => self.catalog.hosts.push(host),
        }
        cx.emit(HostStoreEvent::Saved(id));
        cx.notify();
    }
}
