//! The Termon desktop interface, built on GPUI and GPUI Kit.
//!
//! The crate is organized by capability: `shell` composes the window, and each
//! feature module (`hosts`, `keys`, `snippets`, `settings`, …) owns its state, views and
//! dialogs. Feature modules talk to application services only through
//! [`termon_core`], never to storage directly.

pub mod actions;
mod agent;
mod assets;
mod editor;
mod feedback;
mod files;
mod fleet;
mod hosts;
mod keys;
mod os;
mod panes;
mod picker;
mod sessions;
mod settings;
mod shell;
mod snippets;
mod store;
mod sync;
mod theme;

use anyhow::Result;
use gpui_kit::component::TitleBar;
use gpui_kit::{App, AppContext as _, Bounds, TaskExt as _, WindowBounds, WindowOptions, px, size};
use termon_core::AppCore;

pub use assets::AppAssets;
pub use shell::Workspace;

/// Initializes GPUI Kit and Termon globals. Call once, inside `Application::run`,
/// before opening any window.
pub fn init(core: AppCore, cx: &mut App) -> Result<()> {
    gpui_kit::init(cx);
    theme::init(cx)?;
    let settings = core.settings().load_blocking()?;
    cx.set_global(CoreHandle(core));
    theme::load_user_themes(cx);
    settings::init(settings, cx);
    hosts::init(cx);
    keys::init(cx);
    snippets::init(cx);
    sync::init(cx);
    sessions::init(cx);
    agent::init(cx);
    editor::init(cx);
    panes::init(cx);
    shell::init(cx);
    actions::init(cx);
    Ok(())
}

/// The app's identifier everywhere: bundle id, Linux desktop entry, data folder.
pub const APP_ID: &str = "dev.termon.Termon";

/// Opens the main window.
pub fn open_main_window(cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(1200.), px(780.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        // Below this the sidebar and master–detail split stop working.
        window_min_size: Some(size(px(760.), px(480.))),
        // Wayland app id / X11 class: matches the Linux .desktop file.
        app_id: Some(APP_ID.into()),
        ..TitleBar::window_options()
    };
    gpui_kit::open_window(options, cx, |window, cx| {
        cx.new(|cx| Workspace::new(window, cx))
    })
    .detach_and_log_err(cx);
}

/// The application core, available to every view as a GPUI global.
pub(crate) struct CoreHandle(pub(crate) AppCore);

impl gpui_kit::Global for CoreHandle {}

pub(crate) fn core(cx: &App) -> &AppCore {
    &cx.global::<CoreHandle>().0
}

#[cfg(test)]
mod tests;
