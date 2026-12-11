//! The sync dialogs: turning sync on (start or join), entering a changed
//! passphrase, and removing a device. Passphrases live only in the inputs
//! (masked) and are handed to the core once.

use std::path::PathBuf;

use gpui_kit::TestSupportExt as _;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    dialog::{DialogAction, DialogClose, DialogFooter, DialogId},
    form::{Field, Form},
    input::{Input, InputEvent, InputState},
    notification::Notification,
    v_flex,
};
use gpui_kit::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _,
};
use termon_core::{MIN_PASSPHRASE_CHARS, Secret, SyncSetup};
use uuid::Uuid;

use super::SyncModel;

#[derive(Clone)]
pub(crate) enum Mode {
    /// Turn sync on with `folder`; `joining` when it already holds a vault.
    TurnOn {
        folder: PathBuf,
        joining: bool,
    },
    /// The key changed elsewhere.
    Unlock,
    RemoveDevice {
        id: Uuid,
        name: SharedString,
    },
}

pub(crate) struct SyncForm {
    mode: Mode,
    device_name: Entity<InputState>,
    passphrase: Entity<InputState>,
    new_passphrase: Entity<InputState>,
    confirm: Entity<InputState>,
    error: Option<SharedString>,
    saving: bool,
    dialog: Option<DialogId>,
    _subscriptions: Vec<Subscription>,
}

fn masked(placeholder: &'static str, window: &mut Window, cx: &mut App) -> Entity<InputState> {
    cx.new(|cx| {
        InputState::new(window, cx)
            .masked(true)
            .placeholder(placeholder)
    })
}

/// A name for this computer to start with.
fn default_device_name() -> String {
    if cfg!(target_os = "macos") {
        "My Mac".into()
    } else {
        "My computer".into()
    }
}

impl SyncForm {
    fn new(mode: Mode, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let device_name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("e.g. Work MacBook")
                .default_value(default_device_name())
        });
        let passphrase = masked("Sync passphrase", window, cx);
        let new_passphrase = masked("New passphrase", window, cx);
        let confirm = masked("Type it again", window, cx);
        let mut subscriptions = Vec::new();
        for input in [&device_name, &passphrase, &new_passphrase, &confirm] {
            subscriptions.push(cx.subscribe_in(
                input,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        this.submit(window, cx);
                    }
                },
            ));
        }
        Self {
            mode,
            device_name,
            passphrase,
            new_passphrase,
            confirm,
            error: None,
            saving: false,
            dialog: None,
            _subscriptions: subscriptions,
        }
    }

    fn value(input: &Entity<InputState>, cx: &App) -> String {
        input.read(cx).value().to_string()
    }

    fn fail(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.error = Some(message.into());
        cx.notify();
    }

    pub(crate) fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let passphrase = Self::value(&self.passphrase, cx);
        let short = |p: &str| p.trim().chars().count() < MIN_PASSPHRASE_CHARS;
        let model = SyncModel::global(cx);
        let service = model.read(cx).service();
        let (task, done): (_, &'static str) = match self.mode.clone() {
            Mode::TurnOn { folder, joining } => {
                if !joining {
                    if short(&passphrase) {
                        return self.fail(
                            format!("Use at least {MIN_PASSPHRASE_CHARS} characters."),
                            cx,
                        );
                    }
                    if passphrase != Self::value(&self.confirm, cx) {
                        return self.fail("The passphrases don’t match.", cx);
                    }
                }
                let setup = SyncSetup {
                    folder,
                    device_name: Self::value(&self.device_name, cx),
                    passphrase: Secret::new(passphrase),
                };
                (
                    model.update(cx, |m, cx| m.track(service.turn_on(setup), cx)),
                    "Sync is on.",
                )
            }
            Mode::Unlock => (
                model.update(cx, |m, cx| {
                    m.track(service.unlock(Secret::new(passphrase)), cx)
                }),
                "Sync is back on.",
            ),
            Mode::RemoveDevice { id, .. } => {
                let new = Self::value(&self.new_passphrase, cx);
                if short(&new) {
                    return self.fail(
                        format!(
                            "Use at least {MIN_PASSPHRASE_CHARS} characters for the new passphrase."
                        ),
                        cx,
                    );
                }
                if new != Self::value(&self.confirm, cx) {
                    return self.fail("The new passphrases don’t match.", cx);
                }
                (
                    model.update(cx, |m, cx| {
                        m.track(
                            service.remove_device(id, Secret::new(passphrase), Secret::new(new)),
                            cx,
                        )
                    }),
                    "Device removed. Enter the new passphrase on your other devices.",
                )
            }
        };
        self.error = None;
        self.saving = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |form, window, cx| {
                form.saving = false;
                match result {
                    Ok(_) => {
                        if let Some(dialog) = form.dialog {
                            window.close_dialog_by_id(dialog, cx);
                        }
                        window.push_notification(Notification::success(done), cx);
                    }
                    Err(error) => form.error = Some(error.to_string().into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn first_input(&self) -> Entity<InputState> {
        match self.mode {
            Mode::TurnOn { .. } => self.device_name.clone(),
            Mode::Unlock | Mode::RemoveDevice { .. } => self.passphrase.clone(),
        }
    }
}

impl Render for SyncForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (danger, muted) = (cx.theme().danger, cx.theme().muted_foreground);
        let note = |text: String| div().text_xs().text_color(muted).child(text);
        let mut form = Form::new();
        let mut notes = Vec::new();
        match &self.mode {
            Mode::TurnOn { folder, joining } => {
                form = form
                    .child(
                        Field::new()
                            .label("This device")
                            .child(Input::new(&self.device_name).id("sync-device-name")),
                    )
                    .child(
                        Field::new()
                            .label(if *joining {
                                "Sync passphrase"
                            } else {
                                "Choose a passphrase"
                            })
                            .child(Input::new(&self.passphrase).id("sync-passphrase")),
                    );
                if !*joining {
                    form = form.child(
                        Field::new()
                            .label("Passphrase again")
                            .child(Input::new(&self.confirm).id("sync-confirm")),
                    );
                }
                notes.push(format!("Folder: {}", folder.display()));
                notes.push(if *joining {
                    "This folder already syncs another device: use the passphrase you chose there."
                        .into()
                } else {
                    format!(
                        "Everything is encrypted on this computer before it reaches the folder; \
                         the passphrase (at least {MIN_PASSPHRASE_CHARS} characters) is needed on \
                         each device. It can’t be recovered: keep it somewhere safe."
                    )
                });
                notes.push(
                    "Hosts, groups, tags, snippets and trusted host keys sync. Passwords, private \
                     keys and settings stay on each computer."
                        .into(),
                );
            }
            Mode::Unlock => {
                form = form.child(
                    Field::new()
                        .label("New sync passphrase")
                        .child(Input::new(&self.passphrase).id("sync-passphrase")),
                );
                notes.push(
                    "A device was removed on another computer, which changed the passphrase."
                        .into(),
                );
            }
            Mode::RemoveDevice { name, .. } => {
                form = form
                    .child(
                        Field::new()
                            .label("Current passphrase")
                            .child(Input::new(&self.passphrase).id("sync-passphrase")),
                    )
                    .child(
                        Field::new()
                            .label("New passphrase")
                            .child(Input::new(&self.new_passphrase).id("sync-new-passphrase")),
                    )
                    .child(
                        Field::new()
                            .label("New passphrase again")
                            .child(Input::new(&self.confirm).id("sync-confirm")),
                    );
                notes.push(format!(
                    "“{name}” is removed and the sync key changes, so it can’t read anything \
                     from now on. Your other devices will ask for the new passphrase."
                ));
            }
        }
        v_flex()
            .gap_3()
            .child(form)
            .when_some(self.error.clone(), |this, error| {
                this.child(
                    div()
                        .id("sync-error")
                        .test_support()
                        .text_sm()
                        .text_color(danger)
                        .child(error),
                )
            })
            .children(notes.into_iter().map(note))
    }
}

/// Opens one of the sync dialogs.
pub(crate) fn open_sync_dialog(mode: Mode, window: &mut Window, cx: &mut App) -> Entity<SyncForm> {
    let (title, ok): (&'static str, &'static str) = match &mode {
        Mode::TurnOn { joining: true, .. } => ("Join sync", "Join"),
        Mode::TurnOn { .. } => ("Turn on sync", "Turn on sync"),
        Mode::Unlock => ("Enter the new passphrase", "Continue"),
        Mode::RemoveDevice { .. } => ("Remove device", "Remove device"),
    };
    let form = cx.new(|cx| SyncForm::new(mode, window, cx));
    let dialog = window.open_dialog(cx, {
        let form = form.clone();
        move |dialog, _, cx| {
            let saving = form.read(cx).saving;
            dialog
                .title(title)
                .child(form.clone())
                .footer(
                    DialogFooter::new()
                        .child(
                            DialogClose::new()
                                .child(Button::new("sync-cancel").label("Cancel").outline()),
                        )
                        .child(
                            DialogAction::new().child(
                                Button::new("sync-ok")
                                    .primary()
                                    .label(ok)
                                    .loading(saving)
                                    .disabled(saving),
                            ),
                        ),
                )
                .on_ok({
                    let form = form.clone();
                    move |_, window, cx| {
                        form.update(cx, |form, cx| form.submit(window, cx));
                        false
                    }
                })
        }
    });
    form.update(cx, |form, cx| {
        form.dialog = Some(dialog);
        form.first_input().update(cx, |state, cx| {
            state.focus(window, cx);
            state.select_all(window, cx);
        });
    });
    form
}
