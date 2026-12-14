//! Settings → AI agent: turn it on, how it asks, how it signs in, which
//! adapter runs, and hosts it may do less on (docs/AI_AGENT.md).

use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IndexPath, Selectable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonGroup, ButtonVariants as _},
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
    prelude::FluentBuilder as _,
};
use termon_settings::{AgentMode, AgentSettings, HostAccess, Settings};

use super::page::{SettingsPage, change, current, switch_item};

/// The page's own state: its text fields and whether a key is saved.
pub(crate) struct AgentSection {
    adapter: Entity<InputState>,
    claude: Entity<InputState>,
    api_key: Entity<InputState>,
    /// Commands the fleet agent never runs, one pattern per line.
    pub(super) forbidden: Entity<TextareaState>,
    /// A plan's largest batch after the canary.
    pub(super) batch: Entity<Choices>,
    /// How long a plan waits after the canary, at least.
    pub(super) wait: Entity<Choices>,
    /// `None` until the keyring answers.
    key_saved: Option<bool>,
    saving_key: bool,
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
            agent.claude_path,
            "Empty: the one that comes with the adapter".into(),
            window,
            cx,
        );
        let api_key = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("sk-ant-…")
        });
        let forbidden = cx.new(|cx| {
            let mut input = TextareaState::new(window, cx)
                .auto_grow(3, 8)
                .placeholder("e.g. helm uninstall");
            input.set_value(agent.fleet_forbidden.join("\n"), window, cx);
            input
        });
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
            cx.subscribe_in(
                &api_key,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        this.save_key(window, cx);
                    }
                },
            ),
        ];
        let mut this = Self {
            adapter,
            claude,
            api_key,
            forbidden,
            batch,
            wait,
            key_saved: None,
            saving_key: false,
            _subscriptions: subscriptions,
        };
        this.check_key(window, cx);
        this
    }

    /// Brings the plan selects in line with the saved settings.
    fn follow_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let agent = &current(cx).agent;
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

    fn check_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let task = crate::core(cx).agent().has_api_key();
        cx.spawn_in(window, async move |this, cx| {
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

    /// Saves the typed key, or forgets the saved one (`forget`).
    fn store_key(&mut self, key: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.saving_key = true;
        cx.notify();
        let saving = key.is_some();
        let task = crate::core(cx).agent().set_api_key(key);
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.saving_key = false;
                let note = match result {
                    Ok(()) => {
                        this.key_saved = Some(saving);
                        this.api_key
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        Notification::success(if saving {
                            "API key saved in the keychain."
                        } else {
                            "API key removed."
                        })
                    }
                    Err(error) => {
                        Notification::error(format!("Couldn’t change the API key. {error}"))
                    }
                };
                window.push_notification(note, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn save_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let key = self.api_key.read(cx).value().trim().to_owned();
        if !key.is_empty() && !self.saving_key {
            self.store_key(Some(key), window, cx);
        }
    }

    fn key_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let status = match self.key_saved {
            None => "Checking the keychain…",
            Some(true) => "A key is saved; the agent uses it.",
            Some(false) => "No key saved: your Claude sign-in is used.",
        };
        let typed = !self.api_key.read(cx).value().trim().is_empty();
        v_flex()
            .gap_1()
            .w_80()
            .child(
                div()
                    .id("agent-key-status")
                    .test_support()
                    .text_xs()
                    .text_color(muted)
                    .child(status),
            )
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.api_key).small().mask_toggle()),
                    )
                    .child(
                        Button::new("agent-key-save")
                            .outline()
                            .small()
                            .label("Save")
                            .loading(self.saving_key)
                            .disabled(!typed)
                            .on_click(cx.listener(|this, _, window, cx| this.save_key(window, cx))),
                    )
                    .when(self.key_saved == Some(true), |this| {
                        this.child(
                            Button::new("agent-key-remove")
                                .ghost()
                                .small()
                                .label("Remove")
                                .disabled(self.saving_key)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.store_key(None, window, cx)
                                })),
                        )
                    }),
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

    let key = SettingItem::new(
        "Anthropic API key",
        SettingField::render({
            let section = section.clone();
            move |_, _, cx| section.update(cx, |section, cx| section.key_row(cx))
        }),
    )
    .id("item-agent-api-key")
    .keywords(["sign in", "login", "anthropic", "token", "keychain"])
    .description(
        "Optional. Kept in the OS keychain and given only to the agent’s adapter when it \
         starts.",
    );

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
                        "Claude Code, beside the terminal (⌘⇧I). It runs on this computer and \
                         reaches a server only through Termon’s tools; commands and edits \
                         wait for your OK. What you write, and what its tools return, is \
                         sent to Anthropic.",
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
                .item(mode),
        )
        .group(
            SettingGroup::new()
                .title("Sign-in")
                .description(
                    "Claude Code uses your Claude account once you’ve signed in with \
                     claude /login in a terminal, or an API key saved here.",
                )
                .item(key),
        )
        .group({
            let group = SettingGroup::new()
                .title("Adapter")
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
