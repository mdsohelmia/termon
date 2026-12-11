//! A small editor for one text file on a server, in its own tab. It reads
//! and saves through the Files panel of the session it was opened from, so
//! it uses that tab's connection (and the new one after a reconnection).

use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariant, ButtonVariants as _},
    h_flex,
    input::{Editor, EditorState, InputEvent},
    notification::Notification,
    spinner::Spinner,
    v_flex,
};
use gpui_kit::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyBinding, ParentElement as _, Render, SharedString,
    Styled as _, Subscription, WeakEntity, Window, div, prelude::FluentBuilder as _, px,
};
use termon_core::{RemotePath, Saved, SftpError, Stamp};

use crate::files::FilesPanel;

pub(crate) const EDITOR_CONTEXT: &str = "FileEditor";

gpui_kit::actions!(
    editor,
    [
        /// Save the file being edited to the server.
        SaveFile,
    ]
);

pub(crate) fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new(
        if cfg!(target_os = "macos") {
            "cmd-s"
        } else {
            "ctrl-s"
        },
        SaveFile,
        Some(EDITOR_CONTEXT),
    )]);
}

pub(crate) enum FileEditorEvent {
    /// The tab can go (saved, or the user discarded the changes).
    Close,
}

enum Status {
    Loading,
    Ready,
    /// Couldn't be opened; the reason.
    Failed(String),
}

pub(crate) struct FileEditor {
    /// Where the connection comes from.
    source: WeakEntity<FilesPanel>,
    host: SharedString,
    path: RemotePath,
    state: Entity<EditorState>,
    /// The file as last read or saved, to notice changes on the server.
    stamp: Option<Stamp>,
    status: Status,
    saving: bool,
    /// Edited since the last read or save.
    dirty: bool,
    /// Set while the editor's text is replaced by a read, so that isn't an
    /// edit.
    loading_text: bool,
    /// What the last save did, shown beside the path.
    note: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<FileEditorEvent> for FileEditor {}

impl Focusable for FileEditor {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.state.focus_handle(cx)
    }
}

/// The highlighting for a file: by extension, well-known names, or a
/// `#!` line. Unknown files are plain text.
pub(crate) fn language_for(name: &str, first_line: &str) -> &'static str {
    let lower = name.to_ascii_lowercase();
    let extension = lower.rsplit_once('.').map(|(_, ext)| ext).unwrap_or("");
    match extension {
        "sh" | "bash" | "zsh" => return "bash",
        "yml" | "yaml" => return "yaml",
        "json" => return "json",
        "toml" | "ini" | "cfg" => return "toml",
        "md" | "markdown" => return "markdown",
        "py" => return "python",
        "js" | "mjs" | "cjs" => return "javascript",
        _ => {}
    }
    if matches!(
        lower.as_str(),
        ".bashrc" | ".bash_profile" | ".bash_aliases" | ".profile" | ".zshrc" | ".zprofile"
    ) {
        return "bash";
    }
    if let Some(interpreter) = first_line.strip_prefix("#!") {
        if interpreter.contains("python") {
            return "python";
        }
        if interpreter.contains("node") {
            return "javascript";
        }
        if ["sh", "bash", "zsh", "dash"]
            .iter()
            .any(|shell| interpreter.split(['/', ' ']).any(|part| part == *shell))
        {
            return "bash";
        }
    }
    "plaintext"
}

/// After one of the editor's dialogs: typing goes back to the text.
fn refocus(editor: &WeakEntity<FileEditor>, window: &mut Window, cx: &mut App) {
    if let Some(editor) = editor.upgrade() {
        let focus = editor.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    }
}

impl FileEditor {
    pub(crate) fn new(
        source: WeakEntity<FilesPanel>,
        host: SharedString,
        path: RemotePath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = cx.new(|cx| EditorState::new(window, cx).soft_wrap(false));
        let subscriptions = vec![cx.subscribe(&state, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) && !this.loading_text && !this.dirty {
                this.dirty = true;
                this.note = None;
                cx.notify();
            }
        })];
        let mut editor = Self {
            source,
            host,
            path,
            state,
            stamp: None,
            status: Status::Loading,
            saving: false,
            dirty: false,
            loading_text: false,
            note: None,
            _subscriptions: subscriptions,
        };
        editor.reload(window, cx);
        editor
    }

    pub(crate) fn path(&self) -> &RemotePath {
        &self.path
    }

    pub(crate) fn host(&self) -> &SharedString {
        &self.host
    }

    pub(crate) fn name(&self) -> SharedString {
        self.path.name().unwrap_or("/").to_owned().into()
    }

    #[cfg(test)]
    pub(crate) fn text(&self, cx: &App) -> String {
        self.state.read(cx).value().to_string()
    }

    pub(crate) fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub(crate) fn same_source(&self, source: &WeakEntity<FilesPanel>) -> bool {
        self.source == *source
    }

    fn files(&self, cx: &App) -> Result<termon_core::RemoteFiles, String> {
        let Some(panel) = self.source.upgrade() else {
            return Err("The session this file came from is closed.".into());
        };
        panel
            .read(cx)
            .remote_files()
            .ok_or_else(|| "Not connected right now. Try again once the session reconnects.".into())
    }

    /// Reads the file again, replacing the text (after asking, if edited).
    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let files = match self.files(cx) {
            Ok(files) => files,
            Err(reason) => {
                self.status = Status::Failed(reason);
                cx.notify();
                return;
            }
        };
        if self.stamp.is_none() {
            self.status = Status::Loading;
        }
        let read = files.read_text(self.path.clone());
        cx.spawn_in(window, async move |this, cx| {
            let result = read.await;
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(file) => {
                        let first = file.text.lines().next().unwrap_or("").to_owned();
                        let language = language_for(&this.name(), &first);
                        this.loading_text = true;
                        this.state.update(cx, |state, cx| {
                            state.set_highlighter(language, cx);
                            state.set_value(file.text, window, cx);
                        });
                        this.loading_text = false;
                        this.stamp = Some(file.stamp);
                        this.dirty = false;
                        this.note = None;
                        this.status = Status::Ready;
                        this.state.update(cx, |state, cx| state.focus(window, cx));
                    }
                    Err(error) => {
                        let reason = match error {
                            SftpError::TooLarge(_) | SftpError::NotText | SftpError::IsFolder => {
                                error.to_string()
                            }
                            other => format!("Couldn’t open the file. {other}"),
                        };
                        if this.stamp.is_some() {
                            window.push_notification(Notification::error(reason), cx);
                        } else {
                            this.status = Status::Failed(reason);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn confirm_reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.dirty {
            self.reload(window, cx);
            return;
        }
        let this = cx.entity().downgrade();
        let name = self.name();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let this = this.clone();
            alert
                .title(SharedString::from(format!(
                    "Reload “{name}” from the server?"
                )))
                .description("Your changes here will be lost.")
                .confirm()
                .ok_text("Reload")
                .ok_variant(ButtonVariant::Danger)
                .on_close({
                    let this = this.clone();
                    move |_, window, cx| refocus(&this, window, cx)
                })
                .on_ok(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.reload(window, cx));
                    true
                })
        });
    }

    fn save_action(&mut self, _: &SaveFile, window: &mut Window, cx: &mut Context<Self>) {
        self.save(false, window, cx);
    }

    /// Saves unless the file changed on the server meanwhile; `force`
    /// overwrites that change.
    fn save(&mut self, force: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(stamp) = self.stamp else {
            return;
        };
        if self.saving || !matches!(self.status, Status::Ready) {
            return;
        }
        let files = match self.files(cx) {
            Ok(files) => files,
            Err(reason) => {
                window.push_notification(Notification::error(reason), cx);
                return;
            }
        };
        let text = self.state.read(cx).value().to_string();
        self.saving = true;
        let task = files.save_text(self.path.clone(), text, stamp, force);
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.saving = false;
                match result {
                    Ok(saved) => {
                        this.stamp = Some(saved.stamp());
                        this.dirty = false;
                        this.note = Some(match saved {
                            Saved::Swapped(_) => "Saved".into(),
                            Saved::InPlace(_) => "Saved (written in place)".into(),
                        });
                        if let Some(panel) = this.source.upgrade() {
                            let dir = this.path.parent();
                            panel.update(cx, |panel, cx| panel.saved_in(&dir, cx));
                        }
                    }
                    Err(SftpError::Changed) => this.confirm_overwrite(window, cx),
                    Err(error) => window.push_notification(
                        Notification::error(format!("Couldn’t save. {error}")),
                        cx,
                    ),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn confirm_overwrite(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        let name = self.name();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let this = this.clone();
            alert
                .title(SharedString::from(format!(
                    "“{name}” changed on the server"
                )))
                .description(
                    "It was changed since you opened it here. Overwrite it with your version, \
                     or cancel and use Reload to see the other change.",
                )
                .confirm()
                .ok_text("Overwrite")
                .ok_variant(ButtonVariant::Danger)
                .on_close({
                    let this = this.clone();
                    move |_, window, cx| refocus(&this, window, cx)
                })
                .on_ok(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.save(true, window, cx));
                    true
                })
        });
    }

    /// The tab's close button or ⌘W: asks first when there are unsaved
    /// changes.
    pub(crate) fn request_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.dirty {
            cx.emit(FileEditorEvent::Close);
            return;
        }
        let this = cx.entity().downgrade();
        let name = self.name();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let this = this.clone();
            alert
                .title(SharedString::from(format!(
                    "Close “{name}” without saving?"
                )))
                .description("Your changes haven’t been saved to the server.")
                .confirm()
                .ok_text("Discard Changes")
                .cancel_text("Keep Editing")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, _, cx| {
                    let _ = this.update(cx, |_, cx| cx.emit(FileEditorEvent::Close));
                    true
                })
        });
    }

    fn render_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let dir = self.path.parent();
        let ready = matches!(self.status, Status::Ready);
        h_flex()
            .h(px(40.))
            .flex_none()
            .px_3()
            .gap_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                Icon::new(IconName::File)
                    .small()
                    .text_color(theme.muted_foreground),
            )
            .child(
                h_flex()
                    .min_w_0()
                    .flex_1()
                    .gap_2()
                    .text_sm()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family(theme.mono_font_family.clone())
                            .child(div().text_color(theme.muted_foreground).child(
                                if dir.is_root() {
                                    "/".to_owned()
                                } else {
                                    format!("{dir}/")
                                },
                            ))
                            .flex()
                            .child(div().child(self.name())),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("on {}", self.host)),
                    )
                    .when(self.dirty, |this| {
                        this.child(
                            div()
                                .id("editor-edited")
                                .test_support()
                                .flex_none()
                                .text_xs()
                                .text_color(theme.warning)
                                .child("Edited"),
                        )
                    })
                    .when_some(self.note.clone().filter(|_| !self.dirty), |this, note| {
                        this.child(
                            div()
                                .id("editor-note")
                                .test_support()
                                .flex_none()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(note),
                        )
                    }),
            )
            .when(self.saving, |this| this.child(Spinner::new().xsmall()))
            .child(
                Button::new("editor-reload")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::RefreshCw))
                    .tooltip("Reload from the server")
                    .disabled(!ready)
                    .on_click(cx.listener(|this, _, window, cx| this.confirm_reload(window, cx))),
            )
            .child(
                Button::new("editor-save")
                    .small()
                    .when(self.dirty, |this| this.primary())
                    .label("Save")
                    .tooltip("Save to the server (⌘S)")
                    .disabled(!ready || self.saving)
                    .on_click(cx.listener(|this, _, window, cx| this.save(false, window, cx))),
            )
    }
}

impl Render for FileEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let body = match &self.status {
            Status::Loading => v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .child(Spinner::new())
                .into_any_element(),
            Status::Failed(reason) => v_flex()
                .id("editor-failed")
                .test_support()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_3()
                .p_6()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(reason.clone())
                .child(
                    Button::new("editor-retry")
                        .small()
                        .label("Try Again")
                        .on_click(cx.listener(|this, _, window, cx| this.reload(window, cx))),
                )
                .into_any_element(),
            Status::Ready => div()
                .id("editor-text")
                .test_support()
                .flex_1()
                .min_h_0()
                .child(Editor::new(&self.state).bordered(false).h_full())
                .into_any_element(),
        };
        v_flex()
            .id("file-editor")
            .test_support()
            .key_context(EDITOR_CONTEXT)
            .size_full()
            .min_h_0()
            .bg(crate::theme::colors::colors(cx).surface)
            .on_action(cx.listener(Self::save_action))
            .child(self.render_bar(cx))
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::language_for;

    #[test]
    fn languages_come_from_names_and_shebangs() {
        assert_eq!(language_for("docker-compose.YML", ""), "yaml");
        assert_eq!(language_for("deploy.sh", ""), "bash");
        assert_eq!(language_for(".bashrc", ""), "bash");
        assert_eq!(language_for("Cargo.toml", ""), "toml");
        assert_eq!(language_for("php.ini", ""), "toml");
        assert_eq!(language_for("package.json", ""), "json");
        assert_eq!(language_for("README.md", ""), "markdown");
        assert_eq!(language_for("backup", "#!/usr/bin/env python3"), "python");
        assert_eq!(language_for("run", "#!/bin/sh -e"), "bash");
        assert_eq!(language_for("serve", "#!/usr/bin/env node"), "javascript");
        assert_eq!(language_for("nginx.conf", "server {"), "plaintext");
        assert_eq!(language_for("notes", "#!shellshock"), "plaintext");
    }
}
