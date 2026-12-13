//! What covers or edges the terminal while it isn't simply running: the
//! connection card (progress, host key, sign-in questions, failure) and the
//! reconnecting and ended bars.

use std::time::Instant;

use gpui_kit::TestSupportExt as _;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::Input,
    spinner::Spinner,
    v_flex,
};
use gpui_kit::{
    AnyElement, App, Context, InteractiveElement as _, IntoElement, KeyDownEvent,
    ParentElement as _, Styled as _, Window, div, prelude::FluentBuilder as _, px,
};
use termon_core::{SecretRequest, SessionFailure, SshError, Stage};

use super::{Phase, SessionView};

impl SessionView {
    fn card(&self, cx: &App) -> gpui_kit::Div {
        let theme = cx.theme();
        v_flex()
            .w(px(440.))
            .max_w_full()
            .gap_4()
            .p_6()
            .rounded(crate::theme::tokens::RADIUS_POPOVER)
            // Floating over the terminal: the shadow lifts it, the edge is
            // the faintest hairline.
            .border_1()
            .border_color(crate::theme::colors::colors(cx).divider)
            .bg(theme.background)
            .shadow_lg()
            .child(
                h_flex()
                    .gap_3()
                    .child(crate::os::host_tile(self.os, false, true, cx))
                    .child(
                        v_flex()
                            .min_w_0()
                            .child(div().font_medium().child(self.name.clone()))
                            .child(
                                div()
                                    .text_xs()
                                    .font_family(theme.mono_font_family.clone())
                                    .text_color(theme.muted_foreground)
                                    .child(self.target_label()),
                            ),
                    ),
            )
    }

    fn target_label(&self) -> String {
        let (host, port) = &self.address;
        if *port == 22 {
            host.clone()
        } else {
            format!("{host}:{port}")
        }
    }

    pub(super) fn render_overlay(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;
        let mono = theme.mono_font_family.clone();
        let card = match &self.phase {
            Phase::Idle | Phase::Running | Phase::Reconnecting { .. } | Phase::Closed { .. } => {
                return None;
            }
            Phase::Connecting(stage) => self
                .card(cx)
                .child(
                    h_flex()
                        .gap_2()
                        .text_sm()
                        .text_color(muted)
                        .child(Spinner::new().small())
                        .child(stage_label(*stage)),
                )
                .child(
                    h_flex().justify_end().child(
                        Button::new("session-cancel")
                            .outline()
                            .small()
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                    ),
                ),
            Phase::TrustKey { key, .. } => {
                // `SHA256:abc…` shows its algorithm on the label line, so the
                // digest itself fits on one line.
                let hash = key.fingerprint.split_once(':');
                self.card(cx)
                    .child(
                        v_flex()
                            .gap_2()
                            .child(div().font_medium().child("Is this the right server?"))
                            .child(div().text_sm().text_color(muted).child(
                                "This is the first connection to this address, so its identity \
                             can’t be checked automatically. Compare the fingerprint with the \
                             one your server administrator gave you.",
                            )),
                    )
                    .child(
                        v_flex()
                            .gap_1()
                            .p_3()
                            .rounded(crate::theme::tokens::RADIUS_CONTROL)
                            .bg(theme.muted)
                            .child(div().text_xs().text_color(muted).child(match &hash {
                                Some((alg, _)) => format!("{} · {alg}", key.algorithm),
                                None => key.algorithm.clone(),
                            }))
                            .child(
                                div()
                                    .id("session-fingerprint")
                                    .test_support()
                                    .text_sm()
                                    .font_family(mono)
                                    .child(match &hash {
                                        Some((_, digest)) => digest.to_string(),
                                        None => key.fingerprint.clone(),
                                    }),
                            ),
                    )
                    .child(
                        h_flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("session-reject")
                                    .outline()
                                    .small()
                                    .label("Cancel")
                                    .track_focus(&self.prompt_focus)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.answer_host_key(false, window, cx)
                                    })),
                            )
                            .child(
                                Button::new("session-trust")
                                    .primary()
                                    .small()
                                    .label("Trust and connect")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.answer_host_key(true, window, cx)
                                    })),
                            ),
                    )
            }
            Phase::Secret { request, input, .. } => {
                let (title, label) = match request {
                    SecretRequest::Password { user, retry, .. } => {
                        if *retry {
                            (
                                "Wrong password. Try again.".to_owned(),
                                format!("Password for {user}"),
                            )
                        } else {
                            (format!("Sign in as {user}"), "Password".to_owned())
                        }
                    }
                    SecretRequest::Passphrase { key_name, retry } => (
                        if *retry {
                            "Wrong passphrase. Try again."
                        } else {
                            "Key passphrase"
                        }
                        .to_owned(),
                        format!("Passphrase for “{key_name}”"),
                    ),
                };
                self.card(cx)
                    .child(div().font_medium().child(title))
                    .child(
                        v_flex()
                            .gap_1()
                            .child(div().text_sm().text_color(muted).child(label))
                            .child(Input::new(input).id("session-secret").mask_toggle()),
                    )
                    .child(self.prompt_buttons(cx))
            }
            Phase::Challenge {
                name,
                instructions,
                fields,
                ..
            } => {
                let mut card = self
                    .card(cx)
                    .child(div().font_medium().child(if name.is_empty() {
                        "The server asks:".to_owned()
                    } else {
                        name.clone()
                    }));
                if !instructions.is_empty() {
                    card = card.child(
                        div()
                            .text_sm()
                            .text_color(muted)
                            .child(instructions.clone()),
                    );
                }
                for (i, (field, input)) in fields.iter().enumerate() {
                    card = card.child(
                        v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(muted)
                                    .child(field.label.trim().to_owned()),
                            )
                            .child(Input::new(input).id(("session-challenge", i))),
                    );
                }
                card.child(self.prompt_buttons(cx))
            }
            Phase::Failed(failure) => self.render_failure(failure, window, cx),
        };
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme.background.opacity(0.72))
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        cx.stop_propagation();
                        if matches!(this.phase, Phase::TrustKey { .. }) {
                            this.answer_host_key(false, window, cx);
                        } else {
                            this.cancel_prompt(cx);
                        }
                    }
                }))
                .child(card)
                .into_any_element(),
        )
    }

    fn prompt_buttons(&self, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .justify_end()
            .gap_2()
            .child(
                Button::new("session-prompt-cancel")
                    .outline()
                    .small()
                    .label("Cancel")
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_prompt(cx))),
            )
            .child(
                Button::new("session-prompt-submit")
                    .primary()
                    .small()
                    .label("Continue")
                    .on_click(cx.listener(|this, _, window, cx| this.submit_prompt(window, cx))),
            )
    }

    fn render_failure(
        &self,
        failure: &SessionFailure,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let theme = cx.theme();
        let (muted, danger, mono) = (
            theme.muted_foreground,
            theme.danger,
            theme.mono_font_family.clone(),
        );
        let mismatch = matches!(
            failure,
            SessionFailure::Ssh(SshError::HostKeyMismatch { .. })
        );
        let title = match failure {
            SessionFailure::Ssh(SshError::HostKeyMismatch { .. }) => "The host key has changed",
            SessionFailure::Ssh(SshError::HostKeyRejected) => "Host key not trusted",
            SessionFailure::Ssh(SshError::AuthFailed { .. }) => "Couldn’t sign in",
            SessionFailure::Ssh(SshError::Cancelled) => "Connection cancelled",
            _ => "Couldn’t connect",
        };
        let mut card = self.card(cx).child(
            h_flex()
                .gap_2()
                .text_color(if mismatch { danger } else { theme.foreground })
                .child(Icon::new(gpui_kit::assets::IconName::TriangleAlert).small())
                .child(div().font_medium().child(title)),
        );
        if let SessionFailure::Ssh(SshError::HostKeyMismatch { expected, actual }) = failure {
            card = card
                .child(div().text_sm().text_color(muted).child(
                    "The server presented a different key than the one you trusted. This \
                     happens when a server is reinstalled, but it can also mean someone is \
                     intercepting the connection. Termon won’t connect until the saved key \
                     is removed.",
                ))
                .child(
                    v_flex()
                        .gap_1()
                        .text_xs()
                        .font_family(mono)
                        .child(div().text_color(muted).child(format!("Saved  {expected}")))
                        .child(
                            div()
                                .id("session-new-fingerprint")
                                .child(format!("Now    {actual}")),
                        ),
                );
        } else {
            card = card.child(
                div()
                    .id("session-error")
                    .test_support()
                    .text_sm()
                    .text_color(muted)
                    .child(failure.to_string()),
            );
        }
        let can_retry = failure.can_retry();
        card.child(
            h_flex()
                .justify_end()
                .gap_2()
                .child(
                    Button::new("session-close")
                        .outline()
                        .small()
                        .label("Close")
                        .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                )
                .when(mismatch, |this| {
                    this.child(
                        Button::new("session-forget-key")
                            .danger()
                            .small()
                            .label("Remove saved key…")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.forget_host_key(window, cx)),
                            ),
                    )
                })
                .when(
                    can_retry
                        || matches!(
                            failure,
                            SessionFailure::Ssh(SshError::Cancelled | SshError::HostKeyRejected)
                        ),
                    |this| {
                        this.child(
                            Button::new("session-retry")
                                .primary()
                                .small()
                                .label("Try again")
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.reconnect(window, cx)),
                                ),
                        )
                    },
                ),
        )
    }

    pub(super) fn render_reconnect_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let Phase::Reconnecting {
            reason,
            attempt,
            retry_at,
            stage,
        } = &self.phase
        else {
            return None;
        };
        let theme = cx.theme();
        let lost = if reason.is_empty() {
            "Connection lost".to_owned()
        } else {
            format!("Connection lost: {reason}")
        };
        let status = match (retry_at, stage) {
            (Some(at), _) => {
                let secs = at
                    .saturating_duration_since(Instant::now())
                    .as_secs_f32()
                    .ceil();
                format!("{lost}. Retrying in {secs:.0}s (attempt {})", attempt + 1)
            }
            (None, Some(stage)) => format!("Reconnecting. {}", stage_label(*stage)),
            (None, None) => format!("{lost}. Reconnecting…"),
        };
        Some(
            h_flex()
                .id("session-reconnecting")
                .test_support()
                .flex_none()
                .justify_between()
                .gap_3()
                .px_3()
                .py_1p5()
                .bg(theme.muted)
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(
                    h_flex()
                        .gap_2()
                        .min_w_0()
                        .child(Spinner::new().small())
                        .child(div().truncate().child(status)),
                )
                .child(
                    h_flex()
                        .flex_none()
                        .gap_2()
                        .when(retry_at.is_some(), |this| {
                            this.child(
                                Button::new("session-reconnect-now")
                                    .small()
                                    .primary()
                                    .label("Reconnect now")
                                    .on_click(cx.listener(|this, _, _, cx| this.reconnect_now(cx))),
                            )
                        })
                        .child(
                            Button::new("session-reconnect-close")
                                .small()
                                .ghost()
                                .label("Close")
                                .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                        ),
                ),
        )
    }

    pub(super) fn render_ended_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let (text, action) = match self.phase {
            Phase::Idle => ("Not connected".to_owned(), "Connect"),
            Phase::Closed {
                exit_status: Some(0) | None,
            } => ("Session ended".to_owned(), "Reconnect"),
            Phase::Closed {
                exit_status: Some(code),
            } => (format!("Session ended (exit status {code})"), "Reconnect"),
            _ => return None,
        };
        let theme = cx.theme();
        Some(
            h_flex()
                .id("session-ended")
                .flex_none()
                .justify_between()
                .px_3()
                .py_1p5()
                .bg(theme.muted)
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(text)
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new(if self.is_idle() {
                                "session-connect"
                            } else {
                                "session-reconnect"
                            })
                            .small()
                            .primary()
                            .label(action)
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    if this.is_idle() {
                                        this.start(window, cx)
                                    } else {
                                        this.reconnect(window, cx)
                                    }
                                },
                            )),
                        )
                        .child(
                            Button::new("session-close-tab")
                                .small()
                                .ghost()
                                .label("Close")
                                .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                        ),
                ),
        )
    }
}

fn stage_label(stage: Stage) -> &'static str {
    match stage {
        Stage::Resolving => "Looking up the address…",
        Stage::Connecting => "Connecting…",
        Stage::Handshake => "Securing the connection…",
        Stage::Authenticating => "Signing in…",
        Stage::OpeningShell => "Starting the shell…",
    }
}
