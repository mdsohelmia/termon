//! The agent panel: a conversation with an ACP agent about the tab's server,
//! beside the terminal. See `docs/AI_AGENT.md`.

mod diff;
mod options;
mod panel;
pub(crate) mod providers;
mod thread;

use gpui_kit::{App, KeyBinding};

pub(crate) use panel::{AgentPanel, AgentPanelEvent, Question, question_message};

#[cfg(test)]
pub(crate) use diff::computed as diffs_computed;

/// A reviewed one-step plan over `hosts` (names, also their ids, all Ask),
/// waiting `wait` seconds after the canary.
#[cfg(test)]
pub(crate) fn reviewed_for_test(hosts: &[&str], wait: u64) -> termon_agent::Reviewed {
    let plan: termon_agent::Plan = serde_json::from_value(serde_json::json!({
        "title": "Reload nginx",
        "why": "The config changed on every web host.",
        "target": "tag:web",
        "steps": [{
            "name": "reload",
            "command": "systemctl reload nginx",
            "check": {"command": "systemctl is-active nginx"},
            "rollback": "systemctl restart nginx",
        }],
        "verify": {"command": "curl -fsS http://localhost/health"},
    }))
    .expect("a plan");
    let hosts = hosts
        .iter()
        .map(|name| termon_rollout::PlanHost {
            id: (*name).to_owned(),
            name: (*name).to_owned(),
            level: termon_agent::Level::Ask,
        })
        .collect();
    let limits = termon_rollout::Limits {
        max_batch: 5,
        canary_wait_secs: wait,
    };
    termon_rollout::review(plan, hosts, &limits, &[]).expect("a plan that passes review")
}

/// Key context of the focused agent panel.
pub(crate) const AGENT_CONTEXT: &str = "Agent";

gpui_kit::actions!(
    agent,
    [
        /// Show or hide the agent panel beside the terminal.
        ToggleAgent,
        /// Allow what the oldest open card asks.
        AllowAction,
        /// Allow it, and the same command again, for the thread.
        AllowAlways,
        /// Deny what the oldest open card asks.
        DenyAction,
        /// Ask the agent to explain the terminal's selection (or screen).
        ExplainThis,
        /// Ask the agent what went wrong in the selection (or screen) and
        /// how to fix it.
        FixThis,
    ]
);

pub(crate) fn init(cx: &mut App) {
    let key = if cfg!(target_os = "macos") {
        "cmd-shift-i"
    } else {
        "ctrl-shift-i"
    };
    for context in [crate::sessions::TERMINAL_CONTEXT, AGENT_CONTEXT] {
        cx.bind_keys([KeyBinding::new(key, ToggleAgent, Some(context))]);
    }
    // Debug builds bind GPUI Kit's inspector to Ctrl+Shift+I outside macOS,
    // in no context, which outranks the agent's key inside the panel (its
    // message box): the inspector opened instead of the panel closing.
    #[cfg(debug_assertions)]
    if !cfg!(target_os = "macos") {
        use gpui_kit::Action as _;
        use gpui_kit::component::ToggleInspector;
        cx.bind_keys([
            KeyBinding::new(
                "ctrl-shift-i",
                gpui_kit::Unbind(ToggleInspector.name().into()),
                None,
            ),
            KeyBinding::new("ctrl-alt-shift-i", ToggleInspector, None),
        ]);
    }
    let mac = cfg!(target_os = "macos");
    let ctx = Some(AGENT_CONTEXT);
    cx.bind_keys([
        KeyBinding::new(if mac { "cmd-y" } else { "ctrl-y" }, AllowAction, ctx),
        KeyBinding::new(
            if mac { "cmd-alt-y" } else { "ctrl-alt-y" },
            AllowAlways,
            ctx,
        ),
        KeyBinding::new(
            if mac { "cmd-alt-z" } else { "ctrl-alt-z" },
            DenyAction,
            ctx,
        ),
    ]);
}
