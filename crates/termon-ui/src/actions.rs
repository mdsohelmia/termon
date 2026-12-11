//! Application commands.
//!
//! Each command is modeled once as an action. Menu items, buttons and key
//! bindings dispatch the same action so their behavior cannot drift apart.

use gpui_kit::{App, KeyBinding};

/// Snippet commands, for the menu bar.
pub use crate::snippets::{RunSnippet, RunSnippetOnAllPanes};

/// Pane commands, for the menu bar.
pub use crate::panes::{
    EqualizePanes, FocusDown, FocusLeft, FocusRight, FocusUp, SplitDown, SplitRight, ZoomPane,
};

gpui_kit::actions!(
    termon,
    [
        /// Quit the application.
        Quit,
        /// Open the “New host” dialog.
        NewHost,
        /// Open the “New group” dialog.
        NewGroup,
        /// Show the Hosts destination.
        ShowHosts,
        /// Show the Favorites destination.
        ShowFavorites,
        ShowKeys,
        /// Show the SFTP destination.
        ShowFiles,
        /// Show the Snippets destination.
        ShowSnippets,
        /// Show the Settings destination.
        OpenSettings,
        /// Focus the host search field.
        FocusSearch,
        /// Open the command palette.
        OpenPalette,
        /// Switch between the light and dark theme.
        ToggleTheme,
        /// Add a saved public key to the focused server's authorized_keys.
        CopyKeyToServer,
    ]
);

/// Key context of the main window's workspace.
pub const WORKSPACE_CONTEXT: &str = "Workspace";

/// Platform key binding: `cmd` on macOS, `ctrl` elsewhere.
macro_rules! keys {
    ($rest:literal) => {
        if cfg!(target_os = "macos") {
            concat!("cmd-", $rest)
        } else {
            concat!("ctrl-", $rest)
        }
    };
}

pub(crate) fn init(cx: &mut App) {
    let ctx = Some(WORKSPACE_CONTEXT);
    cx.bind_keys([
        KeyBinding::new(keys!("q"), Quit, None),
        KeyBinding::new(keys!("n"), NewHost, ctx),
        KeyBinding::new(keys!("shift-n"), NewGroup, ctx),
        KeyBinding::new(keys!("1"), ShowHosts, ctx),
        KeyBinding::new(keys!("2"), ShowFavorites, ctx),
        KeyBinding::new(keys!("3"), ShowKeys, ctx),
        KeyBinding::new(keys!("4"), ShowFiles, ctx),
        KeyBinding::new(keys!("5"), ShowSnippets, ctx),
        KeyBinding::new(keys!(","), OpenSettings, ctx),
        KeyBinding::new(keys!("f"), FocusSearch, ctx),
        KeyBinding::new(keys!("k"), OpenPalette, ctx),
        KeyBinding::new(keys!("shift-l"), ToggleTheme, ctx),
    ]);
    cx.on_action(|_: &Quit, cx| cx.quit());
}
