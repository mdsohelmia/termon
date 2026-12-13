//! A Files panel's uploads and downloads, with their progress, as a view
//! of their own. GPUI redraws a notified view's ancestors too, so a
//! progress tick still redraws the panel around the list.

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::{
    AnyElement, Context, EventEmitter, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, SharedString, Styled as _, Task, Window, div, prelude::FluentBuilder as _, px,
};
use termon_core::{Cancel, RemoteFiles, RemotePath, SftpError};

use super::human_size;

/// Redraw rate while transfers run, for their progress.
const PROGRESS_TICK: Duration = Duration::from_millis(200);

pub(crate) enum TransfersEvent {
    /// A download into this folder on this computer ended, done or not.
    Downloaded(PathBuf),
    /// An upload into this server folder ended, done or not.
    Uploaded(RemotePath),
    /// The user chose to replace a server file with this upload.
    Replace {
        local: PathBuf,
        into: RemotePath,
        total: u64,
    },
}

#[derive(Debug, Clone, PartialEq)]
enum TransferState {
    Running,
    Done,
    Failed(String),
    /// An upload found a file of that name; the user decides.
    Exists,
}

enum Direction {
    /// `saved` is where it landed, once done.
    Down {
        saved: Option<PathBuf>,
    },
    Up {
        local: PathBuf,
        into: RemotePath,
    },
}

struct Transfer {
    id: u64,
    name: String,
    direction: Direction,
    total: u64,
    done: Arc<AtomicU64>,
    cancel: Cancel,
    state: TransferState,
}

/// The transfers of one Files panel, newest last.
#[derive(Default)]
pub(crate) struct Transfers {
    list: Vec<Transfer>,
    next: u64,
    _ticker: Option<Task<()>>,
}

impl EventEmitter<TransfersEvent> for Transfers {}

impl Transfers {
    /// Downloads server file `path` (`total` bytes) into local folder `into`.
    pub(crate) fn download(
        &mut self,
        files: &RemoteFiles,
        path: RemotePath,
        total: u64,
        into: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let name = path.name().unwrap_or_default().to_owned();
        let (id, done, cancel) = self.add(name, Direction::Down { saved: None }, total);
        let task = files.download(path, into.clone(), cancel, done);
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(transfer) = this.get_mut(id) {
                    match result {
                        Ok(saved) => {
                            transfer.direction = Direction::Down { saved: Some(saved) };
                            transfer.state = TransferState::Done;
                        }
                        Err(error) => transfer.state = TransferState::Failed(error.to_string()),
                    }
                }
                cx.emit(TransfersEvent::Downloaded(into));
                cx.notify();
            });
        })
        .detach();
        self.tick(cx);
        cx.notify();
    }

    /// Uploads local file `local` (`total` bytes) into server folder
    /// `into`; `replace` overwrites a file of that name.
    pub(crate) fn upload(
        &mut self,
        files: &RemoteFiles,
        local: PathBuf,
        total: u64,
        into: RemotePath,
        replace: bool,
        cx: &mut Context<Self>,
    ) {
        let name = local
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (id, done, cancel) = self.add(
            name,
            Direction::Up {
                local: local.clone(),
                into: into.clone(),
            },
            total,
        );
        let task = files.upload(local, into.clone(), replace, cancel, done);
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(transfer) = this.get_mut(id) {
                    transfer.state = match result {
                        Ok(_) => TransferState::Done,
                        Err(SftpError::Exists(_)) => TransferState::Exists,
                        Err(error) => TransferState::Failed(error.to_string()),
                    };
                }
                cx.emit(TransfersEvent::Uploaded(into));
                cx.notify();
            });
        })
        .detach();
        self.tick(cx);
        cx.notify();
    }

    fn add(
        &mut self,
        name: String,
        direction: Direction,
        total: u64,
    ) -> (u64, Arc<AtomicU64>, Cancel) {
        self.next += 1;
        let id = self.next;
        let done = Arc::new(AtomicU64::new(0));
        let cancel = Cancel::default();
        self.list.push(Transfer {
            id,
            name,
            direction,
            total,
            done: done.clone(),
            cancel: cancel.clone(),
            state: TransferState::Running,
        });
        (id, done, cancel)
    }

    fn get_mut(&mut self, id: u64) -> Option<&mut Transfer> {
        self.list.iter_mut().find(|t| t.id == id)
    }

    /// Redraws while anything is moving, for the progress bars.
    fn tick(&mut self, cx: &mut Context<Self>) {
        if self._ticker.is_some() {
            return;
        }
        self._ticker = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(PROGRESS_TICK).await;
                let running = this.update(cx, |this, cx| {
                    cx.notify();
                    let running = this.list.iter().any(|t| t.state == TransferState::Running);
                    if !running {
                        this._ticker = None;
                    }
                    running
                });
                if !matches!(running, Ok(true)) {
                    break;
                }
            }
        }));
    }

    /// Uploads again over the existing file, after the user said so.
    fn replace(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(at) = self.list.iter().position(|t| t.id == id) else {
            return;
        };
        let transfer = self.list.remove(at);
        if let Direction::Up { local, into } = transfer.direction {
            cx.emit(TransfersEvent::Replace {
                local,
                into,
                total: transfer.total,
            });
        }
        cx.notify();
    }

    fn cancel(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(transfer) = self.get_mut(id) {
            transfer.cancel.cancel();
        }
        cx.notify();
    }

    fn dismiss(&mut self, id: u64, cx: &mut Context<Self>) {
        self.list.retain(|t| t.id != id);
        cx.notify();
    }

    fn clear_finished(&mut self, cx: &mut Context<Self>) {
        self.list.retain(|t| t.state == TransferState::Running);
        cx.notify();
    }

    fn render_transfer(&self, transfer: &Transfer, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let id = transfer.id;
        let done = transfer.done.load(Ordering::Relaxed);
        let fraction = if transfer.total == 0 {
            if transfer.state == TransferState::Done {
                1.
            } else {
                0.
            }
        } else {
            (done as f32 / transfer.total as f32).clamp(0., 1.)
        };
        let upload = matches!(transfer.direction, Direction::Up { .. });
        let detail: SharedString = match &transfer.state {
            TransferState::Running => {
                format!("{} of {}", human_size(done), human_size(transfer.total)).into()
            }
            TransferState::Done if upload => "Uploaded".into(),
            TransferState::Done => "Downloaded".into(),
            TransferState::Failed(reason) => reason.clone().into(),
            TransferState::Exists => "A file with this name exists.".into(),
        };
        let failed = matches!(transfer.state, TransferState::Failed(_));
        let saved = match &transfer.direction {
            Direction::Down { saved: Some(path) } => Some(path.clone()),
            _ => None,
        };
        v_flex()
            .id(("transfer", id as usize))
            .test_support()
            .gap_1()
            .px_3()
            .py_1p5()
            .child(
                h_flex()
                    .gap_2()
                    .text_xs()
                    .child(
                        Icon::new(if upload {
                            IconName::ArrowUp
                        } else {
                            IconName::ArrowDown
                        })
                        .xsmall()
                        .text_color(theme.muted_foreground),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(transfer.name.clone()),
                    )
                    .map(|this| match &transfer.state {
                        TransferState::Running => this.child(
                            Button::new(("transfer-cancel", id as usize))
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::X))
                                .tooltip("Cancel")
                                .on_click(cx.listener(move |this, _, _, cx| this.cancel(id, cx))),
                        ),
                        TransferState::Exists => this
                            .child(
                                Button::new(("transfer-replace", id as usize))
                                    .xsmall()
                                    .label("Replace")
                                    .on_click(
                                        cx.listener(move |this, _, _, cx| this.replace(id, cx)),
                                    ),
                            )
                            .child(
                                Button::new(("transfer-skip", id as usize))
                                    .ghost()
                                    .xsmall()
                                    .label("Skip")
                                    .on_click(
                                        cx.listener(move |this, _, _, cx| this.dismiss(id, cx)),
                                    ),
                            ),
                        _ => this
                            .children(saved.map(|path| {
                                Button::new(("transfer-reveal", id as usize))
                                    .ghost()
                                    .xsmall()
                                    .label("Show")
                                    .tooltip("Show in Finder")
                                    .on_click(move |_, _, cx| cx.reveal_path(&path))
                            }))
                            .child(
                                Button::new(("transfer-dismiss", id as usize))
                                    .ghost()
                                    .xsmall()
                                    .icon(Icon::new(IconName::X))
                                    .on_click(
                                        cx.listener(move |this, _, _, cx| this.dismiss(id, cx)),
                                    ),
                            ),
                    }),
            )
            .child(
                div()
                    .h(px(3.))
                    .w_full()
                    .rounded_full()
                    .bg(theme.border)
                    .child(
                        div()
                            .h_full()
                            .w(gpui_kit::relative(fraction))
                            .rounded_full()
                            .bg(if failed { theme.danger } else { theme.primary }),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .truncate()
                    .text_color(if failed {
                        theme.danger
                    } else {
                        theme.muted_foreground
                    })
                    .child(detail),
            )
    }
}

impl Render for Transfers {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.list.is_empty() {
            return div().into_any_element();
        }
        let finished = self.list.iter().any(|t| t.state != TransferState::Running);
        let rows: Vec<AnyElement> = self
            .list
            .iter()
            .rev()
            .take(5)
            .map(|t| self.render_transfer(t, cx).into_any_element())
            .collect();
        v_flex()
            .id("files-transfers")
            .flex_none()
            .border_t_1()
            .border_color(crate::theme::colors::colors(cx).divider)
            .py_1()
            .child(
                h_flex()
                    .px_3()
                    .h(px(24.))
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(div().flex_1().child("Transfers"))
                    .when(finished, |this| {
                        this.child(
                            Button::new("transfers-clear")
                                .ghost()
                                .xsmall()
                                .label("Clear")
                                .on_click(cx.listener(|this, _, _, cx| this.clear_finished(cx))),
                        )
                    }),
            )
            .children(rows)
            .into_any_element()
    }
}
