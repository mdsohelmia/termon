use gpui_kit::{App, AppContext as _, Context, Entity, Global, Task};
use termon_core::{CoreError, KeyImport, KeyService};
use termon_keys::{KeyId, SshKey};

use crate::hosts::HostStore;
use crate::store::LoadState;

/// The saved SSH keys (public metadata only), shared by every view.
pub(crate) struct KeyStore {
    service: KeyService,
    keys: Vec<SshKey>,
    state: LoadState,
    _load: Task<()>,
}

struct GlobalKeyStore(Entity<KeyStore>);

impl Global for GlobalKeyStore {}

pub(crate) fn init(cx: &mut App) {
    let service = crate::core(cx).keys();
    let store = cx.new(|cx| {
        let mut store = KeyStore {
            service,
            keys: Vec::new(),
            state: LoadState::Loading,
            _load: Task::ready(()),
        };
        store.reload(cx);
        store
    });
    cx.set_global(GlobalKeyStore(store));
}

impl KeyStore {
    pub(crate) fn global(cx: &App) -> Entity<KeyStore> {
        cx.global::<GlobalKeyStore>().0.clone()
    }

    pub(crate) fn state(&self) -> &LoadState {
        &self.state
    }

    /// Keys sorted by name.
    pub(crate) fn keys(&self) -> &[SshKey] {
        &self.keys
    }

    pub(crate) fn key(&self, id: KeyId) -> Option<&SshKey> {
        self.keys.iter().find(|key| key.id == id)
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let load = self.service.list();
        self._load = cx.spawn(async move |this, cx| {
            let result = load.await;
            this.update(cx, |store, cx| {
                match result {
                    Ok(keys) => {
                        store.keys = keys;
                        store.state = LoadState::Ready;
                    }
                    Err(error) => {
                        tracing::error!(%error, "loading keys failed");
                        store.state = LoadState::Failed(error.to_string().into());
                    }
                }
                cx.notify();
            })
            .ok();
        });
    }

    fn insert(&mut self, key: SshKey, cx: &mut Context<Self>) {
        self.keys.push(key);
        self.keys.sort_by_key(|key| key.name.to_lowercase());
        cx.notify();
    }

    pub(crate) fn import(
        &mut self,
        import: KeyImport,
        cx: &mut Context<Self>,
    ) -> Task<Result<SshKey, CoreError>> {
        let save = self.service.import(import);
        cx.spawn(async move |this, cx| {
            let key = save.await?;
            this.update(cx, |store, cx| store.insert(key.clone(), cx))
                .ok();
            Ok(key)
        })
    }

    pub(crate) fn generate(
        &mut self,
        name: String,
        cx: &mut Context<Self>,
    ) -> Task<Result<SshKey, CoreError>> {
        let save = self.service.generate(name);
        cx.spawn(async move |this, cx| {
            let key = save.await?;
            this.update(cx, |store, cx| store.insert(key.clone(), cx))
                .ok();
            Ok(key)
        })
    }

    /// Deletes a key; hosts that used it are re-read, since they lose the link.
    pub(crate) fn delete(
        &mut self,
        id: KeyId,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), CoreError>> {
        let delete = self.service.delete(id);
        cx.spawn(async move |this, cx| {
            delete.await?;
            this.update(cx, |store, cx| {
                store.keys.retain(|key| key.id != id);
                cx.notify();
                HostStore::global(cx).update(cx, |hosts, cx| hosts.reload(cx));
            })
            .ok();
            Ok(())
        })
    }
}
