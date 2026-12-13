//! The terminal's find bar.

use gpui_kit::TestSupportExt as _;
use gpui_kit::component::{
    Disableable as _, Icon, Sizable as _,
    button::{Button, ButtonVariants as _},
    input::{InputEvent, InputState},
};
use gpui_kit::{
    AnyElement, AppContext as _, Context, InteractiveElement as _, IntoElement, KeyDownEvent,
    ParentElement as _, Styled as _, Window, div, prelude::FluentBuilder as _, px,
};

use super::SessionView;
use crate::sessions::Find;

impl SessionView {
    pub(super) fn open_find(&mut self, _: &Find, window: &mut Window, cx: &mut Context<Self>) {
        let input = match &self.find {
            Some(input) => input.clone(),
            None => {
                let input = cx.new(|cx| InputState::new(window, cx).placeholder("Find"));
                self._subscriptions.push(cx.subscribe_in(
                    &input,
                    window,
                    |this, input, event: &InputEvent, _, cx| match event {
                        // Typing searches again from the newest output.
                        InputEvent::Change => {
                            let query = input.read(cx).value().to_string();
                            this.find_step(&query, true, cx);
                        }
                        InputEvent::PressEnter { shift, .. } => {
                            let query = input.read(cx).value().to_string();
                            this.find_step(&query, !shift, cx);
                        }
                        _ => {}
                    },
                ));
                self.find = Some(input.clone());
                input
            }
        };
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        cx.notify();
    }

    /// Enter: the next older match; Shift+Enter: the next newer one.
    fn find_step(&mut self, query: &str, older: bool, cx: &mut Context<Self>) {
        let found = self.terminal.find(query, older);
        self.find_missed = !query.is_empty() && !found;
        cx.notify();
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find = None;
        self.find_missed = false;
        self.terminal.end_find();
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(super) fn render_find(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let input = self.find.as_ref()?;
        let c = crate::theme::colors::colors(cx);
        let query_empty = input.read(cx).value().is_empty();
        let step =
            |id: &'static str, icon: gpui_kit::assets::IconName, older: bool, tip: &'static str| {
                let input = input.clone();
                Button::new(id)
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(icon))
                    .tooltip(tip)
                    .disabled(query_empty)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let query = input.read(cx).value().to_string();
                        this.find_step(&query, older, cx);
                    }))
            };
        Some(
            crate::theme::components::menu_surface(cx)
                .id("find-bar")
                .test_support()
                .absolute()
                .top(px(8.))
                .right(px(16.))
                .flex()
                .items_center()
                .gap_1()
                .p_1()
                .w(px(340.))
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        cx.stop_propagation();
                        this.close_find(window, cx);
                    }
                }))
                .child(
                    div().flex_1().min_w_0().child(
                        crate::theme::components::text_input(input, cx)
                            .small()
                            .prefix(
                                Icon::new(gpui_kit::assets::IconName::Search).text_color(c.muted),
                            ),
                    ),
                )
                .when(self.find_missed, |this| {
                    this.child(
                        div()
                            .id("find-missed")
                            .test_support()
                            .flex_none()
                            .text_size(crate::theme::tokens::TEXT_MICRO)
                            .text_color(c.muted)
                            .child("No matches"),
                    )
                })
                .child(step(
                    "find-older",
                    gpui_kit::assets::IconName::ChevronUp,
                    true,
                    "Older match (Enter)",
                ))
                .child(step(
                    "find-newer",
                    gpui_kit::assets::IconName::ChevronDown,
                    false,
                    "Newer match (Shift+Enter)",
                ))
                .child(
                    Button::new("find-close")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(gpui_kit::assets::IconName::X))
                        .tooltip("Close (Esc)")
                        .on_click(cx.listener(|this, _, window, cx| this.close_find(window, cx))),
                )
                .into_any_element(),
        )
    }
}
