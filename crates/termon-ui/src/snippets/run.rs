//! Running a snippet: pick one, fill in its values, type it into the
//! focused pane, or every pane of the tab after confirming.
//!
//! Snippets are typed as a paste. Without "run immediately" the command waits
//! at the prompt; a multi-line snippet only waits if the shell turned on
//! bracketed paste, so otherwise it asks first.

use std::{cell::RefCell, rc::Rc};

use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _, WindowExt as _,
    button::{Button, ButtonVariant, ButtonVariants as _},
    command::{Command, CommandGroup, CommandItem, CommandState},
    h_flex,
    input::{Input, InputEvent, InputState},
    notification::Notification,
    v_flex,
};
use gpui_kit::{
    App, AppContext as _, Context, Entity, Focusable as _, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, px,
};
use termon_core::{Relevance, Snippet, SnippetId, fill, for_host, placeholders};

use super::store::SnippetStore;
use crate::hosts::HostStore;
use crate::sessions::{SessionView, WorkspaceHandle};

/// Where a snippet goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reach {
    /// The focused pane.
    Focused,
    /// Every connected pane of the active tab.
    AllPanes,
}

/// The panes a snippet would go to, focused first; empty when there's no
/// connected terminal.
fn targets(reach: Reach, cx: &App) -> Vec<Entity<SessionView>> {
    let Some(workspace) = cx
        .try_global::<WorkspaceHandle>()
        .and_then(|handle| handle.0.upgrade())
    else {
        return Vec::new();
    };
    let workspace = workspace.read(cx);
    let Some(focused) = workspace.active_session(cx) else {
        return Vec::new();
    };
    let mut panes = vec![focused.clone()];
    if reach == Reach::AllPanes {
        panes.extend(
            workspace
                .active_panes()
                .map(|tab| tab.read(cx).panes())
                .unwrap_or_default()
                .into_iter()
                .filter(|pane| *pane != focused),
        );
    }
    panes.retain(|pane| pane.read(cx).is_connected());
    panes
}

fn notify_no_terminal(window: &mut Window, cx: &mut App) {
    window.push_notification(
        Notification::warning("Open a connected terminal to run a snippet."),
        cx,
    );
}

/// Opens the snippet picker for the focused pane's host.
pub(crate) fn open_picker(reach: Reach, window: &mut Window, cx: &mut App) {
    let panes = targets(reach, cx);
    let Some(focused) = panes.first() else {
        notify_no_terminal(window, cx);
        return;
    };
    let host = focused.read(cx).host_id();
    let group = HostStore::global(cx)
        .read(cx)
        .host(host)
        .and_then(|h| h.group_id);
    let snippets: Vec<Snippet> = for_host(
        SnippetStore::global(cx).read(cx).snippets(),
        Some(host),
        group,
    )
    .into_iter()
    .cloned()
    .collect();
    let ids: Vec<SnippetId> = snippets.iter().map(|s| s.id).collect();
    let items: Vec<CommandItem> = snippets
        .iter()
        .map(|s| snippet_row(s, s.relevance(Some(host), group)))
        .collect();
    let state = cx.new(|cx| CommandState::new(window, cx));
    let focused_once = Rc::new(std::cell::Cell::new(false));
    let title = match reach {
        Reach::Focused => "Run a snippet",
        Reach::AllPanes => "Run a snippet on every pane",
    };
    let chosen: Rc<RefCell<Vec<SnippetId>>> = Rc::new(RefCell::new(ids));
    window.open_dialog(cx, move |dialog, _, _| {
        let (state, items, chosen, focused_once) = (
            state.clone(),
            items.clone(),
            chosen.clone(),
            focused_once.clone(),
        );
        dialog
            .close_button(false)
            .p_0()
            .width(px(620.))
            .margin_top(px(72.))
            .content(move |content, window, cx| {
                if !focused_once.replace(true) {
                    let state = state.clone();
                    window.defer(cx, move |window, cx| {
                        state.read(cx).focus_handle(cx).focus(window, cx);
                    });
                }
                let chosen = chosen.clone();
                content.child(
                    Command::new(&state)
                        .bordered(false)
                        .rounded(crate::theme::tokens::RADIUS_LG)
                        .placeholder(title)
                        .aria_label(title)
                        .max_h(gpui_kit::rems(28.))
                        .group(CommandGroup::new().label("Snippets").items(items.clone()))
                        .empty(|state, _, cx| {
                            let query = state.query(cx);
                            v_flex()
                                .py_8()
                                .gap_1()
                                .items_center()
                                .text_sm()
                                .child(if query.trim().is_empty() {
                                    "No snippets for this host yet".to_string()
                                } else {
                                    format!("Nothing matches “{}”", query.trim())
                                })
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child("Add snippets on the Snippets page."),
                                )
                        })
                        .on_confirm(move |index, window, cx| {
                            let Some(id) = chosen.borrow().get(index.row).copied() else {
                                return;
                            };
                            window.close_dialog(cx);
                            run(id, reach, window, cx);
                        }),
                )
            })
    });
}

pub(crate) fn snippet_row(snippet: &Snippet, relevance: Relevance) -> CommandItem {
    let name = SharedString::from(snippet.name.clone());
    let preview = SharedString::from(snippet.body.lines().next().unwrap_or_default().to_owned());
    let scope = match relevance {
        Relevance::Host => Some("This host"),
        Relevance::Group => Some("This group"),
        Relevance::Global | Relevance::Other => None,
    };
    let mut keywords = snippet.tags.clone();
    keywords.push(snippet.body.clone());
    CommandItem::new()
        .label(name.clone())
        .keywords(keywords)
        .child(move |_, cx| {
            let muted = cx.theme().muted_foreground;
            h_flex()
                .w_full()
                .gap_2()
                .child(
                    Icon::new(gpui_kit::assets::IconName::SquareTerminal)
                        .small()
                        .text_color(muted),
                )
                .child(
                    div()
                        .flex_none()
                        .text_sm()
                        .font_medium()
                        .child(name.clone()),
                )
                .when_some(scope, |this, scope| {
                    this.child(div().flex_none().text_xs().text_color(muted).child(scope))
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_xs()
                        .text_color(muted)
                        .font_family(cx.theme().mono_font_family.clone())
                        .truncate()
                        .child(preview.clone()),
                )
        })
}

/// Runs snippet `id`: asks for its values and confirmations, then types it.
pub(crate) fn run(id: SnippetId, reach: Reach, window: &mut Window, cx: &mut App) {
    let Some(snippet) = SnippetStore::global(cx).read(cx).snippet(id).cloned() else {
        return;
    };
    let panes = targets(reach, cx);
    if panes.is_empty() {
        notify_no_terminal(window, cx);
        return;
    }
    if placeholders(&snippet.body).is_empty() {
        confirm_and_send(snippet.body.clone(), &snippet, panes, window, cx);
    } else {
        let form = cx.new(|cx| ValuesForm::new(snippet, panes, window, cx));
        open_values_dialog(form, window, cx);
    }
}

/// Asks before anything surprising (several panes, lines that would run),
/// then types `text`.
fn confirm_and_send(
    text: String,
    snippet: &Snippet,
    panes: Vec<Entity<SessionView>>,
    window: &mut Window,
    cx: &mut App,
) {
    let run = snippet.run_immediately;
    let lines_run =
        !run && text.contains('\n') && panes.iter().any(|p| !p.read(cx).bracketed_paste());
    let many = panes.len() > 1;
    if !many && !lines_run {
        send(&text, run, &panes, window, cx);
        return;
    }
    let name = snippet.name.clone();
    let title: SharedString = if many {
        format!("Send “{name}” to {} panes?", panes.len()).into()
    } else {
        format!("Run “{name}” now?").into()
    };
    let mut description = String::new();
    if many {
        description.push_str(if run {
            "It runs in every connected pane of this tab."
        } else {
            "It’s typed at every connected pane’s prompt in this tab."
        });
    }
    if lines_run {
        if !description.is_empty() {
            description.push(' ');
        }
        description.push_str(
            "This shell doesn’t hold pasted lines, so every line but the last runs as it’s typed.",
        );
    }
    let ok: SharedString = if many {
        format!("Send to {} panes", panes.len()).into()
    } else {
        "Run".into()
    };
    let focus_back = panes[0].clone();
    window.open_alert_dialog(cx, move |alert, _, _| {
        let (text, panes, focus_back) = (text.clone(), panes.clone(), focus_back.clone());
        alert
            .title(title.clone())
            .description(SharedString::from(description.clone()))
            .confirm()
            .ok_text(ok.clone())
            .ok_variant(ButtonVariant::Primary)
            .on_ok(move |_, window, cx| {
                send(&text, run, &panes, window, cx);
                true
            })
            .on_close(move |_, window, cx| {
                // The alert gives focus back only after its exit animation.
                window.focus(&focus_back.read(cx).focus_handle(cx), cx);
            })
    });
}

fn send(text: &str, run: bool, panes: &[Entity<SessionView>], window: &mut Window, cx: &mut App) {
    for pane in panes {
        pane.update(cx, |pane, cx| pane.type_text(text, run, cx));
    }
    if let Some(first) = panes.first() {
        window.focus(&first.read(cx).focus_handle(cx), cx);
    }
}

/// The values a snippet asks for.
pub(crate) struct ValuesForm {
    snippet: Snippet,
    panes: Vec<Entity<SessionView>>,
    fields: Vec<(String, Entity<InputState>)>,
    error: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl ValuesForm {
    fn new(
        snippet: Snippet,
        panes: Vec<Entity<SessionView>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let fields: Vec<(String, Entity<InputState>)> = placeholders(&snippet.body)
            .into_iter()
            .map(|p| {
                let input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(p.name.clone())
                        .default_value(p.default)
                });
                (p.name, input)
            })
            .collect();
        let subscriptions = fields
            .iter()
            .map(|(_, input)| {
                cx.subscribe_in(input, window, |this, _, event: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        this.submit(window, cx);
                    }
                })
            })
            .collect();
        Self {
            snippet,
            panes,
            fields,
            error: None,
            _subscriptions: subscriptions,
        }
    }

    fn first_field(&self) -> Option<Entity<InputState>> {
        self.fields.first().map(|(_, input)| input.clone())
    }

    pub(crate) fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let values: Vec<(String, String)> = self
            .fields
            .iter()
            .map(|(name, input)| (name.clone(), input.read(cx).value().to_string()))
            .collect();
        let filled = fill(&self.snippet.body, |name| {
            values
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v.clone())
        });
        match filled {
            Ok(text) => {
                window.close_dialog(cx);
                confirm_and_send(text, &self.snippet, self.panes.clone(), window, cx);
            }
            Err(error) => {
                self.error = Some(error.to_string().into());
                cx.notify();
            }
        }
    }
}

impl Render for ValuesForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        v_flex()
            .gap_2()
            .children(self.fields.iter().map(|(name, input)| {
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .font_medium()
                            .text_color(muted)
                            .child(name.clone()),
                    )
                    .child(
                        Input::new(input)
                            .id(SharedString::from(format!("snippet-value-{name}")))
                            .aria_label(SharedString::from(name.clone())),
                    )
            }))
            .when_some(self.error.clone(), |this, error| {
                this.child(
                    div()
                        .id("snippet-value-error")
                        .text_xs()
                        .text_color(cx.theme().danger)
                        .child(error),
                )
            })
    }
}

fn open_values_dialog(form: Entity<ValuesForm>, window: &mut Window, cx: &mut App) {
    let name = form.read(cx).snippet.name.clone();
    let count = form.read(cx).panes.len();
    let focus_back = form.read(cx).panes[0].clone();
    let form_focus = form.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        let form = form.clone();
        let focus_back = focus_back.clone();
        dialog
            .title(SharedString::from(format!("Run “{name}”")))
            .width(px(440.))
            .child(form.clone())
            .on_close(move |_, window, cx| {
                window.focus(&focus_back.read(cx).focus_handle(cx), cx);
            })
            .footer(
                h_flex().w_full().justify_end().child(
                    Button::new("snippet-values-run")
                        .primary()
                        .label(if count > 1 {
                            SharedString::from(format!("Continue ({count} panes)"))
                        } else {
                            "Continue".into()
                        })
                        .on_click(move |_, window, cx| {
                            form.update(cx, |form, cx| form.submit(window, cx))
                        }),
                ),
            )
    });
    window.defer(cx, move |window, cx| {
        if let Some(input) = form_focus.read(cx).first_field() {
            input.update(cx, |state, cx| state.focus(window, cx));
        }
    });
}
