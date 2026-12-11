//! `SyncModel`: whether sync is on, the last result, and syncing in the
//! background (at launch, then every minute). After a sync that changed
//! something, the host and snippet lists are read again.

use std::time::Duration;

use gpui_kit::{App, AppContext as _, Context, Entity, Global, SharedString, Task};
use termon_core::{CoreError, DeviceInfo, SyncReport, SyncService, SyncStatus};

use crate::hosts::HostStore;
use crate::snippets::SnippetStore;

/// How often to sync while the app is open.
const INTERVAL: Duration = Duration::from_secs(60);

pub(crate) struct SyncModel {
    service: SyncService,
    /// `None` until first read.
    status: Option<SyncStatus>,
    devices: Vec<DeviceInfo>,
    syncing: bool,
    /// The last sync's outcome.
    last: Option<Result<SyncReport, SharedString>>,
    _work: Task<()>,
    _timer: Task<()>,
}

struct GlobalSyncModel(Entity<SyncModel>);

impl Global for GlobalSyncModel {}

pub(crate) fn init(cx: &mut App) {
    let service = crate::core(cx).sync();
    let model = cx.new(|cx| {
        let timer = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(INTERVAL).await;
                let Ok(()) = this.update(cx, |model: &mut SyncModel, cx| {
                    if model.is_on() && !model.syncing {
                        model.sync_now(cx);
                    }
                }) else {
                    break;
                };
            }
        });
        let mut model = SyncModel {
            service,
            status: None,
            devices: Vec::new(),
            syncing: false,
            last: None,
            _work: Task::ready(()),
            _timer: timer,
        };
        model.refresh(true, cx);
        model
    });
    cx.set_global(GlobalSyncModel(model));
}

impl SyncModel {
    pub(crate) fn global(cx: &App) -> Entity<SyncModel> {
        cx.global::<GlobalSyncModel>().0.clone()
    }

    pub(crate) fn status(&self) -> Option<&SyncStatus> {
        self.status.as_ref()
    }

    pub(crate) fn devices(&self) -> &[DeviceInfo] {
        &self.devices
    }

    pub(crate) fn syncing(&self) -> bool {
        self.syncing
    }

    pub(crate) fn last(&self) -> Option<&Result<SyncReport, SharedString>> {
        self.last.as_ref()
    }

    pub(crate) fn is_on(&self) -> bool {
        matches!(self.status, Some(SyncStatus::On { .. }))
    }

    pub(crate) fn service(&self) -> SyncService {
        self.service.clone()
    }

    /// Reads the status (and the device list when on); syncs after when
    /// `then_sync` and sync is on.
    pub(crate) fn refresh(&mut self, then_sync: bool, cx: &mut Context<Self>) {
        let status = self.service.status();
        let devices = self.service.devices();
        self._work = cx.spawn(async move |this, cx| {
            let status = status.await;
            let on = matches!(status, Ok(SyncStatus::On { .. }));
            let devices = if on {
                devices.await.unwrap_or_default()
            } else {
                Vec::new()
            };
            this.update(cx, |model, cx| {
                match status {
                    Ok(status) => model.status = Some(status),
                    Err(error) => {
                        tracing::warn!(%error, "reading sync status failed");
                        model.status = Some(SyncStatus::Off);
                    }
                }
                model.devices = devices;
                if then_sync && model.is_on() {
                    model.sync_now(cx);
                }
                cx.notify();
            })
            .ok();
        });
    }

    pub(crate) fn sync_now(&mut self, cx: &mut Context<Self>) {
        let task = self.service.sync_now();
        self.track(task, cx).detach();
    }

    /// Waits for a sync-like operation, records it, and reloads what it may
    /// have changed.
    pub(crate) fn track(
        &mut self,
        task: impl Future<Output = Result<SyncReport, CoreError>> + 'static,
        cx: &mut Context<Self>,
    ) -> Task<Result<SyncReport, CoreError>> {
        self.syncing = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |model, cx| {
                model.syncing = false;
                if let Err(error) = &result {
                    tracing::warn!(%error, "sync failed");
                }
                model.last = Some(match &result {
                    Ok(report) => Ok(report.clone()),
                    Err(error) => Err(error.to_string().into()),
                });
                if result.as_ref().is_ok_and(|r| r.changes > 0) {
                    HostStore::global(cx).update(cx, |store, cx| store.reload(cx));
                    SnippetStore::global(cx).update(cx, |store, cx| store.reload(cx));
                }
                model.refresh(false, cx);
            })
            .ok();
            result
        })
    }

    /// Clears what's shown after sync was turned off.
    pub(crate) fn turned_off(&mut self, cx: &mut Context<Self>) {
        self.last = None;
        self.devices.clear();
        self.refresh(false, cx);
    }
}
