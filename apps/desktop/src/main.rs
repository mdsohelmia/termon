//! Termon desktop entry point.

mod app;
mod menu;

use std::process::ExitCode;

fn main() -> ExitCode {
    init_logging();
    match app::run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error:#}");
            eprintln!("Termon couldn’t start: {error:#}");
            ExitCode::FAILURE
        }
    }
}

/// Logs to stderr. Filter with `RUST_LOG` (default: `info` for Termon crates,
/// `warn` elsewhere). Secrets are never passed to the logger, so no redaction
/// layer is needed yet; see SECURITY.md.
fn init_logging() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        tracing_subscriber::EnvFilter::new(
            "warn,termon=info,termon_core=info,termon_storage=info,termon_ui=info",
        )
    });
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();
}
