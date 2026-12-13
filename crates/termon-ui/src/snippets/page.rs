use gpui_kit::TestSupportExt as _;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    empty::{
        Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyMediaVariant,
        EmptyTitle,
    },
    h_flex,
    input::{Input, InputEvent, InputState},
    menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem},
    scroll::ScrollableElement as _,
    tag::Tag,
    v_flex,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, ElementId, Entity, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window, div, prelude::FluentBuilder as _,
};
use termon_core::{Snippet, SnippetId, placeholders};

use super::{confirm_delete_snippet, open_library_sheet, open_snippet_sheet, store::SnippetStore};
use crate::feedback::load_state_view;
use crate::hosts::HostStore;
use crate::theme::colors::colors;
use crate::theme::tokens::{RADIUS_CARD, RADIUS_CONTROL};

pub(crate) fn snippet_element_id(prefix: &str, id: SnippetId) -> ElementId {
    SharedString::from(format!("{prefix}-{id}")).into()
}

/// The snippet library.
pub(crate) struct SnippetsPage {
    store: Entity<SnippetStore>,
    search: Entity<InputState>,
    query: String,
    _subscriptions: Vec<Subscription>,
}

impl SnippetsPage {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let store = SnippetStore::global(cx);
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Search snippets by name, command or tag")
        });
        let subscriptions = vec![
            cx.observe(&store, |_, _, cx| cx.notify()),
            // Scope labels name hosts and groups.
            cx.observe(&HostStore::global(cx), |_, _, cx| cx.notify()),
            cx.subscribe(
                &search,
                |this: &mut Self, search, event: &InputEvent, cx| {
                    if let InputEvent::Change = event {
                        this.query = search.read(cx).value().to_string();
                        cx.notify();
                    }
                },
            ),
        ];
        Self {
            store,
            search,
            query: String::new(),
            _subscriptions: subscriptions,
        }
    }

    pub(crate) fn search_input(&self) -> &Entity<InputState> {
        &self.search
    }

    fn matches(&self, snippet: &Snippet) -> bool {
        let query = self.query.trim().to_lowercase();
        query.is_empty()
            || snippet.name.to_lowercase().contains(&query)
            || snippet.body.to_lowercase().contains(&query)
            || snippet
                .tags
                .iter()
                .any(|t| t.to_lowercase().contains(&query))
    }

    /// "All hosts", or the hosts and groups it's for.
    fn scope_label(snippet: &Snippet, cx: &App) -> String {
        if snippet.is_global() {
            return "All hosts".into();
        }
        let hosts = HostStore::global(cx);
        let hosts = hosts.read(cx);
        let mut names: Vec<String> = snippet
            .groups
            .iter()
            .filter_map(|id| hosts.group(*id).map(|g| format!("{} (group)", g.name)))
            .collect();
        names.extend(
            snippet
                .hosts
                .iter()
                .filter_map(|id| hosts.host(*id).map(|h| h.name.clone())),
        );
        match names.len() {
            0 => "All hosts".into(),
            1..=2 => names.join(", "),
            n => format!("{}, {} and {} more", names[0], names[1], n - 2),
        }
    }

    fn render_toolbar(&self) -> impl IntoElement {
        h_flex()
            .px_6()
            .py_3()
            .gap_2()
            .child(
                div().flex_1().child(
                    Input::new(&self.search)
                        .id("snippet-search")
                        .prefix(Icon::new(IconName::Search).small())
                        .cleanable(true)
                        .aria_label("Search snippets"),
                ),
            )
            .child(
                Button::new("snippet-library")
                    .icon(IconName::BookOpen)
                    .label("Library")
                    .on_click(|_, window, cx| open_library_sheet(window, cx)),
            )
            .child(
                Button::new("new-snippet")
                    .icon(IconName::Plus)
                    .label("New snippet")
                    .on_click(|_, window, cx| {
                        open_snippet_sheet(None, None, window, cx);
                    }),
            )
    }

    fn snippet_row(&self, snippet: &Snippet, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let border = colors(cx).border;
        let (hover, muted) = (theme.secondary, theme.muted_foreground);
        let id = snippet.id;
        let menu = move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
            menu.item(
                PopupMenuItem::new("Edit snippet…")
                    .icon(IconName::Settings)
                    .on_click(move |_, window, cx| {
                        open_snippet_sheet(Some(id), None, window, cx);
                    }),
            )
            .separator()
            .item(
                PopupMenuItem::new("Delete snippet…")
                    .icon(IconName::Delete)
                    .danger()
                    .on_click(move |_, window, cx| confirm_delete_snippet(id, window, cx)),
            )
        };
        let asks = placeholders(&snippet.body).len();
        let lines = snippet.body.lines().count();
        let preview = snippet.body.lines().next().unwrap_or_default().to_owned();
        let row = h_flex()
            .id(snippet_element_id("snippet-row", id))
            .group("snippet-row")
            .gap_3()
            .px_3()
            .py_2p5()
            .rounded(RADIUS_CARD)
            .border_1()
            .border_color(border)
            .hover(move |style| style.bg(hover))
            .on_click(move |event, window, cx| {
                if event.click_count() >= 2 {
                    open_snippet_sheet(Some(id), None, window, cx);
                }
            })
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size_9()
                    .rounded(RADIUS_CONTROL)
                    .bg(theme.accent)
                    .text_color(muted)
                    .child(Icon::new(gpui_kit::assets::IconName::SquareTerminal)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                div()
                                    .text_sm()
                                    .font_medium()
                                    .truncate()
                                    .child(snippet.name.clone()),
                            )
                            .when(snippet.run_immediately, |this| {
                                this.child(Tag::secondary().small().child("Runs"))
                            })
                            .when(asks > 0, |this| {
                                this.child(Tag::secondary().small().child(match asks {
                                    1 => "1 value".to_string(),
                                    n => format!("{n} values"),
                                }))
                            })
                            .children(
                                snippet
                                    .tags
                                    .iter()
                                    .map(|t| Tag::secondary().outline().small().child(t.clone())),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .font_family(theme.mono_font_family.clone())
                            .truncate()
                            .child(if lines > 1 {
                                format!("{preview}  (+{} lines)", lines - 1)
                            } else {
                                preview
                            }),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .max_w(gpui_kit::rems(14.))
                    .truncate()
                    .text_xs()
                    .text_color(muted)
                    .child(Self::scope_label(snippet, cx)),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_1()
                    .opacity(0.)
                    .group_hover("snippet-row", |style| style.opacity(1.))
                    .child(
                        Button::new(snippet_element_id("snippet-edit", id))
                            .ghost()
                            .small()
                            .icon(gpui_kit::assets::IconName::SquarePen)
                            .tooltip("Edit snippet")
                            .on_click(move |_, window, cx| {
                                open_snippet_sheet(Some(id), None, window, cx);
                            }),
                    )
                    .child(
                        Button::new(snippet_element_id("snippet-more", id))
                            .ghost()
                            .small()
                            .icon(IconName::Ellipsis)
                            .tooltip("More actions")
                            .dropdown_menu(menu),
                    ),
            )
            .test_support();
        div().child(row).context_menu(menu).into_any_element()
    }

    /// Empties the search box and shows everything again.
    fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.query.clear();
        cx.notify();
    }

    fn clear_search_button(page: gpui_kit::WeakEntity<Self>) -> Button {
        Button::new("empty-clear-search")
            .outline()
            .icon(IconName::Close)
            .label("Clear search")
            .on_click(move |_, window, cx| {
                let _ = page.update(cx, |page, cx| page.clear_search(window, cx));
            })
    }

    fn render_empty(&self, searching: bool, page: gpui_kit::WeakEntity<Self>) -> AnyElement {
        let hint = if cfg!(target_os = "macos") {
            "⌘⇧S"
        } else {
            "Ctrl+Shift+S"
        };
        let (title, description) = if searching {
            (
                "No matching snippets",
                format!("Nothing matches “{}”.", self.query.trim()),
            )
        } else {
            (
                "No snippets yet",
                format!(
                    "Save commands you type often, with {{{{placeholders}}}} for the parts that \
                     change. In a terminal, press {hint} to run one."
                ),
            )
        };
        Empty::new()
            .py_12()
            .header(
                EmptyHeader::new()
                    .media(
                        EmptyMedia::new()
                            .with_variant(EmptyMediaVariant::Icon)
                            .child(Icon::new(gpui_kit::assets::IconName::SquareTerminal)),
                    )
                    .title(EmptyTitle::new().child(title))
                    .description(EmptyDescription::new().child(description)),
            )
            .when(searching, |this| {
                this.content(EmptyContent::new().child(Self::clear_search_button(page)))
            })
            .when(!searching, |this| {
                this.content(
                    EmptyContent::new().child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("empty-library")
                                    .primary()
                                    .icon(IconName::BookOpen)
                                    .label("Browse the library")
                                    .on_click(|_, window, cx| open_library_sheet(window, cx)),
                            )
                            .child(
                                Button::new("empty-new-snippet")
                                    .icon(IconName::Plus)
                                    .label("New snippet")
                                    .on_click(|_, window, cx| {
                                        open_snippet_sheet(None, None, window, cx);
                                    }),
                            ),
                    ),
                )
            })
            .into_any_element()
    }
}

impl Render for SnippetsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = cx.entity().downgrade();
        let store = self.store.read(cx);
        let body: AnyElement = if let Some(view) = load_state_view(store.state(), "snippets", cx) {
            view
        } else {
            let snippets: Vec<Snippet> = store
                .snippets()
                .iter()
                .filter(|s| self.matches(s))
                .cloned()
                .collect();
            if snippets.is_empty() {
                self.render_empty(!self.query.trim().is_empty(), page)
            } else {
                let count = snippets.len();
                v_flex()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .font_medium()
                            .text_color(cx.theme().muted_foreground)
                            .child(format!("SNIPPETS · {count}")),
                    )
                    .children(snippets.iter().map(|s| self.snippet_row(s, cx)))
                    .into_any_element()
            }
        };
        v_flex()
            .id("snippets-page")
            .test_support()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .child(self.render_toolbar())
            .child(
                div()
                    .id("snippets-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(
                        // A readable column, centred in the page.
                        div()
                            .id("snippets-column")
                            .test_support()
                            .w_full()
                            .max_w(gpui_kit::rems(56.))
                            .mx_auto()
                            .px_6()
                            .py_4()
                            .child(body),
                    ),
            )
    }
}
