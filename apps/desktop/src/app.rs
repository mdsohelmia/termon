//! Application lifecycle: start the core, initialize the UI, open the window,
//! and shut the core down on quit.

use anyhow::{Context as _, Result};
use termon_core::AppCore;
use termon_platform::AppPaths;

use crate::menu;

pub fn run() -> Result<()> {
    let paths = AppPaths::resolve().context("resolving the data folder")?;
    let core = AppCore::start(paths).context("starting the application core")?;
    tracing::info!(data_dir = %core.paths().data_dir().display(), "core started");

    let startup_error = std::rc::Rc::new(std::cell::RefCell::new(None));
    gpui_kit::application()
        .with_assets(termon_ui::AppAssets)
        .run({
            let core = core.clone();
            let startup_error = startup_error.clone();
            move |cx| {
                if let Err(error) = termon_ui::init(core.clone(), cx) {
                    *startup_error.borrow_mut() = Some(error);
                    cx.quit();
                    return;
                }
                // Key bindings are registered by `init`; menus must come after
                // so they display the shortcuts.
                menu::install(cx);
                cx.on_app_quit(move |_| {
                    core.shutdown();
                    async {}
                })
                .detach();
                termon_ui::open_main_window(cx);
                cx.activate(true);
            }
        });

    match startup_error.borrow_mut().take() {
        Some(error) => Err(error.context("initializing the interface")),
        None => Ok(()),
    }
}
