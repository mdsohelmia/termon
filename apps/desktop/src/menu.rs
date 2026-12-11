//! The native application menu bar (macOS). Menu items dispatch the same
//! actions as buttons and key bindings.

use gpui_kit::component::input::{Copy, Cut, Paste, Redo, SelectAll, Undo};
use gpui_kit::{App, Menu, MenuItem};
use termon_ui::actions::{
    CopyKeyToServer, EqualizePanes, FocusDown, FocusLeft, FocusRight, FocusSearch, FocusUp,
    NewGroup, NewHost, OpenPalette, OpenSettings, Quit, RunSnippet, RunSnippetOnAllPanes,
    ShowFavorites, ShowFiles, ShowHosts, ShowKeys, ShowSnippets, SplitDown, SplitRight,
    ToggleTheme, ZoomPane,
};

pub fn install(cx: &mut App) {
    cx.set_menus(vec![
        Menu {
            name: "Termon".into(),
            items: vec![
                MenuItem::action("Settings…", OpenSettings),
                MenuItem::separator(),
                MenuItem::action("Quit Termon", Quit),
            ],
            disabled: false,
        },
        Menu {
            name: "File".into(),
            items: vec![
                MenuItem::action("New Host…", NewHost),
                MenuItem::action("New Group…", NewGroup),
            ],
            disabled: false,
        },
        Menu {
            name: "Edit".into(),
            items: vec![
                MenuItem::action("Undo", Undo),
                MenuItem::action("Redo", Redo),
                MenuItem::separator(),
                MenuItem::action("Cut", Cut),
                MenuItem::action("Copy", Copy),
                MenuItem::action("Paste", Paste),
                MenuItem::action("Select All", SelectAll),
                MenuItem::separator(),
                MenuItem::action("Find Hosts", FocusSearch),
            ],
            disabled: false,
        },
        Menu {
            name: "View".into(),
            items: vec![
                MenuItem::action("Hosts", ShowHosts),
                MenuItem::action("Favorites", ShowFavorites),
                MenuItem::action("Keys", ShowKeys),
                MenuItem::action("SFTP", ShowFiles),
                MenuItem::action("Snippets", ShowSnippets),
                MenuItem::separator(),
                MenuItem::action("Command Palette…", OpenPalette),
                MenuItem::action("Toggle Light/Dark Theme", ToggleTheme),
            ],
            disabled: false,
        },
        Menu {
            name: "Shell".into(),
            items: vec![
                MenuItem::action("Split Right", SplitRight),
                MenuItem::action("Split Down", SplitDown),
                MenuItem::separator(),
                MenuItem::action("Pane on the Left", FocusLeft),
                MenuItem::action("Pane on the Right", FocusRight),
                MenuItem::action("Pane Above", FocusUp),
                MenuItem::action("Pane Below", FocusDown),
                MenuItem::separator(),
                MenuItem::action("Zoom Pane", ZoomPane),
                MenuItem::action("Equalize Panes", EqualizePanes),
                MenuItem::separator(),
                MenuItem::action("Run Snippet…", RunSnippet),
                MenuItem::action("Run Snippet on All Panes…", RunSnippetOnAllPanes),
                MenuItem::separator(),
                MenuItem::action("Copy Public Key to Server…", CopyKeyToServer),
            ],
            disabled: false,
        },
    ]);
}
