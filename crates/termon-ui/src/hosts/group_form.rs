use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    dialog::{DialogAction, DialogClose, DialogFooter, DialogId},
    form::{Field, Form},
    input::{Input, InputEvent, InputState},
};
use gpui_kit::{
    App, AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, SharedString,
    Styled as _, Subscription, Window, div, prelude::FluentBuilder as _,
};
use termon_hosts::HostGroup;

use super::store::HostStore;

/// The “New group” form, rendered inside a dialog.
pub(crate) struct GroupForm {
    name: Entity<InputState>,
    error: Option<SharedString>,
    saving: bool,
    dialog: Option<DialogId>,
    _subscription: Subscription,
}

impl GroupForm {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Production"));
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
        if let Err(message) = HostGroup::validate_name(&name) {
            self.error = Some(message.into());
            cx.notify();
            return;
        }
        self.error = None;
        self.saving = true;
        cx.notify();
        let task = HostStore::global(cx).update(cx, |store, cx| store.create_group(name, cx));
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |form, window, cx| {
                form.saving = false;
                match result {
                    Ok(_) => {
                        if let Some(dialog) = form.dialog {
                            window.close_dialog_by_id(dialog, cx);
                        }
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

impl Render for GroupForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let danger = cx.theme().danger;
        Form::new().child(
            Field::new()
                .label("Name")
                .when_some(self.error.clone(), move |this, error| {
                    this.description_fn(move |_, _| div().text_color(danger).child(error.clone()))
                })
                .child(Input::new(&self.name).id("group-name")),
        )
    }
}

/// Opens the “New group” dialog.
pub(crate) fn open_group_dialog(window: &mut Window, cx: &mut App) {
    let form = cx.new(|cx| GroupForm::new(window, cx));
    let dialog = window.open_dialog(cx, {
        let form = form.clone();
        move |dialog, _, cx| {
            let saving = form.read(cx).saving;
            dialog
                .title("New group")
                .child(form.clone())
                .footer(
                    DialogFooter::new()
                        .child(
                            DialogClose::new()
                                .child(Button::new("group-cancel").label("Cancel").outline()),
                        )
                        .child(
                            DialogAction::new().child(
                                Button::new("group-create")
                                    .primary()
                                    .label("Create group")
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
        form.name.update(cx, |state, cx| state.focus(window, cx));
    });
}
