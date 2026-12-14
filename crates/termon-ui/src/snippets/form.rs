//! The snippet form, in the right-side sheet.

use std::collections::{HashMap, HashSet};

use gpui_kit::TestSupportExt as _;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, WindowExt as _,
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
    /// What to ask Claude for ("Draft with AI").
    ask: Entity<InputState>,
    drafting: bool,
    /// How the last draft went: Claude's note, or why it failed (`true`).
    drafted: Option<(SharedString, bool)>,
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
                .placeholder("e.g. Tail nginx log")
                .default_value(saved.as_ref().map(|s| s.name.clone()).unwrap_or_default())
        });
        let body = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("e.g. tail -n {{lines:100}} -f {{log_path}}")
                .default_value(saved.as_ref().map(|s| s.body.clone()).unwrap_or_default())
        });
        let tags = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("e.g. nginx, logs")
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
        let ask = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("e.g. follow a container's logs, last 100 lines")
        });
        subscriptions.push(cx.subscribe_in(
            &ask,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.draft_with_ai(window, cx);
                }
            },
        ));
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
            ask,
            drafting: false,
            drafted: None,
            _subscriptions: subscriptions,
        }
    }

    /// Asks Claude for a snippet that does what the user described, and
    /// fills the form with it. Nothing is saved or run: the user reviews it.
    fn draft_with_ai(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let request = self.ask.read(cx).value().trim().to_owned();
        if request.is_empty() || self.drafting {
            return;
        }
        let settings = crate::settings::SettingsModel::global(cx)
            .read(cx)
            .settings()
            .agent
            .clone();
        if !settings.enabled {
            return;
        }
        self.drafting = true;
        self.drafted = None;
        cx.notify();
        let agent = crate::core(cx).agent();
        let config = agent.adapter_config(termon_settings::AgentProvider::Claude, &settings);
        let draft = async move { agent.draft_snippet(config.await?, request).await };
        cx.spawn_in(window, async move |this, cx| {
            let result = draft.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.drafting = false;
                match result {
                    Ok(idea) => {
                        this.name
                            .update(cx, |state, cx| state.set_value(idea.name, window, cx));
                        this.set_body(&idea.command, window, cx);
                        let tags = idea.tags.join(", ");
                        this.tags
                            .update(cx, |state, cx| state.set_value(tags, window, cx));
                        this.drafted = Some((
                            "Drafted by Claude. Check the command before you save it.".into(),
                            false,
                        ));
                    }
                    Err(error) => {
                        this.drafted = Some((format!("Couldn’t draft it. {error}").into(), true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// "Draft with AI": a description and a button; or, with the agent
    /// off, a way to turn it on.
    fn render_ai(&self, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let theme = cx.theme();
        let (muted, danger) = (theme.muted_foreground, theme.danger);
        let enabled = crate::settings::SettingsModel::global(cx)
            .read(cx)
            .settings()
            .agent
            .enabled;
        if !enabled {
            return h_flex()
                .id("snippet-ai-off")
                .test_support()
                .gap_2()
                .child(div().flex_1().text_xs().text_color(muted).child(
                    "Turn on the AI agent to have Claude draft snippets from a description.",
                ))
                .child(
                    Button::new("snippet-ai-settings")
                        .ghost()
                        .xsmall()
                        .label("Settings…")
                        .on_click(|_, window, cx| {
                            window.close_sheet(cx);
                            window.dispatch_action(Box::new(crate::actions::OpenAgentSettings), cx)
                        }),
                )
                .into_any_element();
        }
        let typed = !self.ask.read(cx).value().trim().is_empty();
        v_flex()
            .id("snippet-ai")
            .test_support()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div().flex_1().child(
                            Input::new(&self.ask).id("snippet-ai-ask").prefix(
                                Icon::new(gpui_kit::assets::IconName::Sparkles)
                                    .small()
                                    .text_color(muted),
                            ),
                        ),
                    )
                    .child(
                        Button::new("snippet-ai-draft")
                            .outline()
                            .label("Draft")
                            .loading(self.drafting)
                            .disabled(!typed || self.drafting)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.draft_with_ai(window, cx)),
                            ),
                    ),
            )
            .child(
                div()
                    .id("snippet-ai-note")
                    .test_support()
                    .text_xs()
                    .text_color(match &self.drafted {
                        Some((_, true)) => danger,
                        _ => muted,
                    })
                    .child(match &self.drafted {
                        Some((note, _)) => note.clone(),
                        None if self.drafting => "Claude is writing it…".into(),
                        None => "Your description goes to Anthropic. Nothing is run or saved \
                                 until you choose to."
                            .into(),
                    }),
            )
            .into_any_element()
    }

    /// A new snippet from `command`: its body, and a name to start from.
    pub(crate) fn prefill(&mut self, command: &str, window: &mut Window, cx: &mut Context<Self>) {
        let name: String = command.chars().take(60).collect();
        self.name
            .update(cx, |state, cx| state.set_value(name, window, cx));
        self.set_body(command, window, cx);
    }

    pub(crate) fn set_body(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_owned();
        self.body
            .update(cx, |state, cx| state.set_value(text, window, cx));
    }

    /// What the form holds, for tests.
    #[cfg(test)]
    pub(crate) fn values(&self, cx: &App) -> SnippetDraft {
        self.draft(cx)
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
        let ai = self.id.is_none().then(|| self.render_ai(cx));
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let card = || {
            v_flex()
                .gap_2()
                .p_3()
                .rounded(crate::theme::tokens::RADIUS_CARD)
                // Inside a sheet, a fill step groups the fields; a border
                // would box them in twice.
                .bg(crate::theme::colors::colors(cx).veil)
        };
        let heading = |title: &'static str| {
            div()
                .text_xs()
                .font_medium()
                .text_color(muted)
                .child(title.to_uppercase())
        };
        let (asks, wrong) = asks_line(&self.body.read(cx).value());
        let danger = theme.danger;
        v_flex()
            .gap_3()
            .pb_4()
            .when_some(self.error.clone(), |this, error| {
                this.child(Alert::error("snippet-error", error).title("Couldn’t save the snippet"))
            })
            .when_some(ai, |this, ai| {
                this.child(card().child(heading("Draft with AI")).child(ai))
            })
            .child(
                card()
                    .child(heading("Name"))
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
                            .text_color(if wrong { danger } else { muted })
                            .child(asks),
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
                    .child(heading("Tags"))
                    .child(
                        Input::new(&self.tags)
                            .id("snippet-tags")
                            .aria_label("Tags")
                            .prefix(
                                Icon::new(gpui_kit::assets::IconName::Tag)
                                    .small()
                                    .text_color(muted),
                            ),
                    )
                    .children(self.field_error(SnippetField::Tags, cx)),
            )
            .child(card().child(heading("Hosts")).child(self.render_scope(cx)))
    }
}

/// The line under the command, as it's typed: what running it will ask
/// for (with defaults), or what's wrong with its placeholders (`true`), so
/// a mistake shows before Save.
fn asks_line(body: &str) -> (String, bool) {
    if let Some(problem) = termon_core::placeholder_problem(body) {
        return (problem, true);
    }
    let asks: Vec<String> = placeholders(body)
        .into_iter()
        .map(|p| match p.default.as_str() {
            "" => p.name,
            default => format!("{} ({default})", p.name),
        })
        .collect();
    let line = if asks.is_empty() {
        "Write {{name}} or {{name:default}} where a value should be asked for when it runs."
            .to_owned()
    } else {
        format!("Asks for: {}", asks.join(", "))
    };
    (line, false)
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

#[cfg(test)]
mod tests {
    use super::asks_line;

    #[test]
    fn the_command_says_what_it_asks_for_or_what_is_wrong() {
        assert_eq!(
            asks_line("tail -n {{ lines:100 }} -f {{log_path}}"),
            ("Asks for: lines (100), log_path".to_owned(), false)
        );
        assert!(asks_line("ls -la").0.starts_with("Write {{name}}"));
        let (line, wrong) = asks_line("echo {{unclosed");
        assert!(wrong);
        assert_eq!(line, "Close each {{placeholder}} with }}.");
        assert!(!asks_line("docker ps --format '{{.Names}}'").1);
    }
}
