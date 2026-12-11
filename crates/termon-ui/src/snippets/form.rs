//! The snippet form, in the right-side sheet.

use std::collections::{HashMap, HashSet};

use gpui_kit::TestSupportExt as _;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
    WindowExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    scroll::ScrollableElement as _,
    v_flex,
};
use gpui_kit::{
    App, AppContext as _, Context, DefiniteLength, Entity, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, rems,
};
use termon_core::{CoreError, SnippetDraft, SnippetField, SnippetId, placeholders};
use termon_hosts::{GroupId, HostId};

use super::store::SnippetStore;
use crate::hosts::HostStore;

pub(crate) struct SnippetForm {
    id: Option<SnippetId>,
    name: Entity<InputState>,
    body: Entity<TextareaState>,
    tags: Entity<InputState>,
    run_immediately: bool,
    hosts: HashSet<HostId>,
    groups: HashSet<GroupId>,
    errors: HashMap<SnippetField, SharedString>,
    error: Option<SharedString>,
    saving: bool,
    _subscriptions: Vec<Subscription>,
}

impl SnippetForm {
    fn new(
        id: Option<SnippetId>,
        preset_host: Option<HostId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let saved = id.and_then(|id| SnippetStore::global(cx).read(cx).snippet(id).cloned());
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Name, e.g. Tail nginx log")
                .default_value(saved.as_ref().map(|s| s.name.clone()).unwrap_or_default())
        });
        let body = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("Command, e.g. tail -n {{lines:100}} -f {{log_path}}")
                .default_value(saved.as_ref().map(|s| s.body.clone()).unwrap_or_default())
        });
        let tags = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Tags, comma separated")
                .default_value(
                    saved
                        .as_ref()
                        .map(|s| s.tags.join(", "))
                        .unwrap_or_default(),
                )
        });
        let mut subscriptions: Vec<Subscription> = [&name, &tags]
            .into_iter()
            .map(|input| {
                cx.subscribe_in(input, window, |this, _, event: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        this.submit(window, cx);
                    }
                })
            })
            .collect();
        // "Asks for" follows the command as it's typed.
        subscriptions.push(cx.observe(&body, |_, _, cx| cx.notify()));
        Self {
            id: saved.as_ref().map(|s| s.id),
            run_immediately: saved.as_ref().is_some_and(|s| s.run_immediately),
            hosts: match &saved {
                Some(s) => s.hosts.iter().copied().collect(),
                None => preset_host.into_iter().collect(),
            },
            groups: saved
                .as_ref()
                .map(|s| s.groups.iter().copied().collect())
                .unwrap_or_default(),
            name,
            body,
            tags,
            errors: HashMap::new(),
            error: None,
            saving: false,
            _subscriptions: subscriptions,
        }
    }

    #[cfg(test)]
    pub(crate) fn set_body(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_owned();
        self.body
            .update(cx, |state, cx| state.set_value(text, window, cx));
    }

    fn draft(&self, cx: &App) -> SnippetDraft {
        SnippetDraft {
            name: self.name.read(cx).value().to_string(),
            body: self.body.read(cx).value().to_string(),
            tags: self.tags.read(cx).value().to_string(),
            run_immediately: self.run_immediately,
            hosts: self.hosts.iter().copied().collect(),
            groups: self.groups.iter().copied().collect(),
        }
    }

    fn set_errors(
        &mut self,
        errors: Vec<termon_core::SnippetFieldError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.errors = errors
            .iter()
            .map(|e| (e.field, SharedString::from(e.message.clone())))
            .collect();
        match errors.first().map(|e| e.field) {
            Some(SnippetField::Name) => self.name.update(cx, |s, cx| s.focus(window, cx)),
            Some(SnippetField::Tags) => self.tags.update(cx, |s, cx| s.focus(window, cx)),
            Some(SnippetField::Body) => window.focus(&self.body.focus_handle(cx), cx),
            _ => {}
        }
        cx.notify();
    }

    pub(crate) fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let draft = self.draft(cx);
        if let Err(errors) = draft.validate() {
            self.set_errors(errors, window, cx);
            return;
        }
        self.errors.clear();
        self.error = None;
        self.saving = true;
        cx.notify();
        let id = self.id;
        let task = SnippetStore::global(cx).update(cx, |store, cx| store.save(id, draft, cx));
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |form, window, cx| {
                form.saving = false;
                match result {
                    Ok(_) => window.close_sheet(cx),
                    Err(CoreError::InvalidSnippet(errors)) => form.set_errors(errors, window, cx),
                    Err(error) => form.error = Some(error.to_string().into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn field_error(&self, field: SnippetField, cx: &App) -> Option<impl IntoElement> {
        self.errors.get(&field).map(|message| {
            div()
                .text_xs()
                .text_color(cx.theme().danger)
                .child(message.clone())
        })
    }

    fn render_scope(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let store = HostStore::global(cx);
        let store = store.read(cx);
        let mut groups = store.groups().to_vec();
        groups.sort_by_key(|g| g.name.to_lowercase());
        let mut hosts = store.hosts().to_vec();
        hosts.sort_by_key(|h| h.name.to_lowercase());
        let muted = cx.theme().muted_foreground;
        let everywhere = self.hosts.is_empty() && self.groups.is_empty();
        v_flex()
            .gap_1()
            .child(div().text_xs().text_color(muted).child(if everywhere {
                "For every host. Pick hosts or groups to list it first there and nowhere else."
            } else {
                "Only for the hosts and groups ticked."
            }))
            .child(
                v_flex()
                    .id("snippet-scope")
                    .max_h(rems(12.))
                    .overflow_y_scrollbar()
                    .gap_1()
                    .children(groups.into_iter().map(|group| {
                        let id = group.id;
                        Checkbox::new(SharedString::from(format!("snippet-group-{id}")))
                            .label(format!("{} (group)", group.name))
                            .checked(self.groups.contains(&id))
                            .on_change(cx.listener(move |this, checked: &bool, _, cx| {
                                if *checked {
                                    this.groups.insert(id);
                                } else {
                                    this.groups.remove(&id);
                                }
                                cx.notify();
                            }))
                    }))
                    .children(hosts.into_iter().map(|host| {
                        let id = host.id;
                        Checkbox::new(SharedString::from(format!("snippet-host-{id}")))
                            .label(host.name.clone())
                            .checked(self.hosts.contains(&id))
                            .on_change(cx.listener(move |this, checked: &bool, _, cx| {
                                if *checked {
                                    this.hosts.insert(id);
                                } else {
                                    this.hosts.remove(&id);
                                }
                                cx.notify();
                            }))
                    })),
            )
            .children(self.field_error(SnippetField::Scope, cx))
    }
}

impl Render for SnippetForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let card = || {
            v_flex()
                .gap_2()
                .p_3()
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.border)
        };
        let heading = |title: &'static str| {
            div()
                .text_xs()
                .font_medium()
                .text_color(muted)
                .child(title.to_uppercase())
        };
        let asks: Vec<String> = placeholders(&self.body.read(cx).value())
            .into_iter()
            .map(|p| p.name)
            .collect();
        v_flex()
            .gap_3()
            .pb_4()
            .when_some(self.error.clone(), |this, error| {
                this.child(Alert::error("snippet-error", error).title("Couldn’t save the snippet"))
            })
            .child(
                card()
                    .child(
                        Input::new(&self.name)
                            .id("snippet-name")
                            .aria_label("Snippet name")
                            .prefix(
                                Icon::new(gpui_kit::assets::IconName::SquareTerminal)
                                    .small()
                                    .text_color(muted),
                            ),
                    )
                    .children(self.field_error(SnippetField::Name, cx)),
            )
            .child(
                card()
                    .child(heading("Command"))
                    .child(
                        Textarea::new(&self.body)
                            .aria_label("Command")
                            .h(rems(8.))
                            .font_family(theme.mono_font_family.clone())
                            .text_xs(),
                    )
                    .children(self.field_error(SnippetField::Body, cx))
                    .child(
                        div()
                            .id("snippet-asks")
                            .test_support()
                            .text_xs()
                            .text_color(muted)
                            .child(if asks.is_empty() {
                                "Write {{name}} or {{name:default}} where a value should be asked for when it runs."
                                    .to_string()
                            } else {
                                format!("Asks for: {}", asks.join(", "))
                            }),
                    )
                    .child(
                        Checkbox::new("snippet-run")
                            .label("Run immediately (press Return after pasting)")
                            .checked(self.run_immediately)
                            .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                this.run_immediately = *checked;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                card()
                    .child(
                        Input::new(&self.tags)
                            .id("snippet-tags")
                            .aria_label("Tags")
                            .prefix(Icon::new(IconName::Inbox).small().text_color(muted)),
                    )
                    .children(self.field_error(SnippetField::Tags, cx)),
            )
            .child(card().child(heading("Hosts")).child(self.render_scope(cx)))
    }
}

/// Opens the snippet form: a new snippet (optionally for `host`) or `id`.
pub(crate) fn open_snippet_sheet(
    id: Option<SnippetId>,
    host: Option<HostId>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<SnippetForm> {
    let form = cx.new(|cx| SnippetForm::new(id, host, window, cx));
    let title = if form.read(cx).id.is_some() {
        "Edit snippet"
    } else {
        "New snippet"
    };
    window.open_sheet(cx, {
        let form = form.clone();
        move |sheet, _, cx| {
            let saving = form.read(cx).saving;
            sheet
                .title(h_flex().font_medium().child(title))
                .size(DefiniteLength::Absolute(rems(30.).into()))
                .overlay_closable(false)
                .child(form.clone())
                .footer(
                    h_flex().w_full().child(
                        Button::new("snippet-save")
                            .primary()
                            .rounded_full()
                            .flex_1()
                            .label("Save snippet")
                            .loading(saving)
                            .disabled(saving)
                            .on_click({
                                let form = form.clone();
                                move |_, window, cx| {
                                    form.update(cx, |form, cx| form.submit(window, cx))
                                }
                            }),
                    ),
                )
        }
    });
    form.update(cx, |form, cx| {
        form.name.update(cx, |state, cx| state.focus(window, cx));
    });
    form
}
