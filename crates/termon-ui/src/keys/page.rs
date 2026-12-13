use gpui_kit::TestSupportExt as _;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _, DropdownButton},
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
    AnyElement, AppContext as _, Context, ElementId, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _,
};
use termon_keys::{KeyId, SshKey};

use super::{
    confirm_delete_key, copy_public_key, hosts_using, open_generate_dialog, open_import_sheet,
    store::KeyStore,
};
use crate::feedback::load_state_view;
use crate::hosts::HostStore;
use crate::theme::colors::colors;
use crate::theme::tokens::{RADIUS_CARD, RADIUS_CONTROL};

pub(crate) fn key_element_id(prefix: &str, id: KeyId) -> ElementId {
    SharedString::from(format!("{prefix}-{id}")).into()
}

/// The key library: every saved SSH key, ready to reuse on any host.
pub(crate) struct KeysPage {
    store: Entity<KeyStore>,
    search: Entity<InputState>,
    query: String,
    _subscriptions: Vec<Subscription>,
}

impl KeysPage {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let store = KeyStore::global(cx);
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Search keys by name, type or fingerprint")
        });
        let subscriptions = vec![
            cx.observe(&store, |_, _, cx| cx.notify()),
            // Host counts per key change as hosts are edited.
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

    fn matches(&self, key: &SshKey) -> bool {
        let query = self.query.trim().to_lowercase();
        query.is_empty()
            || key.name.to_lowercase().contains(&query)
            || key.fingerprint.to_lowercase().contains(&query)
            || key.algorithm.to_lowercase().contains(&query)
    }

    fn render_toolbar(&self) -> impl IntoElement {
        h_flex()
            .px_6()
            .py_3()
            .gap_2()
            .child(
                div().flex_1().child(
                    Input::new(&self.search)
                        .id("key-search")
                        .prefix(Icon::new(IconName::Search).small())
                        .cleanable(true)
                        .aria_label("Search keys"),
                ),
            )
            .child(
                DropdownButton::new("import-key-menu")
                    .button(
                        Button::new("import-key")
                            .icon(IconName::Plus)
                            .label("Import key…")
                            .on_click(|_, window, cx| open_import_sheet(window, cx)),
                    )
                    .dropdown_menu_with_anchor(
                        gpui_kit::Anchor::TopRight,
                        |menu: PopupMenu, _, _| {
                            menu.item(
                                PopupMenuItem::new("Generate Ed25519 key…")
                                    .icon(gpui_kit::assets::IconName::KeyRound)
                                    .on_click(|_, window, cx| open_generate_dialog(window, cx)),
                            )
                        },
                    ),
            )
    }

    fn key_row(&self, key: &SshKey, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let border = colors(cx).border;
        let (hover, muted) = (theme.secondary, theme.muted_foreground);
        let id = key.id;
        let used = hosts_using(id, cx);
        let menu = move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
            menu.item(
                PopupMenuItem::new("Copy public key")
                    .icon(IconName::Copy)
                    .on_click(move |_, window, cx| copy_public_key(id, window, cx)),
            )
            .separator()
            .item(
                PopupMenuItem::new("Delete key…")
                    .icon(IconName::Delete)
                    .danger()
                    .on_click(move |_, window, cx| confirm_delete_key(id, window, cx)),
            )
        };
        let row = h_flex()
            .id(key_element_id("key-row", id))
            .group("key-row")
            .gap_3()
            .px_3()
            .py_2p5()
            .rounded(RADIUS_CARD)
            .border_1()
            .border_color(border)
            .hover(move |style| style.bg(hover))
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
                    .child(Icon::new(gpui_kit::assets::IconName::KeyRound)),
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
                                    .child(key.name.clone()),
                            )
                            .child(Tag::secondary().small().child(key.algorithm_label()))
                            .when(key.encrypted, |this| {
                                this.child(Tag::secondary().small().child(
                                    if key.passphrase_saved {
                                        "Passphrase saved"
                                    } else {
                                        "Passphrase"
                                    },
                                ))
                            }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .font_family(theme.mono_font_family.clone())
                            .truncate()
                            .child(key.fingerprint.clone()),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(muted)
                    .child(match used {
                        0 => "Not used".to_string(),
                        1 => "1 host".to_string(),
                        n => format!("{n} hosts"),
                    }),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_1()
                    .opacity(0.)
                    .group_hover("key-row", |style| style.opacity(1.))
                    .child(
                        Button::new(key_element_id("key-copy", id))
                            .ghost()
                            .small()
                            .icon(IconName::Copy)
                            .tooltip("Copy public key")
                            .on_click(move |_, window, cx| copy_public_key(id, window, cx)),
                    )
                    .child(
                        Button::new(key_element_id("key-more", id))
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
        let (title, description) = if searching {
            (
                "No matching keys",
                format!("Nothing matches “{}”.", self.query.trim()),
            )
        } else {
            (
                "No keys yet",
                "Import an OpenSSH key or generate a new one, then pick it on any host. \
                 Private keys are kept in your system keychain."
                    .to_string(),
            )
        };
        Empty::new()
            .py_12()
            .header(
                EmptyHeader::new()
                    .media(
                        EmptyMedia::new()
                            .with_variant(EmptyMediaVariant::Icon)
                            .child(Icon::new(gpui_kit::assets::IconName::KeyRound)),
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
                                Button::new("empty-import-key")
                                    .primary()
                                    .icon(IconName::Plus)
                                    .label("Import key…")
                                    .on_click(|_, window, cx| open_import_sheet(window, cx)),
                            )
                            .child(
                                Button::new("empty-generate-key")
                                    .outline()
                                    .icon(gpui_kit::assets::IconName::KeyRound)
                                    .label("Generate key…")
                                    .on_click(|_, window, cx| open_generate_dialog(window, cx)),
                            ),
                    ),
                )
            })
            .into_any_element()
    }
}

impl Render for KeysPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = cx.entity().downgrade();
        let store = self.store.read(cx);
        let body: AnyElement = if let Some(view) = load_state_view(store.state(), "keys", cx) {
            view
        } else {
            let keys: Vec<SshKey> = store
                .keys()
                .iter()
                .filter(|key| self.matches(key))
                .cloned()
                .collect();
            if keys.is_empty() {
                self.render_empty(!self.query.trim().is_empty(), page)
            } else {
                let count = keys.len();
                v_flex()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .font_medium()
                            .text_color(cx.theme().muted_foreground)
                            .child(format!("KEYS · {count}")),
                    )
                    .children(keys.iter().map(|key| self.key_row(key, cx)))
                    .into_any_element()
            }
        };
        v_flex()
            .id("keys-page")
            .test_support()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .child(self.render_toolbar())
            .child(
                div()
                    .id("keys-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(
                        // A readable column, centred in the page.
                        div()
                            .id("keys-column")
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
