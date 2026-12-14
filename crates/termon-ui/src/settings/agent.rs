//! Settings → AI agent: turn it on, how it asks, how it signs in, which
//! adapter runs, and hosts it may do less on (docs/AI_AGENT.md).

use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme as _, IndexPath, Selectable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonGroup, ButtonVariant, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
    notification::Notification,
    select::{Select, SelectEvent, SelectState},
    setting::{SettingField, SettingGroup, SettingItem, SettingPage},
    v_flex,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, Styled as _, Subscription, WeakEntity, Window, div,
};
use termon_settings::{AgentMode, AgentProvider, AgentSettings, CustomAgent, HostAccess, Settings};

use crate::agent::providers::{CUSTOM_WARNING, agent_name, custom_trusted, offered};

use super::page::{SettingsPage, change, current, switch_item};

/// The page's own state: its text fields and whether a key is saved.
pub(crate) struct AgentSection {
    /// Which agent new tab threads run.
    pub(super) agent: Entity<Choices>,
    /// The agents `agent` offers, in its order.
    pub(super) agents: Vec<(AgentProvider, SharedString)>,
    /// The user's own ACP agent.
    pub(super) custom_name: Entity<InputState>,
    pub(super) custom_command: Entity<InputState>,
    /// One argument per line.
    pub(super) custom_args: Entity<TextareaState>,
    /// One `KEY=VALUE` per line.
    pub(super) custom_env: Entity<TextareaState>,
    adapter: Entity<InputState>,
    claude: Entity<InputState>,
    /// Commands the fleet agent never runs, one pattern per line.
    pub(super) forbidden: Entity<TextareaState>,
    /// A plan's largest batch after the canary.
    pub(super) batch: Entity<Choices>,
    /// How long a plan waits after the canary, at least.
    pub(super) wait: Entity<Choices>,
    /// An API key an older Termon saved is still in the keyring; `None`
    /// until the keyring answers.
    key_saved: Option<bool>,
    forgetting_key: bool,
    _subscriptions: Vec<Subscription>,
}

type Choices = SelectState<Vec<SharedString>>;

/// Batch sizes offered for fleet plans.
const BATCH_CHOICES: [(usize, &str); 6] = [
    (1, "1"),
    (2, "2"),
    (3, "3"),
    (5, "5"),
    (10, "10"),
    (20, "20"),
];

/// Canary waits offered for fleet plans, in seconds.
const WAIT_CHOICES: [(u64, &str); 6] = [
    (0, "0 s"),
    (30, "30 s"),
    (60, "1 min"),
    (120, "2 min"),
    (300, "5 min"),
    (600, "10 min"),
];

/// The choice shown for `value`: the first at least as large, else the last.
fn choice_label<T: PartialOrd + Copy>(choices: &[(T, &'static str)], value: T) -> SharedString {
    let (_, label) = choices
        .iter()
        .find(|(choice, _)| *choice >= value)
        .unwrap_or(&choices[choices.len() - 1]);
    SharedString::from(*label)
}

/// A select over `choices`, showing `value`.
fn choices_select<T: PartialOrd + Copy>(
    choices: &[(T, &'static str)],
    value: T,
    window: &mut Window,
    cx: &mut Context<AgentSection>,
) -> Entity<Choices> {
    let names: Vec<SharedString> = choices
        .iter()
        .map(|(_, l)| SharedString::from(*l))
        .collect();
    let shown = choice_label(choices, value);
    let selected = names.iter().position(|name| *name == shown).unwrap_or(0);
    cx.new(|cx| SelectState::new(names, Some(IndexPath::default().row(selected)), window, cx))
}

/// The value of the choice labelled `label`.
fn choice_value<T: Copy>(choices: &[(T, &'static str)], label: &str) -> Option<T> {
    choices.iter().find(|(_, l)| *l == label).map(|(v, _)| *v)
}

/// A path field's text as a setting: empty means the default.
fn path(input: &Entity<InputState>, cx: &App) -> Option<String> {
    let value = input.read(cx).value().trim().to_owned();
    (!value.is_empty()).then_some(value)
}

/// The agents offered for tab threads, named.
fn agent_choices(agent: &AgentSettings) -> Vec<(AgentProvider, SharedString)> {
    offered(agent, false)
        .into_iter()
        .map(|p| (p, SharedString::from(agent_name(p, agent))))
        .collect()
}

/// The agent shown as chosen: the saved one if it's offered, else Claude Code.
fn chosen(agent: &AgentSettings) -> AgentProvider {
    if offered(agent, false).contains(&agent.provider) {
        agent.provider
    } else {
        AgentProvider::Claude
    }
}

/// Trimmed, blank lines dropped.
fn lines(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

/// `KEY=VALUE` lines; others are dropped.
fn pairs(text: &str) -> Vec<(String, String)> {
    lines(text)
        .into_iter()
        .filter_map(|line| {
            let (key, value) = line.split_once('=')?;
            let key = key.trim();
            (!key.is_empty() && !key.contains(char::is_whitespace))
                .then(|| (key.to_owned(), value.trim().to_owned()))
        })
        .collect()
}

/// A field of the user's own agent was left: it's saved.
fn save_custom_on_leave<T>(
    this: &mut AgentSection,
    _: &Entity<T>,
    event: &InputEvent,
    window: &mut Window,
    cx: &mut Context<AgentSection>,
) {
    if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
        this.save_custom(window, cx);
    }
}

impl AgentSection {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let agent = current(cx).agent.clone();
        let field = |value: Option<String>,
                     placeholder: String,
                     window: &mut Window,
                     cx: &mut Context<Self>| {
            cx.new(|cx| {
                let mut input = InputState::new(window, cx).placeholder(placeholder);
                if let Some(value) = value {
                    input.set_value(value, window, cx);
                }
                input
            })
        };
        let adapter = field(
            agent.adapter_paths.get("claude").cloned(),
            format!(
                "Empty: npx {}@{}",
                termon_agent::ADAPTER_PACKAGE,
                termon_agent::ADAPTER_VERSION
            ),
            window,
            cx,
        );
        let claude = field(
            agent.claude_path.clone(),
            "Empty: the one that comes with the adapter".into(),
            window,
            cx,
        );
        let forbidden = cx.new(|cx| {
            let mut input = TextareaState::new(window, cx)
                .auto_grow(3, 8)
                .placeholder("e.g. helm uninstall");
            input.set_value(agent.fleet_forbidden.join("\n"), window, cx);
            input
        });
        let agents = agent_choices(&agent);
        let agent_select = {
            let names: Vec<SharedString> = agents.iter().map(|(_, n)| n.clone()).collect();
            let selected = agents.iter().position(|(p, _)| *p == chosen(&agent));
            cx.new(|cx| {
                SelectState::new(
                    names,
                    selected.map(|row| IndexPath::default().row(row)),
                    window,
                    cx,
                )
            })
        };
        let custom_name = field(
            Some(agent.custom.name.clone()).filter(|v| !v.is_empty()),
            "Custom agent".into(),
            window,
            cx,
        );
        let custom_command = field(
            Some(agent.custom.command.clone()).filter(|v| !v.is_empty()),
            "e.g. /usr/local/bin/my-agent".into(),
            window,
            cx,
        );
        let text_box = |value: String,
                        placeholder: &'static str,
                        window: &mut Window,
                        cx: &mut Context<Self>| {
            cx.new(|cx| {
                let mut input = TextareaState::new(window, cx)
                    .auto_grow(2, 6)
                    .placeholder(placeholder);
                input.set_value(value, window, cx);
                input
            })
        };
        let custom_args = text_box(agent.custom.args.join("\n"), "e.g. --acp", window, cx);
        let custom_env = text_box(
            agent
                .custom
                .env
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("\n"),
            "e.g. MY_AGENT_HOME=/opt/my-agent",
            window,
            cx,
        );
        let batch = choices_select(&BATCH_CHOICES, agent.fleet_max_batch, window, cx);
        let wait = choices_select(&WAIT_CHOICES, agent.fleet_canary_wait_secs, window, cx);
        let on_path = |set: fn(&mut Settings, Option<String>)| {
            move |_: &mut Self,
                  input: &Entity<InputState>,
                  event: &InputEvent,
                  window: &mut Window,
                  cx: &mut Context<Self>| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    let value = path(input, cx);
                    let before = current(cx).clone();
                    let mut after = before.clone();
                    set(&mut after, value.clone());
                    if after != before {
                        super::change(move |s| set(s, value), window, cx);
                        crate::core(cx).agent().restart_adapter();
                    }
                }
            }
        };
        let subscriptions = vec![
            cx.subscribe_in(&custom_name, window, save_custom_on_leave),
            cx.subscribe_in(&custom_command, window, save_custom_on_leave),
            cx.subscribe_in(&custom_args, window, save_custom_on_leave),
            cx.subscribe_in(&custom_env, window, save_custom_on_leave),
            cx.subscribe_in(
                &agent_select,
                window,
                |this, _, event: &SelectEvent<Vec<SharedString>>, window, cx| {
                    if let SelectEvent::Confirm(Some(label)) = event {
                        this.pick_agent(label, window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &adapter,
                window,
                on_path(|s, path| match path {
                    Some(path) => {
                        s.agent.adapter_paths.insert("claude".into(), path);
                    }
                    None => {
                        s.agent.adapter_paths.remove("claude");
                    }
                }),
            ),
            cx.subscribe_in(
                &claude,
                window,
                on_path(|s, path| s.agent.claude_path = path),
            ),
            cx.subscribe_in(
                &forbidden,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::Blur) {
                        this.save_forbidden(window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &batch,
                window,
                |_, _, event: &SelectEvent<Vec<SharedString>>, window, cx| {
                    if let SelectEvent::Confirm(Some(label)) = event
                        && let Some(n) = choice_value(&BATCH_CHOICES, label)
                        && n != current(cx).agent.fleet_max_batch
                    {
                        super::change(move |s| s.agent.fleet_max_batch = n, window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &wait,
                window,
                |_, _, event: &SelectEvent<Vec<SharedString>>, window, cx| {
                    if let SelectEvent::Confirm(Some(label)) = event
                        && let Some(secs) = choice_value(&WAIT_CHOICES, label)
                        && secs != current(cx).agent.fleet_canary_wait_secs
                    {
                        super::change(move |s| s.agent.fleet_canary_wait_secs = secs, window, cx);
                    }
                },
            ),
            // Resets and other windows change them too.
            cx.observe_in(
                &crate::settings::SettingsModel::global(cx),
                window,
                |this, _, window, cx| this.follow_settings(window, cx),
            ),
        ];
        let mut this = Self {
            agent: agent_select,
            agents,
            custom_name,
            custom_command,
            custom_args,
            custom_env,
            adapter,
            claude,
            forbidden,
            batch,
            wait,
            key_saved: None,
            forgetting_key: false,
            _subscriptions: subscriptions,
        };
        this.check_key(cx);
        this
    }

    /// Brings the plan selects in line with the saved settings.
    fn follow_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let agent = &current(cx).agent.clone();
        let agents = agent_choices(agent);
        if agents != self.agents {
            let names: Vec<SharedString> = agents.iter().map(|(_, n)| n.clone()).collect();
            self.agent
                .update(cx, |state, cx| state.set_items(names, window, cx));
            self.agents = agents;
        }
        self.show_agent(chosen(agent), window, cx);
        let batch = choice_label(&BATCH_CHOICES, agent.fleet_max_batch);
        let wait = choice_label(&WAIT_CHOICES, agent.fleet_canary_wait_secs);
        for (select, label) in [(&self.batch, batch), (&self.wait, wait)] {
            select.update(cx, |state, cx| {
                if state.selected_value() != Some(&label) {
                    state.set_selected_value(&label, window, cx);
                }
            });
        }
    }

    /// The agent select shows `provider`.
    fn show_agent(&self, provider: AgentProvider, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, name)) = self.agents.iter().find(|(p, _)| *p == provider) else {
            return;
        };
        self.agent.update(cx, |state, cx| {
            if state.selected_value() != Some(name) {
                state.set_selected_value(name, window, cx);
            }
        });
    }

    /// The user picked an agent. Their own asks once per command first.
    fn pick_agent(&mut self, label: &SharedString, window: &mut Window, cx: &mut Context<Self>) {
        let Some(&(provider, _)) = self.agents.iter().find(|(_, n)| n == label) else {
            return;
        };
        let agent = current(cx).agent.clone();
        if provider == agent.provider {
            return;
        }
        if provider != AgentProvider::Custom || custom_trusted(&agent) {
            super::change(move |s| s.agent.provider = provider, window, cx);
            return;
        }
        // Not yet: the select shows the saved agent until the OK.
        self.show_agent(chosen(&agent), window, cx);
        let command = agent.custom.trust_key();
        let title = format!("Use {}?", agent_name(AgentProvider::Custom, &agent));
        window.open_alert_dialog(cx, move |alert, _, _| {
            let command = command.clone();
            alert
                .title(title.clone())
                .description(CUSTOM_WARNING)
                .confirm()
                .ok_text("Use it")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, window, cx| {
                    let command = command.clone();
                    super::change(
                        move |s| {
                            if !s.agent.custom_trusted.contains(&command) {
                                s.agent.custom_trusted.push(command);
                            }
                            s.agent.provider = AgentProvider::Custom;
                        },
                        window,
                        cx,
                    );
                    true
                })
        });
    }

    /// Saves the user's own agent from its fields.
    fn save_custom(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let custom = CustomAgent {
            name: self.custom_name.read(cx).value().trim().to_owned(),
            command: self.custom_command.read(cx).value().trim().to_owned(),
            args: lines(&self.custom_args.read(cx).value()),
            env: pairs(&self.custom_env.read(cx).value()),
        };
        if custom != current(cx).agent.custom {
            super::change(move |s| s.agent.custom = custom, window, cx);
            crate::core(cx).agent().restart_adapter();
        }
    }

    /// One pattern per line, trimmed, blank lines dropped.
    fn save_forbidden(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let patterns: Vec<String> = self
            .forbidden
            .read(cx)
            .value()
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect();
        if patterns != current(cx).agent.fleet_forbidden {
            super::change(move |s| s.agent.fleet_forbidden = patterns, window, cx);
        }
    }

    pub(super) fn check_key(&mut self, cx: &mut Context<Self>) {
        let task = crate::core(cx).agent().has_saved_api_key();
        cx.spawn(async move |this, cx| {
            let saved = task.await.unwrap_or_else(|error| {
                tracing::warn!(%error, "couldn't read the agent's API key");
                false
            });
            let _ = this.update(cx, |this, cx| {
                this.key_saved = Some(saved);
                cx.notify();
            });
        })
        .detach();
    }

    /// Asks, then deletes the key an older Termon saved.
    fn forget_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let this = this.clone();
            alert
                .title("Forget the saved API key?")
                .description(
                    "Termon no longer gives agents an API key: each uses its own sign-in. \
                     This deletes the key from the OS keychain.",
                )
                .confirm()
                .ok_text("Forget")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.delete_key(window, cx));
                    true
                })
        });
    }

    fn delete_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.forgetting_key = true;
        cx.notify();
        let task = crate::core(cx).agent().forget_api_key();
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.forgetting_key = false;
                match result {
                    Ok(()) => {
                        this.key_saved = Some(false);
                        window.push_notification(Notification::success("API key forgotten."), cx);
                    }
                    Err(error) => window.push_notification(
                        Notification::error(format!("Couldn’t forget the API key. {error}")),
                        cx,
                    ),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn key_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        if self.key_saved != Some(true) {
            return div().into_any_element();
        }
        v_flex()
            .gap_1()
            .w_80()
            .child(
                div()
                    .id("agent-key-status")
                    .test_support()
                    .text_xs()
                    .text_color(muted)
                    .child("An older Termon saved an API key in the keychain. It isn’t used."),
            )
            .child(
                Button::new("agent-forget-key")
                    .outline()
                    .small()
                    .label("Forget the saved API key")
                    .loading(self.forgetting_key)
                    .on_click(cx.listener(|this, _, window, cx| this.forget_key(window, cx))),
            )
            .into_any_element()
    }
}

/// The level a tag gives its hosts, as the fleet names it.
fn tag_level_label(access: HostAccess) -> &'static str {
    match access {
        HostAccess::Full => "Ask",
        HostAccess::ReadOnly => "Read-only",
        HostAccess::Off => "Off",
        HostAccess::Autonomous => "Autonomous",
    }
}

/// Every tag in use, lower-cased, sorted, once.
fn tags_in_use(cx: &App) -> Vec<String> {
    let mut tags: Vec<String> = crate::hosts::HostStore::global(cx)
        .read(cx)
        .hosts()
        .iter()
        .flat_map(|host| host.tags.iter())
        .map(|tag| tag.trim().to_lowercase())
        .filter(|tag| !tag.is_empty())
        .collect();
    tags.sort();
    tags.dedup();
    tags
}

/// A level for each tag in use.
fn tags_body(cx: &App) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let tags = tags_in_use(cx);
    if tags.is_empty() {
        return div()
            .id("agent-tags")
            .test_support()
            .text_xs()
            .text_color(muted)
            .child("No host has a tag yet.")
            .into_any_element();
    }
    let rows: Vec<AnyElement> = tags
        .into_iter()
        .map(|tag| {
            let chosen = current(cx).agent.tag_access(&tag);
            let menu = {
                let tag = tag.clone();
                move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
                    [
                        HostAccess::Full,
                        HostAccess::ReadOnly,
                        HostAccess::Off,
                        HostAccess::Autonomous,
                    ]
                    .into_iter()
                    .fold(menu, |menu, access| {
                        let tag = tag.clone();
                        menu.item(
                            PopupMenuItem::new(tag_level_label(access))
                                .checked(access == chosen)
                                .on_click(move |_, window, cx| {
                                    let tag = tag.clone();
                                    crate::settings::change(
                                        move |s| s.agent.set_tag_access(&tag, access),
                                        window,
                                        cx,
                                    );
                                }),
                        )
                    })
                }
            };
            h_flex()
                .id(SharedString::from(format!("agent-tag-{tag}")))
                .w_full()
                .gap_2()
                .py_1()
                .child(div().flex_1().text_sm().child(tag.clone()))
                .child(
                    Button::new(SharedString::from(format!("agent-tag-{tag}-level")))
                        .outline()
                        .xsmall()
                        .label(tag_level_label(chosen))
                        .dropdown_caret(true)
                        .dropdown_menu(menu),
                )
                .into_any_element()
        })
        .collect();
    v_flex()
        .id("agent-tags")
        .test_support()
        .w_full()
        .children(rows)
        .child(div().pt_1().text_xs().text_color(muted).child(
            "A host’s own level wins over its tags; with several tags, the \
                     strictest applies. Autonomous only matters to the Fleet agent.",
        ))
        .into_any_element()
}

/// The hosts that may do less than everything, with a way back.
fn hosts_body(page: &WeakEntity<SettingsPage>, cx: &App) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let restricted: Vec<(String, HostAccess)> = current(cx)
        .agent
        .hosts
        .iter()
        .map(|(id, access)| (id.clone(), *access))
        .collect();
    if restricted.is_empty() {
        return div()
            .id("agent-hosts")
            .test_support()
            .text_xs()
            .text_color(muted)
            .child(
                "Every host allows the agent full access. Make one read-only or turn the \
                 agent off for it from the access menu under the agent’s message box.",
            )
            .into_any_element();
    }
    let hosts = crate::hosts::HostStore::global(cx).read(cx);
    let rows: Vec<AnyElement> = restricted
        .into_iter()
        .map(|(id, access)| {
            let name = hosts
                .hosts()
                .iter()
                .find(|h| h.id.to_string() == id)
                .map(|h| h.name.clone())
                .unwrap_or_else(|| "A deleted host".into());
            let page = page.clone();
            let reset = id.clone();
            h_flex()
                .id(SharedString::from(format!("agent-host-{id}")))
                .w_full()
                .gap_2()
                .py_1()
                .child(div().flex_1().text_sm().child(name))
                .child(div().text_xs().text_color(muted).child(match access {
                    HostAccess::ReadOnly => "Read-only",
                    HostAccess::Off => "Off",
                    HostAccess::Full => "Full access",
                    HostAccess::Autonomous => "Autonomous",
                }))
                .child(
                    Button::new(SharedString::from(format!("agent-host-allow-{id}")))
                        .ghost()
                        .xsmall()
                        .label("Allow full access")
                        .on_click(move |_, window, cx| {
                            let id = reset.clone();
                            change(
                                &page,
                                move |s| s.agent.set_access(&id, HostAccess::Full),
                                window,
                                cx,
                            )
                        }),
                )
                .into_any_element()
        })
        .collect();
    v_flex()
        .id("agent-hosts")
        .test_support()
        .w_full()
        .children(rows)
        .into_any_element()
}

/// One of the fleet plan limits: a select, with a reset.
#[allow(clippy::too_many_arguments)]
fn plan_item(
    section: &Entity<AgentSection>,
    page: &WeakEntity<SettingsPage>,
    title: &'static str,
    id: &'static str,
    select: fn(&AgentSection) -> &Entity<Choices>,
    changed: fn(&AgentSettings) -> bool,
    reset: fn(&mut AgentSettings),
    description: &'static str,
) -> SettingItem {
    let section = section.clone();
    let page = page.clone();
    SettingItem::new(
        title,
        SettingField::render(move |_, _, cx| {
            div()
                .id(id)
                .test_support()
                .child(Select::new(select(section.read(cx))).small().w_32())
        })
        .on_reset(
            move |cx| changed(&current(cx).agent),
            move |window, cx| change(&page, |s| reset(&mut s.agent), window, cx),
        ),
    )
    .keywords(["plan", "batch", "canary", "rollout", "wait", "fleet"])
    .description(description)
}

pub(super) fn agent_page(
    section: &Entity<AgentSection>,
    page: &WeakEntity<SettingsPage>,
    cx: &App,
) -> SettingPage {
    let mode = SettingItem::new(
        "Approvals",
        SettingField::render({
            let page = page.clone();
            move |_, _, cx| {
                let page = page.clone();
                let chosen = current(cx).agent.mode;
                ButtonGroup::new("agent-mode-default")
                    .outline()
                    .small()
                    .child(
                        Button::new("agent-mode-auto-read")
                            .label("Auto-read")
                            .selected(chosen == AgentMode::AutoRead),
                    )
                    .child(
                        Button::new("agent-mode-ask-all")
                            .label("Ask always")
                            .selected(chosen == AgentMode::AskAll),
                    )
                    .on_click(move |clicked: &Vec<usize>, window, cx| {
                        let mode = match clicked.first() {
                            Some(0) => AgentMode::AutoRead,
                            Some(_) => AgentMode::AskAll,
                            None => return,
                        };
                        change(&page, move |s| s.agent.mode = mode, window, cx);
                    })
            }
        }),
    )
    .id("item-agent-mode")
    .keywords(["permissions", "ask", "approve", "read"])
    .description(
        "How a new thread asks. Auto-read: reading a file or folder asks once, then \
         is allowed; every command and edit asks. Ask always: everything asks.",
    );

    // Only while a key an older Termon saved is still in the keychain.
    let key = (section.read(cx).key_saved == Some(true)).then(|| {
        SettingItem::new(
            "Saved API key",
            SettingField::render({
                let section = section.clone();
                move |_, _, cx| {
                    div()
                        .id("agent-key-row")
                        .test_support()
                        .child(section.update(cx, |section, cx| section.key_row(cx)))
                }
            }),
        )
        .id("item-agent-api-key")
        .keywords(["sign in", "login", "anthropic", "token", "keychain"])
        .description("Saved by an older Termon. Agents use their own sign-in now.")
    });

    let path_item = |title: &'static str,
                     id: &'static str,
                     input: fn(&AgentSection) -> &Entity<InputState>,
                     description: &'static str| {
        let section = section.clone();
        SettingItem::new(
            title,
            SettingField::render(move |_, _, cx| {
                Input::new(input(section.read(cx))).small().w_80()
            }),
        )
        .id(id)
        .keywords(["adapter", "acp", "npx", "path", "claude"])
        .description(description)
    };
    let agent_item = SettingItem::new(
        "Agent",
        SettingField::render({
            let section = section.clone();
            move |_, _, cx| {
                div()
                    .id("agent-provider-select")
                    .test_support()
                    .w_80()
                    .child(Select::new(&section.read(cx).agent).small())
            }
        }),
    )
    .id("item-agent-provider")
    .keywords([
        "agent", "provider", "claude", "acp", "custom", "codex", "gemini",
    ])
    .description(
        "Which agent new threads run; each thread can pick another. Every agent uses its \
         own sign-in.",
    );
    let custom_input = |title: &'static str,
                        id: &'static str,
                        input: fn(&AgentSection) -> &Entity<InputState>,
                        description: &'static str| {
        let section = section.clone();
        SettingItem::new(
            title,
            SettingField::render(move |_, _, cx| {
                Input::new(input(section.read(cx))).small().w_80()
            }),
        )
        .id(id)
        .keywords(["agent", "custom", "acp", "command"])
        .description(description)
    };
    let custom_text = |title: &'static str,
                       id: &'static str,
                       input: fn(&AgentSection) -> &Entity<TextareaState>,
                       description: &'static str| {
        let section = section.clone();
        SettingItem::new(
            title,
            SettingField::render(move |_, _, cx| {
                div()
                    .id(id)
                    .test_support()
                    .w_80()
                    .child(Textarea::new(input(section.read(cx))).small())
            }),
        )
        .keywords(["agent", "custom", "acp", "arguments", "environment"])
        .description(description)
    };
    let override_note = std::env::var_os(termon_core::ADAPTER_ENV).map(|_| {
        SettingItem::render(|_, _, cx| {
            div()
                .text_xs()
                .text_color(cx.theme().warning)
                .child(format!(
                    "{} is set, so the adapter it names runs instead.",
                    termon_core::ADAPTER_ENV
                ))
        })
    });

    SettingPage::new("AI agent")
        .icon(Lucide::Sparkles)
        .group(
            SettingGroup::new()
                .item(
                    switch_item(
                        page,
                        "agent-enabled",
                        "Turn on the AI agent",
                        "An AI agent beside the terminal (⌘⇧I). It runs on this computer and \
                         reaches a server only through Termon’s tools; commands and edits \
                         wait for your OK. What you write, and what its tools return, is \
                         sent to the agent’s provider (Anthropic, for Claude Code).",
                        |s| s.agent.enabled,
                        |s, on| s.agent.enabled = on,
                    )
                    .keywords([
                        "ai",
                        "claude",
                        "assistant",
                        "llm",
                        "anthropic",
                    ]),
                )
                .item(agent_item)
                .item(mode),
        )
        .group(
            SettingGroup::new()
                .title("Sign-in")
                .item(
                    SettingItem::render(|_, _, cx| {
                        div()
                            .id("agent-sign-in-note")
                            .test_support()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(
                                "Termon doesn’t sign in to any agent or keep its keys. Each \
                                 uses its own sign-in: for Claude Code, run claude in a \
                                 terminal and sign in.",
                            )
                    })
                    .keywords([
                        "sign in",
                        "login",
                        "anthropic",
                        "api key",
                        "token",
                    ]),
                )
                .items(key),
        )
        .group(
            SettingGroup::new()
                .title("Your own agent")
                .description(
                    "Any agent that speaks the Agent Client Protocol (ACP). Termon can’t \
                     switch off its own tools, so it asks once before the agent first \
                     runs, and it never runs in Fleet. Stored in settings, not the keyring.",
                )
                .item(custom_input(
                    "Name",
                    "item-agent-custom-name",
                    |s| &s.custom_name,
                    "Shown in the agent panel.",
                ))
                .item(custom_input(
                    "Command",
                    "item-agent-custom-command",
                    |s| &s.custom_command,
                    "The program to start, e.g. its full path.",
                ))
                .item(custom_text(
                    "Arguments",
                    "agent-custom-args",
                    |s| &s.custom_args,
                    "One per line.",
                ))
                .item(custom_text(
                    "Environment",
                    "agent-custom-env",
                    |s| &s.custom_env,
                    "One KEY=VALUE per line. Plain text in settings: don’t put keys here.",
                )),
        )
        .group({
            let group = SettingGroup::new()
                .title("Claude Code adapter")
                .description(
                    "The agent runs through the Claude Code adapter for the Agent Client \
                     Protocol (ACP). Changes apply to the next thread.",
                )
                .item(path_item(
                    "Adapter",
                    "item-agent-adapter",
                    |s| &s.adapter,
                    "An installed claude-agent-acp. Empty fetches the tested version with npx \
                     (needs Node.js).",
                ))
                .item(path_item(
                    "Claude Code",
                    "item-agent-claude",
                    |s| &s.claude,
                    "Your own claude executable, to use its version and sign-in.",
                ));
            match override_note {
                Some(note) => group.item(note),
                None => group,
            }
        })
        .group(
            SettingGroup::new().title("Hosts").item(
                SettingItem::render({
                    let page = page.clone();
                    move |_, _, cx| hosts_body(&page, cx)
                })
                .keywords(["read-only", "read only", "off", "access", "host"]),
            ),
        )
        .group(SettingGroup::new().title("Fleet levels by tag").item(
            SettingItem::render(|_, _, cx| tags_body(cx)).keywords([
                "tag",
                "fleet",
                "autonomous",
                "ask",
                "read-only",
                "off",
            ]),
        ))
        .group(
            SettingGroup::new()
                .title("Fleet plans")
                .item(plan_item(
                    section,
                    page,
                    "Largest batch",
                    "agent-fleet-batch",
                    |s| &s.batch,
                    |a| a.fleet_max_batch != AgentSettings::default().fleet_max_batch,
                    |a| a.fleet_max_batch = AgentSettings::default().fleet_max_batch,
                    "Hosts a plan changes at once after the canary. Plans can choose fewer.",
                ))
                .item(plan_item(
                    section,
                    page,
                    "Canary wait",
                    "agent-fleet-wait",
                    |s| &s.wait,
                    |a| a.fleet_canary_wait_secs != AgentSettings::default().fleet_canary_wait_secs,
                    |a| a.fleet_canary_wait_secs = AgentSettings::default().fleet_canary_wait_secs,
                    "How long every plan waits after the first host before checking it again \
                     and going on. Plans may wait longer, not shorter.",
                )),
        )
        .group(
            SettingGroup::new().title("Never run").item(
                SettingItem::new(
                    "Forbidden commands",
                    SettingField::render({
                        let section = section.clone();
                        move |_, _, cx| {
                            div()
                                .id("agent-fleet-forbidden")
                                .test_support()
                                .w_80()
                                .child(Textarea::new(&section.read(cx).forbidden).small())
                        }
                    }),
                )
                .keywords(["forbidden", "never", "fleet", "block", "deny"])
                .description(
                    "The Fleet agent never runs a command matching one of these, even \
                     when a host is Autonomous. One pattern per line, e.g. helm uninstall.",
                ),
            ),
        )
}
