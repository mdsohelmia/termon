use std::collections::HashMap;

use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, IndexPath, Sizable as _, StyledExt as _,
    WindowExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    select::{Select, SelectEvent, SelectItem, SelectState},
    v_flex,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, DefiniteLength, Entity, Focusable as _, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, rems,
};
use termon_core::{CoreError, PasswordChange, Secret};
use termon_hosts::{
    AuthMethod, ConnectionSettings, FieldError, GroupId, Host, HostDraft, HostField, HostId,
    HostOs, KeyId, SshTarget,
};

use super::{confirm_delete_host, store::HostStore};
use crate::keys::{KeyStore, open_generate_dialog};

/// Whether the form creates a host or edits an existing one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HostFormMode {
    /// A new host, optionally starting in a group.
    Create(Option<GroupId>),
    Edit(HostId),
}

#[derive(Debug, Clone, PartialEq)]
struct AuthChoice(AuthMethod);

impl SelectItem for AuthChoice {
    type Value = AuthMethod;

    fn title(&self) -> SharedString {
        self.0.label().into()
    }

    fn value(&self) -> &Self::Value {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq)]
struct GroupChoice {
    id: Option<GroupId>,
    name: SharedString,
}

impl SelectItem for GroupChoice {
    type Value = Option<GroupId>;

    fn title(&self) -> SharedString {
        self.name.clone()
    }

    fn value(&self) -> &Self::Value {
        &self.id
    }
}

#[derive(Debug, Clone, PartialEq)]
struct OsChoice(HostOs);

impl SelectItem for OsChoice {
    type Value = HostOs;

    fn title(&self) -> SharedString {
        match self.0 {
            // Reads as the field's name while nothing is chosen.
            HostOs::Unknown => "Operating system".into(),
            os => os.label().into(),
        }
    }

    fn value(&self) -> &Self::Value {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq)]
struct KeyChoice {
    id: Option<KeyId>,
    name: SharedString,
}

impl SelectItem for KeyChoice {
    type Value = Option<KeyId>;

    fn title(&self) -> SharedString {
        self.name.clone()
    }

    fn value(&self) -> &Self::Value {
        &self.id
    }
}

fn key_choices(cx: &App) -> Vec<KeyChoice> {
    let mut choices = vec![KeyChoice {
        id: None,
        name: "Choose a key".into(),
    }];
    choices.extend(
        KeyStore::global(cx)
            .read(cx)
            .keys()
            .iter()
            .map(|key| KeyChoice {
                id: Some(key.id),
                name: format!("{} · {}", key.name, key.algorithm_label()).into(),
            }),
    );
    choices
}

/// The add/edit host form, rendered inside the right-side sheet.
pub(crate) struct HostForm {
    mode: HostFormMode,
    store: Entity<HostStore>,
    name: Entity<InputState>,
    hostname: Entity<InputState>,
    port: Entity<InputState>,
    username: Entity<InputState>,
    auth: Entity<SelectState<Vec<AuthChoice>>>,
    password: Entity<InputState>,
    /// A password is already in the keychain for this host.
    password_saved: bool,
    /// The user asked to forget the saved password on save.
    forget_password: bool,
    key: Entity<SelectState<Vec<KeyChoice>>>,
    os: Entity<SelectState<Vec<OsChoice>>>,
    group: Entity<SelectState<Vec<GroupChoice>>>,
    tags: Entity<InputState>,
    notes: Entity<TextareaState>,
    favorite: bool,
    forward_agent: bool,
    /// The edited host's timeouts (no controls for them yet), kept on save.
    connection: ConnectionSettings,
    errors: HashMap<HostField, SharedString>,
    submit_error: Option<SharedString>,
    saving: bool,
    _subscriptions: Vec<Subscription>,
}

impl HostForm {
    fn new(
        mode: HostFormMode,
        prefill: Option<SshTarget>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let store = HostStore::global(cx);
        let existing: Option<Host> = match mode {
            HostFormMode::Create(_) => None,
            HostFormMode::Edit(id) => store.read(cx).host(id).cloned(),
        };
        let value = |f: fn(&Host) -> String| existing.as_ref().map(f).unwrap_or_default();

        let text =
            |placeholder: &str, value: String, window: &mut Window, cx: &mut Context<Self>| {
                let placeholder = SharedString::from(placeholder.to_string());
                cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(placeholder)
                        .default_value(value)
                })
            };
        let name = text("Label", value(|h| h.name.clone()), window, cx);
        let hostname = text(
            "IP or hostname",
            prefill
                .as_ref()
                .map(|t| t.hostname.clone())
                .unwrap_or_else(|| value(|h| h.hostname.clone())),
            window,
            cx,
        );
        let port = text(
            "22",
            existing
                .as_ref()
                .filter(|h| h.port != 22)
                .map(|h| h.port.to_string())
                .or_else(|| {
                    prefill
                        .as_ref()
                        .and_then(|t| t.port)
                        .filter(|p| *p != 22)
                        .map(|p| p.to_string())
                })
                .unwrap_or_default(),
            window,
            cx,
        );
        let username = text(
            "Username (your local account if empty)",
            prefill
                .as_ref()
                .and_then(|t| t.username.clone())
                .unwrap_or_else(|| value(|h| h.username.clone())),
            window,
            cx,
        );
        let tags = text(
            "Tags, e.g. prod, web",
            value(|h| h.tags.join(", ")),
            window,
            cx,
        );
        let notes_value = value(|h| h.notes.clone());
        let notes = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("Anything worth remembering about this host")
                .default_value(notes_value)
        });

        let auth_method = existing.as_ref().map(|h| h.auth_method).unwrap_or_default();
        let auth_choices: Vec<AuthChoice> = AuthMethod::ALL.into_iter().map(AuthChoice).collect();
        let auth_index = AuthMethod::ALL
            .iter()
            .position(|m| *m == auth_method)
            .unwrap_or(0);
        let auth = cx.new(|cx| {
            SelectState::new(
                auth_choices,
                Some(IndexPath::default().row(auth_index)),
                window,
                cx,
            )
        });

        let password_saved = existing.as_ref().is_some_and(|h| h.password_saved);
        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(if password_saved {
                    "Saved — type to replace"
                } else {
                    "Password (optional)"
                })
        });

        let key_id = existing.as_ref().and_then(|h| h.key_id);
        let keys = key_choices(cx);
        let key_index = keys.iter().position(|c| c.id == key_id).unwrap_or(0);
        let key = cx.new(|cx| {
            SelectState::new(keys, Some(IndexPath::default().row(key_index)), window, cx)
        });

        let os_value = existing.as_ref().map(|h| h.os).unwrap_or_default();
        let os_index = HostOs::ALL.iter().position(|o| *o == os_value).unwrap_or(0);
        let os = cx.new(|cx| {
            SelectState::new(
                HostOs::ALL.into_iter().map(OsChoice).collect::<Vec<_>>(),
                Some(IndexPath::default().row(os_index)),
                window,
                cx,
            )
            .searchable(true)
        });

        let group_id = match mode {
            HostFormMode::Create(group) => group,
            HostFormMode::Edit(_) => existing.as_ref().and_then(|h| h.group_id),
        };
        let mut group_choices = vec![GroupChoice {
            id: None,
            name: "No group".into(),
        }];
        group_choices.extend(store.read(cx).groups().iter().map(|g| GroupChoice {
            id: Some(g.id),
            name: g.name.clone().into(),
        }));
        let group_index = group_choices
            .iter()
            .position(|c| c.id == group_id)
            .unwrap_or(0);
        let group = cx.new(|cx| {
            SelectState::new(
                group_choices,
                Some(IndexPath::default().row(group_index)),
                window,
                cx,
            )
        });

        // Enter in any single-line field submits, like the sheet's default button.
        let mut subscriptions: Vec<Subscription> =
            [&name, &hostname, &port, &username, &tags, &password]
                .into_iter()
                .map(|input| {
                    cx.subscribe_in(input, window, |this, _, event: &InputEvent, window, cx| {
                        if let InputEvent::PressEnter { .. } = event {
                            this.submit(window, cx);
                        }
                    })
                })
                .collect();
        // The credential fields and the tile follow the auth and OS choices.
        subscriptions.push(
            cx.subscribe(&auth, |_, _, _: &SelectEvent<Vec<AuthChoice>>, cx| {
                cx.notify()
            }),
        );
        subscriptions
            .push(cx.subscribe(&os, |_, _, _: &SelectEvent<Vec<OsChoice>>, cx| cx.notify()));
        // A key generated from this form shows up in the key list right away.
        subscriptions.push(cx.observe_in(
            &KeyStore::global(cx),
            window,
            |this: &mut Self, _, window, cx| {
                let selected = this.key.read(cx).selected_value().copied().flatten();
                let choices = key_choices(cx);
                let newest = KeyStore::global(cx)
                    .read(cx)
                    .keys()
                    .iter()
                    .max_by_key(|key| key.id)
                    .map(|key| key.id);
                this.key.update(cx, |state, cx| {
                    state.set_items(choices, window, cx);
                    // Keep the choice; with none yet, pick the key just added.
                    if let Some(id) = selected.or(newest) {
                        state.set_selected_value(&Some(id), window, cx);
                    }
                });
                cx.notify();
            },
        ));

        Self {
            mode,
            store,
            favorite: existing.as_ref().is_some_and(|h| h.favorite),
            forward_agent: existing
                .as_ref()
                .is_some_and(|h| h.connection.forward_agent),
            connection: existing.as_ref().map(|h| h.connection).unwrap_or_default(),
            name,
            hostname,
            port,
            username,
            auth,
            password,
            password_saved,
            forget_password: false,
            key,
            os,
            group,
            tags,
            notes,
            errors: HashMap::new(),
            submit_error: None,
            saving: false,
            _subscriptions: subscriptions,
        }
    }

    fn draft(&self, cx: &App) -> HostDraft {
        let read = |input: &Entity<InputState>| input.read(cx).value().to_string();
        HostDraft {
            name: read(&self.name),
            hostname: read(&self.hostname),
            port: read(&self.port),
            username: read(&self.username),
            auth_method: self
                .auth
                .read(cx)
                .selected_value()
                .copied()
                .unwrap_or_default(),
            key_id: self.key.read(cx).selected_value().copied().flatten(),
            os: self
                .os
                .read(cx)
                .selected_value()
                .copied()
                .unwrap_or_default(),
            group_id: self.group.read(cx).selected_value().copied().flatten(),
            tags: read(&self.tags),
            notes: self.notes.read(cx).value().to_string(),
            favorite: self.favorite,
            forward_agent: self.forward_agent,
            connect_timeout_secs: self.connection.connect_timeout_secs,
            keepalive_interval_secs: self.connection.keepalive_interval_secs,
        }
    }

    fn auth_method(&self, cx: &App) -> AuthMethod {
        self.auth
            .read(cx)
            .selected_value()
            .copied()
            .unwrap_or_default()
    }

    /// What saving does to the keychain password. Switching away from
    /// password sign-in forgets a saved password rather than keeping an
    /// unused secret around.
    fn password_change(&self, cx: &App) -> PasswordChange {
        let typed = self.password.read(cx).value().to_string();
        if self.auth_method(cx) != AuthMethod::Password {
            return if self.password_saved {
                PasswordChange::Remove
            } else {
                PasswordChange::Keep
            };
        }
        if !typed.is_empty() {
            PasswordChange::Set(Secret::new(typed))
        } else if self.forget_password {
            PasswordChange::Remove
        } else {
            PasswordChange::Keep
        }
    }

    fn set_errors(&mut self, errors: Vec<FieldError>, window: &mut Window, cx: &mut Context<Self>) {
        self.errors = errors
            .iter()
            .map(|error| (error.field, SharedString::from(error.message.clone())))
            .collect();
        // Move focus to the first field that needs attention.
        if let Some(first) = errors.first() {
            let input = match first.field {
                HostField::Name => Some(&self.name),
                HostField::Hostname => Some(&self.hostname),
                HostField::Port => Some(&self.port),
                HostField::Username => Some(&self.username),
                HostField::Tags => Some(&self.tags),
                HostField::Notes | HostField::ConnectTimeout | HostField::KeepaliveInterval => None,
            };
            match input {
                Some(input) => input.update(cx, |state, cx| state.focus(window, cx)),
                None => window.focus(&self.notes.focus_handle(cx), cx),
            }
        }
        cx.notify();
    }

    /// Validates, then saves. The sheet stays open until saving succeeds.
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
        self.submit_error = None;
        self.saving = true;
        cx.notify();

        let mode = self.mode;
        let password = self.password_change(cx);
        let task = self.store.update(cx, |store, cx| match mode {
            HostFormMode::Create(_) => store.create(draft, password, cx),
            HostFormMode::Edit(id) => store.update(id, draft, password, cx),
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |form, window, cx| {
                form.saving = false;
                match result {
                    Ok(_) => window.close_sheet(cx),
                    Err(CoreError::Invalid(errors)) => form.set_errors(errors, window, cx),
                    Err(error) => {
                        tracing::error!(%error, "saving host failed");
                        form.submit_error = Some(error.to_string().into());
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn error(&self, field: HostField, cx: &App) -> Option<impl IntoElement + use<>> {
        let danger = cx.theme().danger;
        self.errors
            .get(&field)
            .cloned()
            .map(move |error| div().text_xs().text_color(danger).child(error))
    }
}

/// A rounded group of related fields. Inside the sheet, a fill step sets it
/// apart; a border would box the fields in twice.
fn card(cx: &App) -> gpui_kit::Div {
    v_flex()
        .gap_2()
        .p_3()
        .rounded(crate::theme::tokens::RADIUS_CARD)
        .bg(crate::theme::colors::colors(cx).veil)
}

/// A small uppercase section label in muted text.
fn heading(title: &'static str, cx: &App) -> impl IntoElement {
    div()
        .text_xs()
        .font_medium()
        .text_color(cx.theme().muted_foreground)
        .child(title.to_uppercase())
}

fn field_icon(icon: gpui_kit::assets::IconName, cx: &App) -> impl IntoElement {
    Icon::new(icon)
        .small()
        .text_color(cx.theme().muted_foreground)
}

impl HostForm {
    /// The part of the credentials card that depends on the sign-in method.
    fn render_credential(&self, cx: &mut Context<Self>) -> AnyElement {
        use gpui_kit::assets::IconName as Lucide;
        let muted = cx.theme().muted_foreground;
        let note = |text: &'static str| div().text_xs().text_color(muted).child(text);
        match self.auth_method(cx) {
            AuthMethod::Password => v_flex()
                .gap_2()
                .child(
                    Input::new(&self.password)
                        .id("host-password")
                        .aria_label("Password")
                        .mask_toggle()
                        .prefix(field_icon(Lucide::KeyRound, cx)),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .child(note(match (self.password_saved, self.forget_password) {
                            (true, false) => "Saved in your system keychain.",
                            (true, true) => "The saved password is forgotten when you save.",
                            (false, _) => {
                                "Saved in your system keychain. Leave empty to be asked each time."
                            }
                        }))
                        .child(div().flex_1())
                        .when(self.password_saved, |this| {
                            this.child(
                                Button::new("host-forget-password")
                                    .ghost()
                                    .xsmall()
                                    .label(if self.forget_password {
                                        "Undo"
                                    } else {
                                        "Forget"
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.forget_password = !this.forget_password;
                                        cx.notify();
                                    })),
                            )
                        }),
                )
                .into_any_element(),
            AuthMethod::PublicKey => {
                let has_keys = !KeyStore::global(cx).read(cx).keys().is_empty();
                v_flex()
                    .gap_2()
                    .child(Select::new(&self.key).id("host-key"))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(note(if has_keys {
                                "Keys are shared: manage them on the Keys page."
                            } else {
                                "No saved keys yet."
                            }))
                            .child(div().flex_1())
                            .child(
                                Button::new("host-generate-key")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Plus)
                                    .label("Generate key…")
                                    .on_click(|_, window, cx| open_generate_dialog(window, cx)),
                            ),
                    )
                    .into_any_element()
            }
            AuthMethod::Agent => {
                note("Uses the keys loaded in your running ssh-agent.").into_any_element()
            }
            AuthMethod::KeyboardInteractive => note(
                "The server asks for what it needs (for example a one-time code) when you connect.",
            )
            .into_any_element(),
        }
    }
}

impl Render for HostForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::assets::IconName as Lucide;
        v_flex()
            .gap_3()
            .pb_4()
            .when_some(self.submit_error.clone(), |this, error| {
                this.child(Alert::error("host-form-error", error).title("Couldn’t save the host"))
            })
            // Address: the one required field, next to the host tile.
            .child(
                card(cx).child(
                    h_flex()
                        .gap_3()
                        .items_start()
                        .child(crate::os::host_tile(
                            self.os
                                .read(cx)
                                .selected_value()
                                .copied()
                                .unwrap_or_default(),
                            true,
                            true,
                            cx,
                        ))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_1()
                                .child(
                                    Input::new(&self.hostname)
                                        .id("host-hostname")
                                        .aria_label("Hostname or IP address"),
                                )
                                .children(self.error(HostField::Hostname, cx)),
                        ),
                ),
            )
            .child(
                card(cx)
                    .child(heading("General", cx))
                    .child(
                        Input::new(&self.name)
                            .id("host-name")
                            .aria_label("Label")
                            .prefix(field_icon(Lucide::Tag, cx)),
                    )
                    .children(self.error(HostField::Name, cx))
                    .child(Select::new(&self.os).id("host-os"))
                    .child(Select::new(&self.group))
                    .child(
                        Input::new(&self.tags)
                            .id("host-tags")
                            .aria_label("Tags")
                            .prefix(field_icon(Lucide::Tags, cx)),
                    )
                    .children(self.error(HostField::Tags, cx)),
            )
            .child(
                card(cx)
                    .child(
                        h_flex()
                            .gap_2()
                            .text_sm()
                            .child(div().font_medium().child("SSH on"))
                            .child(
                                div().w(rems(5.5)).child(
                                    Input::new(&self.port).id("host-port").aria_label("Port"),
                                ),
                            )
                            .child(div().font_medium().child("port")),
                    )
                    .children(self.error(HostField::Port, cx))
                    .child(div().h(rems(0.25)))
                    .child(heading("Credentials", cx))
                    .child(
                        Input::new(&self.username)
                            .id("host-username")
                            .aria_label("Username")
                            .prefix(field_icon(Lucide::User, cx)),
                    )
                    .children(self.error(HostField::Username, cx))
                    .child(Select::new(&self.auth).id("host-auth"))
                    .child(self.render_credential(cx)),
            )
            .child(
                card(cx)
                    .child(heading("Notes", cx))
                    .child(Textarea::new(&self.notes).h_20())
                    .children(self.error(HostField::Notes, cx))
                    .child(
                        Checkbox::new("host-favorite")
                            .label("Favorite")
                            .checked(self.favorite)
                            .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                this.favorite = *checked;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                card(cx)
                    .child(heading("Advanced", cx))
                    .child(
                        Checkbox::new("host-forward-agent")
                            .label("Forward SSH agent")
                            .checked(self.forward_agent)
                            .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                this.forward_agent = *checked;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(if self.forward_agent {
                                cx.theme().warning
                            } else {
                                cx.theme().muted_foreground
                            })
                            .child(
                                "Lets this server use your local keys while you’re connected, \
                                 e.g. for git or hopping on. Anyone with root there can use \
                                 them too, so only turn it on for servers you trust.",
                            ),
                    ),
            )
    }
}

/// Opens the add or edit host form in a sheet on the right, so the host
/// list stays in view.
pub(crate) fn open_host_sheet(mode: HostFormMode, window: &mut Window, cx: &mut App) {
    open_host_sheet_with(mode, None, window, cx);
}

/// Opens the new host sheet filled in from a typed `user@host[:port]`.
pub(crate) fn open_host_sheet_with(
    mode: HostFormMode,
    prefill: Option<SshTarget>,
    window: &mut Window,
    cx: &mut App,
) {
    let form = cx.new(|cx| HostForm::new(mode, prefill, window, cx));
    let title = match mode {
        HostFormMode::Create(_) => "New host",
        HostFormMode::Edit(_) => "Edit host",
    };
    let commit = match mode {
        HostFormMode::Create(_) => "Add host",
        HostFormMode::Edit(_) => "Save",
    };
    window.open_sheet(cx, {
        let form = form.clone();
        move |sheet, _, cx| {
            let saving = form.read(cx).saving;
            sheet
                .title(
                    // The sheet header is semibold by default; the house style stops at medium.
                    h_flex()
                        .flex_1()
                        .gap_2()
                        .font_medium()
                        .child(title)
                        .child(div().flex_1())
                        .when_some(
                            match mode {
                                HostFormMode::Edit(id) => Some(id),
                                HostFormMode::Create(_) => None,
                            },
                            |this, id| {
                                this.child(
                                    Button::new("host-delete")
                                        .ghost()
                                        .small()
                                        .icon(IconName::Delete)
                                        .tooltip("Delete host…")
                                        .on_click(move |_, window, cx| {
                                            confirm_delete_host(id, window, cx)
                                        }),
                                )
                            },
                        ),
                )
                .size(DefiniteLength::Absolute(rems(28.).into()))
                // A click outside would silently discard edits; Escape and the close button close it.
                .overlay_closable(false)
                .child(form.clone())
                .footer(
                    h_flex().w_full().child(
                        Button::new("host-save")
                            .primary()
                            .rounded_full()
                            .flex_1()
                            .label(commit)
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
        form.hostname
            .update(cx, |state, cx| state.focus(window, cx));
    });
}
