//! SSH session tabs: a live terminal per tab, plus the trust and sign-in
//! questions a connection asks along the way.

mod element;
mod prompt;
mod stats;
mod view;

use gpui_kit::{App, Global, KeyBinding, WeakEntity, Window};
use termon_hosts::HostId;

pub(crate) use stats::{Level, LiveStats, health, level_color, summary};
pub(crate) use view::{SessionView, SessionViewEvent};

use crate::shell::Workspace;

/// Key context of a focused terminal.
pub(crate) const TERMINAL_CONTEXT: &str = "Terminal";
/// Key context of a focused Files panel.
pub(crate) const FILES_CONTEXT: &str = "Files";

gpui_kit::actions!(
    terminal,
    [
        /// Copy the terminal selection.
        Copy,
        /// Paste into the terminal.
        Paste,
        /// Close the active session tab.
        CloseTab,
        /// Show the next tab.
        NextTab,
        /// Show the previous tab.
        PreviousTab,
        /// Tab inside the terminal: accept the completion menu's item, or
        /// send Tab to the shell for its own completion.
        TerminalTab,
        /// Shift+Tab inside the terminal (sent as `CSI Z`).
        TerminalBackTab,
        /// Open the completion list at the prompt (also after Esc, or with
        /// the list set to open only on demand).
        ShowCompletions,
        /// Select the whole terminal, history included.
        SelectAll,
        /// Clear the terminal's history (and the screen, at a prompt).
        Clear,
        /// Make terminal text larger.
        IncreaseFontSize,
        /// Make terminal text smaller.
        DecreaseFontSize,
        /// Terminal text back to the theme's size.
        ResetFontSize,
        /// Find text in the terminal.
        Find,
        /// Show or hide the Files panel (SFTP) beside the terminal.
        ToggleFiles,
        /// Files across the whole tab, this computer's beside the server's.
        ShowFilesOnly,
        /// Tab in a two-pane Files tab: switch between this computer's
        /// files and the server's.
        SwitchPane,
    ]
);

/// The main window's workspace, so host lists anywhere can open sessions.
pub(crate) struct WorkspaceHandle(pub(crate) WeakEntity<Workspace>);

impl Global for WorkspaceHandle {}

/// Opens a session tab for a saved host and connects.
pub(crate) fn connect(id: HostId, window: &mut Window, cx: &mut App) {
    let Some(workspace) = cx
        .try_global::<WorkspaceHandle>()
        .and_then(|handle| handle.0.upgrade())
    else {
        return;
    };
    workspace.update(cx, |workspace, cx| workspace.open_session(id, window, cx));
}

/// Opens the Files panel for a saved host, connecting if needed.
pub(crate) fn open_files(id: HostId, window: &mut Window, cx: &mut App) {
    let Some(workspace) = cx
        .try_global::<WorkspaceHandle>()
        .and_then(|handle| handle.0.upgrade())
    else {
        return;
    };
    workspace.update(cx, |workspace, cx| workspace.open_files(id, window, cx));
}

pub(crate) fn init(cx: &mut App) {
    stats::init(cx);
    init_completion(cx);
    let workspace = Some(crate::actions::WORKSPACE_CONTEXT);
    let terminal = Some(TERMINAL_CONTEXT);
    // GPUI Kit moves focus on Tab; in the terminal Tab belongs to the shell.
    for context in [TERMINAL_CONTEXT, FILES_CONTEXT] {
        cx.bind_keys([KeyBinding::new(
            if cfg!(target_os = "macos") {
                "cmd-shift-e"
            } else {
                "ctrl-shift-e"
            },
            ToggleFiles,
            Some(context),
        )]);
    }
    cx.bind_keys([
        KeyBinding::new("tab", TerminalTab, terminal),
        KeyBinding::new("shift-tab", TerminalBackTab, terminal),
        KeyBinding::new("tab", SwitchPane, Some(FILES_CONTEXT)),
        KeyBinding::new("shift-tab", SwitchPane, Some(FILES_CONTEXT)),
    ]);
    if cfg!(target_os = "macos") {
        cx.bind_keys([
            KeyBinding::new("cmd-c", Copy, terminal),
            KeyBinding::new("cmd-v", Paste, terminal),
            KeyBinding::new("cmd-a", SelectAll, terminal),
            KeyBinding::new("cmd-shift-k", Clear, terminal),
            KeyBinding::new("cmd-=", IncreaseFontSize, terminal),
            KeyBinding::new("cmd-+", IncreaseFontSize, terminal),
            KeyBinding::new("cmd--", DecreaseFontSize, terminal),
            KeyBinding::new("cmd-0", ResetFontSize, terminal),
            KeyBinding::new("cmd-f", Find, terminal),
            // Ctrl+Space is macOS's input-source switch unless turned off;
            // when it does arrive, the view takes it too.
            KeyBinding::new("cmd-i", ShowCompletions, terminal),
            KeyBinding::new("cmd-w", CloseTab, workspace),
            KeyBinding::new("cmd-shift-]", NextTab, workspace),
            KeyBinding::new("cmd-shift-[", PreviousTab, workspace),
        ]);
    } else {
        // Plain ctrl+key belongs to the remote program; the app's ctrl
        // shortcuts are switched off inside the terminal.
        cx.bind_keys([
            KeyBinding::new("ctrl-shift-c", Copy, terminal),
            KeyBinding::new("ctrl-shift-v", Paste, terminal),
            KeyBinding::new("ctrl-shift-a", SelectAll, terminal),
            KeyBinding::new("ctrl-shift-k", Clear, terminal),
            KeyBinding::new("ctrl-=", IncreaseFontSize, terminal),
            KeyBinding::new("ctrl-+", IncreaseFontSize, terminal),
            KeyBinding::new("ctrl--", DecreaseFontSize, terminal),
            KeyBinding::new("ctrl-0", ResetFontSize, terminal),
            KeyBinding::new("ctrl-shift-f", Find, terminal),
            KeyBinding::new("ctrl-shift-w", CloseTab, workspace),
            KeyBinding::new("ctrl-pagedown", NextTab, workspace),
            KeyBinding::new("ctrl-pageup", PreviousTab, workspace),
            // Ctrl+K is the shell's below, but the palette (with the
            // focused terminal's snippets and Copy Key to Server) must
            // still open from the keyboard.
            KeyBinding::new("ctrl-shift-p", crate::actions::OpenPalette, terminal),
        ]);
        cx.bind_keys(
            [
                "ctrl-n",
                "ctrl-shift-n",
                "ctrl-1",
                "ctrl-2",
                "ctrl-3",
                "ctrl-,",
                "ctrl-f",
                "ctrl-k",
                "ctrl-shift-l",
            ]
            .map(|keys| KeyBinding::new(keys, gpui_kit::NoAction, terminal)),
        );
    }
}

/// The completion engine every terminal shares: built-in specs and the
/// user's, read once at startup.
struct CompletionEngine(std::sync::Arc<termon_suggest::Engine>);

impl Global for CompletionEngine {}

/// Reads the completion specs (logging files that can't be used).
fn init_completion(cx: &mut App) {
    let (specs, problems) = crate::core(cx).completion_specs();
    for problem in problems {
        tracing::warn!(file = %problem.file.display(), reason = %problem.reason, "completion spec skipped");
    }
    cx.set_global(CompletionEngine(std::sync::Arc::new(
        termon_suggest::Engine::new(specs),
    )));
}

/// The shared completion engine (the built-in one before `init`).
pub(super) fn completion_engine(cx: &App) -> std::sync::Arc<termon_suggest::Engine> {
    static DEFAULT: std::sync::OnceLock<std::sync::Arc<termon_suggest::Engine>> =
        std::sync::OnceLock::new();
    match cx.try_global::<CompletionEngine>() {
        Some(engine) => engine.0.clone(),
        None => DEFAULT.get_or_init(Default::default).clone(),
    }
}
