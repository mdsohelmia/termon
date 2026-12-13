//! Snippets → Library: ready-made packs (Docker, Kubernetes, systemd…)
//! added with one click as ordinary, editable snippets.

use std::collections::HashSet;

use gpui_kit::TestSupportExt as _;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
    WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    notification::Notification,
    v_flex,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, DefiniteLength, Entity, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, Styled as _, Window, div, rems,
};
use termon_core::{LIBRARY, SnippetPack};

use super::store::SnippetStore;
use crate::theme::components::card;

/// The packs, each with an Add button.
pub(crate) struct LibraryView {
    /// Packs being added.
    adding: HashSet<&'static str>,
}

impl LibraryView {
    fn add(&mut self, pack: &'static SnippetPack, window: &mut Window, cx: &mut Context<Self>) {
        self.adding.insert(pack.id);
        cx.notify();
        let task = SnippetStore::global(cx).update(cx, |store, cx| store.add_pack(pack, cx));
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.adding.remove(pack.id);
                let note = match result {
                    Ok(added) if added.skipped == 0 => Notification::success(format!(
                        "Added {} {} snippets.",
                        added.added, pack.name
                    )),
                    Ok(added) => Notification::success(format!(
                        "Added {} {} snippets; {} you already had were left as they are.",
                        added.added, pack.name, added.skipped
                    )),
                    Err(error) => {
                        Notification::error(format!("Couldn’t add {}. {error}", pack.name))
                    }
                };
                window.push_notification(note, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn pack_card(
        &self,
        pack: &'static SnippetPack,
        missing: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let adding = self.adding.contains(pack.id);
        let preview = pack
            .snippets
            .iter()
            .take(3)
            .map(|s| s.name.split_once(": ").map_or(s.name, |(_, what)| what))
            .collect::<Vec<_>>()
            .join(" · ");
        let button = Button::new(SharedString::from(format!("library-add-{}", pack.id)))
            .small()
            .loading(adding)
            .disabled(adding || missing == 0);
        let button = if missing == 0 {
            button.ghost().icon(IconName::Check).label("Added")
        } else if missing == pack.snippets.len() {
            button.primary().label(format!("Add {missing}"))
        } else {
            button.label(format!("Add {missing} more"))
        };
        card(cx)
            .child(
                h_flex()
                    .justify_between()
                    .items_start()
                    .gap_4()
                    .child(
                        v_flex()
                            .min_w_0()
                            .gap_1()
                            .child(div().font_medium().child(pack.name))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(theme.muted_foreground)
                                    .child(pack.description),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(format!(
                                        "{} snippets · {preview}…",
                                        pack.snippets.len()
                                    )),
                            ),
                    )
                    .child(button.on_click(cx.listener(move |this, _, window, cx| {
                        this.add(pack, window, cx);
                    }))),
            )
            .test_support()
            .into_any_element()
    }
}

impl Render for LibraryView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let store = SnippetStore::global(cx);
        let missing: Vec<usize> = LIBRARY
            .iter()
            .map(|pack| store.read(cx).missing(pack))
            .collect();
        let muted = cx.theme().muted_foreground;
        v_flex()
            .id("snippet-library")
            .gap_3()
            .child(div().text_sm().text_color(muted).child(
                "Ready-made commands for everyday server work. Added snippets are \
                     yours to edit; they’re typed at the prompt for you to check, never \
                     run on their own.",
            ))
            .children({
                let mut cards = Vec::with_capacity(LIBRARY.len());
                for (pack, missing) in LIBRARY.iter().zip(missing) {
                    cards.push(self.pack_card(pack, missing, cx));
                }
                cards
            })
    }
}

/// Opens the library beside the Snippets page.
pub(crate) fn open_library_sheet(window: &mut Window, cx: &mut App) {
    let view: Entity<LibraryView> = cx.new(|cx| {
        cx.observe(&SnippetStore::global(cx), |_, _, cx| cx.notify())
            .detach();
        LibraryView {
            adding: HashSet::new(),
        }
    });
    window.open_sheet(cx, move |sheet, _, _| {
        sheet
            .title(
                h_flex()
                    .gap_2()
                    .font_medium()
                    .child(Icon::new(IconName::BookOpen).small())
                    .child("Snippet library"),
            )
            .size(DefiniteLength::Absolute(rems(34.).into()))
            .child(view.clone())
    });
}
