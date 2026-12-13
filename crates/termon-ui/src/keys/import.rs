use std::path::PathBuf;

use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
    WindowExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    v_flex,
};
use gpui_kit::{
    App, AppContext as _, Context, DefiniteLength, Entity, IntoElement, ParentElement as _,
    PathPromptOptions, Render, SharedString, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, rems,
};
use termon_core::{CoreError, KeyImport, Secret};

use super::store::KeyStore;

/// The “Import key” form, rendered inside the right-side sheet.
pub(crate) struct ImportForm {
    name: Entity<InputState>,
    private_key: Entity<TextareaState>,
    passphrase: Entity<InputState>,
    remember: bool,
    name_error: Option<SharedString>,
    error: Option<SharedString>,
    saving: bool,
    _subscriptions: Vec<Subscription>,
}

impl ImportForm {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("e.g. Work laptop"));
        let private_key = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("Paste it here: -----BEGIN OPENSSH PRIVATE KEY-----…")
        });
        let passphrase = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("Only if the key has one")
        });
        let subscriptions = [&name, &passphrase]
            .into_iter()
            .map(|input| {
                cx.subscribe_in(input, window, |this, _, event: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        this.submit(window, cx);
                    }
                })
            })
            .collect();
        Self {
            name,
            private_key,
            passphrase,
            remember: true,
            name_error: None,
            error: None,
            saving: false,
            _subscriptions: subscriptions,
        }
    }

    /// Lets the user pick a key file and loads it into the form.
    fn choose_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let read = cx
                .background_spawn({
                    let path = path.clone();
                    async move { read_key_file(&path) }
                })
                .await;
            this.update_in(cx, |form, window, cx| {
                match read {
                    Ok(text) => {
                        form.private_key
                            .update(cx, |state, cx| state.set_value(text, window, cx));
                        if form.name.read(cx).value().trim().is_empty()
                            && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
                        {
                            let stem = stem.to_string();
                            form.name
                                .update(cx, |state, cx| state.set_value(stem, window, cx));
                        }
                        form.error = None;
                    }
                    Err(message) => form.error = Some(message.into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let name = self.name.read(cx).value().to_string();
        if let Err(message) = termon_keys::validate_name(&name) {
            self.name_error = Some(message.into());
            self.name.update(cx, |state, cx| state.focus(window, cx));
            cx.notify();
            return;
        }
        let passphrase = self.passphrase.read(cx).value().to_string();
        let import = KeyImport {
            name,
            private_key: Secret::new(self.private_key.read(cx).value().to_string()),
            passphrase: (!passphrase.is_empty()).then(|| Secret::new(passphrase)),
            remember_passphrase: self.remember,
        };
        self.name_error = None;
        self.error = None;
        self.saving = true;
        cx.notify();
        let task = KeyStore::global(cx).update(cx, |store, cx| store.import(import, cx));
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |form, window, cx| {
                form.saving = false;
                match result {
                    Ok(_) => window.close_sheet(cx),
                    Err(CoreError::InvalidKeyName(message)) => {
                        form.name_error = Some(message.into())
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

/// Reads a key file, refusing anything too large to be a private key.
fn read_key_file(path: &PathBuf) -> Result<String, String> {
    let metadata =
        std::fs::metadata(path).map_err(|error| format!("Couldn’t read the file: {error}"))?;
    if metadata.len() > termon_keys::MAX_PRIVATE_KEY_BYTES as u64 {
        return Err("That file is too large to be an SSH private key.".into());
    }
    std::fs::read_to_string(path).map_err(|_| "That file isn’t a text key file.".to_string())
}

impl Render for ImportForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (danger, muted) = (theme.danger, theme.muted_foreground);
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
        v_flex()
            .gap_3()
            .pb_4()
            .when_some(self.error.clone(), |this, error| {
                this.child(Alert::error("key-import-error", error).title("Couldn’t import the key"))
            })
            .child(
                card()
                    .child(heading("Name"))
                    .child(
                        Input::new(&self.name)
                            .id("key-name")
                            .aria_label("Key name")
                            .prefix(
                                Icon::new(gpui_kit::assets::IconName::KeyRound)
                                    .small()
                                    .text_color(muted),
                            ),
                    )
                    .when_some(self.name_error.clone(), |this, error| {
                        this.child(div().text_xs().text_color(danger).child(error))
                    }),
            )
            .child(
                card()
                    .child(
                        h_flex()
                            .justify_between()
                            .child(heading("Private key"))
                            .child(
                                Button::new("key-choose-file")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::FolderOpen)
                                    .label("Choose file…")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.choose_file(window, cx)
                                    })),
                            ),
                    )
                    .child(
                        Textarea::new(&self.private_key)
                            .h(rems(9.))
                            .font_family(theme.mono_font_family.clone())
                            .text_xs(),
                    )
                    .child(heading("Passphrase"))
                    .child(
                        Input::new(&self.passphrase)
                            .id("key-passphrase")
                            .aria_label("Passphrase")
                            .mask_toggle(),
                    )
                    .child(
                        Checkbox::new("key-remember")
                            .label("Remember the passphrase in the system keychain")
                            .checked(self.remember)
                            .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                this.remember = *checked;
                                cx.notify();
                            })),
                    ),
            )
            .child(div().text_xs().text_color(muted).child(
                "OpenSSH keys only (ED25519, ECDSA, RSA). The private key is stored in your \
                 system keychain, never in Termon’ database.",
            ))
    }
}

/// Opens the “Import key” form in a sheet on the right.
pub(crate) fn open_import_sheet(window: &mut Window, cx: &mut App) {
    let form = cx.new(|cx| ImportForm::new(window, cx));
    window.open_sheet(cx, {
        let form = form.clone();
        move |sheet, _, cx| {
            let saving = form.read(cx).saving;
            sheet
                .title(h_flex().font_medium().child("Import key"))
                .size(DefiniteLength::Absolute(rems(28.).into()))
                .overlay_closable(false)
                .child(form.clone())
                .footer(
                    h_flex().w_full().child(
                        Button::new("key-save")
                            .primary()
                            .rounded_full()
                            .flex_1()
                            .label("Import key")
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
}
