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
    App, AppContext as _, ClipboardItem, Context, Entity, IntoElement, ParentElement as _, Render,
    SharedString, Styled as _, Subscription, Window, div, prelude::FluentBuilder as _,
};

use super::store::KeyStore;

/// The “Generate key” form, inside a dialog.
struct GenerateForm {
    name: Entity<InputState>,
    error: Option<SharedString>,
    saving: bool,
    dialog: Option<DialogId>,
    _subscription: Subscription,
}

impl GenerateForm {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("e.g. Work laptop")
                .default_value("Termon key")
        });
        let subscription =
            cx.subscribe_in(&name, window, |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.submit(window, cx);
                }
            });
        Self {
            name,
            error: None,
            saving: false,
            dialog: None,
            _subscription: subscription,
        }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let name = self.name.read(cx).value().to_string();
        if let Err(message) = termon_keys::validate_name(&name) {
            self.error = Some(message.into());
            cx.notify();
            return;
        }
        self.error = None;
        self.saving = true;
        cx.notify();
        let task = KeyStore::global(cx).update(cx, |store, cx| store.generate(name, cx));
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |form, window, cx| {
                form.saving = false;
                match result {
                    Ok(key) => {
                        if let Some(dialog) = form.dialog {
                            window.close_dialog_by_id(dialog, cx);
                        }
                        cx.write_to_clipboard(ClipboardItem::new_string(key.public_key));
                        window.push_notification(
                            Notification::success(
                                "Key generated. Its public key is on the clipboard, ready for ~/.ssh/authorized_keys.",
                            ),
                            cx,
                        );
                    }
                    Err(error) => form.error = Some(error.to_string().into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

impl Render for GenerateForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (danger, muted) = (cx.theme().danger, cx.theme().muted_foreground);
        v_flex()
            .gap_3()
            .child(
                Form::new().child(
                    Field::new()
                        .label("Name")
                        .when_some(self.error.clone(), move |this, error| {
                            this.description_fn(move |_, _| {
                                div().text_color(danger).child(error.clone())
                            })
                        })
                        .child(Input::new(&self.name).id("generate-key-name")),
                ),
            )
            .child(div().text_xs().text_color(muted).child(
                "Creates an Ed25519 key. The private key is stored in your system keychain; \
                 the public key is copied so you can add it to servers.",
            ))
    }
}

/// Opens the “Generate key” dialog.
pub(crate) fn open_generate_dialog(window: &mut Window, cx: &mut App) {
    let form = cx.new(|cx| GenerateForm::new(window, cx));
    let dialog = window.open_dialog(cx, {
        let form = form.clone();
        move |dialog, _, cx| {
            let saving = form.read(cx).saving;
            dialog
                .title("Generate key")
                .child(form.clone())
                .footer(
                    DialogFooter::new()
                        .child(
                            DialogClose::new()
                                .child(Button::new("generate-cancel").label("Cancel").outline()),
                        )
                        .child(
                            DialogAction::new().child(
                                Button::new("generate-key")
                                    .primary()
                                    .label("Generate")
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
        form.name.update(cx, |state, cx| {
            state.focus(window, cx);
            state.select_all(window, cx);
        });
    });
}
