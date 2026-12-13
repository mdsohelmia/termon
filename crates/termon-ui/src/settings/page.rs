use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, IndexPath, Selectable as _, Sizable as _,
    StyledExt as _, ThemeMode, WindowExt as _,
    button::{Button, ButtonGroup, ButtonVariants as _},
    group_box::GroupBoxVariant,
    h_flex,
    input::{Input, InputEvent, InputState},
    notification::Notification,
    select::{Select, SelectEvent, SelectState},
    setting::{
        SelectIndex, SettingField, SettingGroup, SettingItem, SettingPage,
        Settings as SettingsView, SettingsState,
    },
    switch::Switch,
    v_flex,
};
use gpui_kit::{
    App, AppContext as _, ClipboardItem, Context, Entity, FontWeight, InteractiveElement as _,
    IntoElement, ParentElement as _, PathPromptOptions, Render, SharedString, Styled as _,
    Subscription, Task, WeakEntity, Window, div, prelude::FluentBuilder as _, px,
};
use termon_core::CoreError;
use termon_settings::{AppearanceSettings, Settings, TerminalSettings, ThemePreference};

use super::SettingsModel;
use crate::theme;

type ThemeSelect = SelectState<Vec<SharedString>>;

/// The pages of Settings, in the order of its sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Section {
    Appearance,
    Terminal,
    Agent,
    Sync,
    Data,
}

impl Section {
    const ALL: [Section; 5] = [
        Section::Appearance,
        Section::Terminal,
        Section::Agent,
        Section::Sync,
        Section::Data,
    ];

    fn index(self) -> usize {
        Self::ALL.iter().position(|s| *s == self).unwrap_or(0)
    }
}

/// Settings destination: appearance, terminal, sync and data, one page each.
pub(crate) struct SettingsPage {
    model: Entity<SettingsModel>,
    /// The page on display and the search box of the sidebar.
    state: Entity<SettingsState>,
    light_theme: Entity<ThemeSelect>,
    dark_theme: Entity<ThemeSelect>,
    /// Warp's theme folder on this machine and how many themes it holds.
    warp_folder: Option<(std::path::PathBuf, usize)>,
    importing: bool,
    scrollback: Entity<ThemeSelect>,
    font_family: Entity<InputState>,
    agent: Entity<super::agent::AgentSection>,
    _subscriptions: Vec<Subscription>,
}

/// History lengths offered in Settings → Terminal.
const SCROLLBACK_CHOICES: [(u32, &str); 4] = [
    (1_000, "1,000 lines"),
    (10_000, "10,000 lines"),
    (50_000, "50,000 lines"),
    (100_000, "100,000 lines"),
];

/// The scrollback choice shown for `lines`.
fn scrollback_label(lines: usize) -> SharedString {
    let (_, label) = SCROLLBACK_CHOICES
        .iter()
        .find(|(choice, _)| *choice as usize >= lines)
        .unwrap_or(&SCROLLBACK_CHOICES[SCROLLBACK_CHOICES.len() - 1]);
    SharedString::from(*label)
}

/// The settings as they are now.
pub(super) fn current(cx: &App) -> &Settings {
    SettingsModel::global(cx).read(cx).settings()
}

/// Changes the settings from a control inside the page and reports a
/// failed save.
pub(super) fn change(
    page: &WeakEntity<SettingsPage>,
    edit: impl FnOnce(&mut Settings),
    window: &mut Window,
    cx: &mut App,
) {
    page.update(cx, |page, cx| page.save(edit, window, cx)).ok();
}

impl SettingsPage {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let model = SettingsModel::global(cx);
        let appearance = model.read(cx).settings().appearance.clone();
        let terminal = model.read(cx).settings().terminal.clone();

        let light_theme = Self::theme_select(ThemeMode::Light, &appearance.light_theme, window, cx);
        let dark_theme = Self::theme_select(ThemeMode::Dark, &appearance.dark_theme, window, cx);
        let scrollback = cx.new(|cx| {
            let names: Vec<SharedString> = SCROLLBACK_CHOICES
                .iter()
                .map(|(_, label)| SharedString::from(*label))
                .collect();
            let label = scrollback_label(terminal.scrollback());
            let selected = names.iter().position(|name| *name == label).unwrap_or(0);
            SelectState::new(names, Some(IndexPath::default().row(selected)), window, cx)
        });
        let font_family = cx.new(|cx| {
            let mut input =
                InputState::new(window, cx).placeholder(cx.theme().mono_font_family.clone());
            if let Some(family) = &terminal.font_family {
                input.set_value(family.clone(), window, cx);
            }
            input
        });

        let on_theme = |light: bool| {
            move |this: &mut Self,
                  _: &Entity<ThemeSelect>,
                  event: &SelectEvent<Vec<SharedString>>,
                  window: &mut Window,
                  cx: &mut Context<Self>| {
                if let SelectEvent::Confirm(Some(name)) = event {
                    let name = name.to_string();
                    this.save(
                        |s| {
                            if light {
                                s.appearance.light_theme = name;
                            } else {
                                s.appearance.dark_theme = name;
                            }
                        },
                        window,
                        cx,
                    );
                }
            }
        };
        let subscriptions = vec![
            cx.observe(&crate::sync::SyncModel::global(cx), |_, _, cx| cx.notify()),
            // Reset buttons, ⌘+/⌘− and other windows change settings too:
            // keep the controls that hold their own state in step.
            cx.observe_in(&model, window, |this, _, window, cx| {
                this.follow_settings(window, cx);
                cx.notify();
            }),
            cx.subscribe_in(&light_theme, window, on_theme(true)),
            cx.subscribe_in(&dark_theme, window, on_theme(false)),
            cx.subscribe_in(
                &scrollback,
                window,
                |this, _, event: &SelectEvent<Vec<SharedString>>, window, cx| {
                    if let SelectEvent::Confirm(Some(label)) = event
                        && let Some((lines, _)) = SCROLLBACK_CHOICES
                            .iter()
                            .find(|(_, l)| *l == label.as_ref())
                    {
                        let lines = *lines;
                        this.save(|s| s.terminal.scrollback = lines, window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &font_family,
                window,
                |this, input, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                        let family = input.read(cx).value().trim().to_owned();
                        let family = (!family.is_empty()).then_some(family);
                        this.save(|s| s.terminal.font_family = family, window, cx);
                    }
                },
            ),
        ];

        let warp_folder = theme::warp_themes_dir().and_then(|dir| {
            let count = theme::theme_files(&dir, 3)
                .map(|files| files.len())
                .unwrap_or(0);
            (count > 0).then_some((dir, count))
        });

        Self {
            model,
            state: cx.new(|cx| SettingsState::new(window, cx)),
            light_theme,
            dark_theme,
            warp_folder,
            importing: false,
            scrollback,
            font_family,
            agent: cx.new(|cx| super::agent::AgentSection::new(window, cx)),
            _subscriptions: subscriptions,
        }
    }

    /// Shows a page of Settings.
    pub(crate) fn show(&mut self, section: Section, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            state.set_selected_index(
                SelectIndex {
                    page_ix: section.index(),
                    group_ix: None,
                },
                cx,
            )
        });
    }

    /// The page on display.
    #[cfg(test)]
    pub(crate) fn section(&self, cx: &App) -> Section {
        Section::ALL[self.state.read(cx).selected_index().page_ix]
    }

    /// The "Never run" box on the AI agent page.
    #[cfg(test)]
    pub(crate) fn forbidden_input(
        &self,
        cx: &App,
    ) -> Entity<gpui_kit::component::input::TextareaState> {
        self.agent.read(cx).forbidden.clone()
    }

    /// The fleet plan selects on the AI agent page: largest batch, canary wait.
    #[cfg(test)]
    pub(crate) fn plan_selects(&self, cx: &App) -> (Entity<ThemeSelect>, Entity<ThemeSelect>) {
        let agent = self.agent.read(cx);
        (agent.batch.clone(), agent.wait.clone())
    }

    /// What the scrollback and font controls show.
    #[cfg(test)]
    pub(crate) fn shown_values(&self, cx: &App) -> (Option<SharedString>, SharedString) {
        (
            self.scrollback.read(cx).selected_value().cloned(),
            self.font_family.read(cx).value(),
        )
    }

    /// Brings the theme, scrollback and font controls in line with the
    /// saved settings, after a change made elsewhere.
    fn follow_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = current(cx).clone();
        for (select, name) in [
            (&self.light_theme, &settings.appearance.light_theme),
            (&self.dark_theme, &settings.appearance.dark_theme),
        ] {
            let name = SharedString::from(name.clone());
            select.update(cx, |state, cx| {
                if state.selected_value() != Some(&name) {
                    state.set_selected_value(&name, window, cx);
                }
            });
        }
        let lines = scrollback_label(settings.terminal.scrollback());
        self.scrollback.update(cx, |state, cx| {
            if state.selected_value() != Some(&lines) {
                state.set_selected_value(&lines, window, cx);
            }
        });
        let family = settings.terminal.font_family.unwrap_or_default();
        self.font_family.update(cx, |input, cx| {
            if input.value().trim() != family {
                input.set_value(family, window, cx);
            }
        });
    }

    /// Asks for Warp theme files, then imports them.
    fn choose_theme_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Import".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await {
                this.update_in(cx, |this, window, cx| this.import(paths, window, cx))
                    .ok();
            }
        })
        .detach();
    }

    fn import_warp_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((dir, _)) = self.warp_folder.clone() else {
            return;
        };
        let paths = theme::theme_files(&dir, 3).unwrap_or_default();
        self.import(paths, window, cx);
    }

    fn import(
        &mut self,
        paths: Vec<std::path::PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.importing || paths.is_empty() {
            return;
        }
        self.importing = true;
        cx.notify();
        let themes_dir = theme::user_themes_dir(cx);
        let work = cx.background_spawn(async move { theme::import_files(paths, themes_dir) });
        cx.spawn_in(window, async move |this, cx| {
            let (converted, mut failed) = work.await;
            this.update_in(cx, |this, window, cx| {
                this.importing = false;
                let mut report = theme::register(converted, cx);
                report.failed.append(&mut failed);
                this.refresh_theme_lists(window, cx);
                // A single new theme is almost certainly the one to use now.
                if let [(name, dark)] = report.imported.as_slice() {
                    let (name, dark) = (name.clone(), *dark);
                    this.save(
                        move |s| {
                            if dark {
                                s.appearance.dark_theme = name;
                                s.appearance.theme = ThemePreference::Dark;
                            } else {
                                s.appearance.light_theme = name;
                                s.appearance.theme = ThemePreference::Light;
                            }
                        },
                        window,
                        cx,
                    );
                }
                let message = match (report.imported.len(), report.failed.len()) {
                    (0, 0) => "No theme files found.".to_string(),
                    (1, 0) => format!("Imported and applied “{}”.", report.imported[0].0),
                    (n, 0) => {
                        format!("Imported {n} themes. Choose them under Light or Dark theme.")
                    }
                    (0, _) => format!(
                        "Couldn’t import {}: {}",
                        report.failed[0].0, report.failed[0].1
                    ),
                    (n, f) => format!(
                        "Imported {n} themes; {f} couldn’t be read (first: {}: {}).",
                        report.failed[0].0, report.failed[0].1
                    ),
                };
                let notification = if report.imported.is_empty() {
                    Notification::error(message)
                } else {
                    Notification::success(message)
                };
                window.push_notification(notification, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Re-reads theme names after an import, keeping the current choices.
    fn refresh_theme_lists(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for (select, mode) in [
            (self.light_theme.clone(), ThemeMode::Light),
            (self.dark_theme.clone(), ThemeMode::Dark),
        ] {
            let names = theme::theme_names(mode, cx);
            select.update(cx, |state, cx| {
                let current = state.selected_value().cloned();
                state.set_items(names, window, cx);
                if let Some(current) = current {
                    state.set_selected_value(&current, window, cx);
                }
            });
        }
    }

    fn theme_select(
        mode: ThemeMode,
        current: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ThemeSelect> {
        let names = theme::theme_names(mode, cx);
        let selected = names
            .iter()
            .position(|name| name.as_ref() == current)
            .unwrap_or(0);
        cx.new(|cx| SelectState::new(names, Some(IndexPath::default().row(selected)), window, cx))
    }

    fn save(
        &mut self,
        edit: impl FnOnce(&mut Settings),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let task: Task<Result<(), CoreError>> = self
            .model
            .update(cx, |model, cx| model.update(edit, window, cx));
        cx.spawn_in(window, async move |_, cx| {
            if let Err(error) = task.await {
                tracing::error!(%error, "saving settings failed");
                cx.update(|window, cx| {
                    window.push_notification(
                        Notification::error(format!("Couldn’t save settings. {error}")),
                        cx,
                    );
                })
                .ok();
            }
        })
        .detach();
    }
}

fn clear_history(window: &mut Window, cx: &mut App) {
    window.open_alert_dialog(cx, |alert, _, _| {
        alert
            .title("Clear command history?")
            .description(
                "Commands remembered for suggestions on every host are deleted. \
                 Shell history on your servers isn’t touched.",
            )
            .confirm()
            .ok_text("Clear history")
            .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
            .on_ok(|_, window, cx| {
                let task = crate::core(cx).history().clear();
                window
                    .spawn(cx, async move |cx| {
                        let message = match task.await {
                            Ok(0) => Notification::info("There was no history to clear."),
                            Ok(n) => Notification::success(format!(
                                "Cleared {n} command{}.",
                                if n == 1 { "" } else { "s" }
                            )),
                            Err(error) => {
                                Notification::error(format!("Couldn’t clear history. {error}"))
                            }
                        };
                        cx.update(|window, cx| window.push_notification(message, cx))
                            .ok();
                    })
                    .detach();
                true
            })
    });
}

/// A switch for one on/off setting, with a reset to its default.
pub(super) fn switch_item(
    page: &WeakEntity<SettingsPage>,
    id: &'static str,
    title: &'static str,
    description: &'static str,
    get: fn(&Settings) -> bool,
    set: fn(&mut Settings, bool),
) -> SettingItem {
    let default = get(&Settings::default());
    let field = SettingField::render({
        let page = page.clone();
        move |_, _, cx| {
            let page = page.clone();
            Switch::new(id)
                .checked(get(current(cx)))
                .on_change(move |on, window, cx| {
                    let on = *on;
                    change(&page, move |s| set(s, on), window, cx);
                })
        }
    })
    .on_reset(move |cx| get(current(cx)) != default, {
        let page = page.clone();
        move |window, cx| change(&page, move |s| set(s, default), window, cx)
    });
    SettingItem::new(title, field)
        .id(SharedString::from(format!("item-{id}")))
        .description(description)
}

impl SettingsPage {
    fn appearance_page(&self, page: &WeakEntity<Self>, cx: &App) -> SettingPage {
        let default = AppearanceSettings::default();
        let mode = SettingItem::new(
            "Mode",
            SettingField::render({
                let page = page.clone();
                move |_, _, cx| {
                    let chosen = current(cx).appearance.theme;
                    let page = page.clone();
                    ButtonGroup::new("theme-preference")
                        .outline()
                        .small()
                        .children(ThemePreference::ALL.map(|preference| {
                            let icon = match preference {
                                ThemePreference::System => Lucide::Monitor,
                                ThemePreference::Light => Lucide::Sun,
                                ThemePreference::Dark => Lucide::Moon,
                            };
                            Button::new(SharedString::from(format!(
                                "theme-{}",
                                preference.label().to_lowercase()
                            )))
                            .icon(icon)
                            .label(preference.label())
                            .selected(preference == chosen)
                        }))
                        .on_click(move |clicked: &Vec<usize>, window, cx| {
                            if let Some(&index) = clicked.first() {
                                let preference = ThemePreference::ALL[index];
                                change(&page, |s| s.appearance.theme = preference, window, cx);
                            }
                        })
                }
            })
            .on_reset(
                move |cx| current(cx).appearance.theme != ThemePreference::System,
                {
                    let page = page.clone();
                    move |window, cx| {
                        change(
                            &page,
                            |s| s.appearance.theme = ThemePreference::System,
                            window,
                            cx,
                        )
                    }
                },
            ),
        )
        .id("item-theme-preference")
        .keywords(["dark mode", "light mode", "system", "appearance"])
        .description("Follow the system, or always use the light or dark theme.");

        let theme_item = |title: &'static str,
                          select: &Entity<ThemeSelect>,
                          light: bool,
                          default: String,
                          description: &'static str| {
            let select = select.clone();
            let reset_to = default.clone();
            SettingItem::new(
                title,
                SettingField::render(move |_, _, _| Select::new(&select).small().w_56()).on_reset(
                    move |cx| {
                        let appearance = &current(cx).appearance;
                        let chosen = if light {
                            &appearance.light_theme
                        } else {
                            &appearance.dark_theme
                        };
                        *chosen != default
                    },
                    {
                        let page = page.clone();
                        move |window, cx| {
                            let name = reset_to.clone();
                            change(
                                &page,
                                move |s| {
                                    if light {
                                        s.appearance.light_theme = name;
                                    } else {
                                        s.appearance.dark_theme = name;
                                    }
                                },
                                window,
                                cx,
                            )
                        }
                    },
                ),
            )
            .keywords(["colour", "color", "scheme", "palette"])
            .description(description)
        };

        let importing = self.importing;
        let warp_count = self.warp_folder.as_ref().map(|(_, count)| *count);
        let import = SettingItem::new(
            "Import themes",
            SettingField::render({
                let page = page.clone();
                move |_, _, _| {
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("import-themes")
                                .outline()
                                .small()
                                .icon(IconName::FolderOpen)
                                .label("Choose files…")
                                .loading(importing)
                                .on_click({
                                    let page = page.clone();
                                    move |_, window, cx| {
                                        page.update(cx, |page, cx| {
                                            page.choose_theme_files(window, cx)
                                        })
                                        .ok();
                                    }
                                }),
                        )
                        .when_some(warp_count, |this, count| {
                            let page = page.clone();
                            this.child(
                                Button::new("import-warp-folder")
                                    .outline()
                                    .small()
                                    .label(format!("From Warp ({count})"))
                                    .loading(importing)
                                    .on_click(move |_, window, cx| {
                                        page.update(cx, |page, cx| {
                                            page.import_warp_folder(window, cx)
                                        })
                                        .ok();
                                    }),
                            )
                        })
                }
            }),
        )
        .id("item-import-themes")
        .keywords(["warp", "yaml"])
        .description(format!(
            "Warp theme files (.yaml); {} come with Termon. Background images aren’t used.",
            theme::BUNDLED_WARP_THEMES.len()
        ));

        SettingPage::new("Appearance")
            .icon(Lucide::Palette)
            .group(
                SettingGroup::new()
                    .title("Theme")
                    .item(mode)
                    .item(theme_item(
                        "Light theme",
                        &self.light_theme,
                        true,
                        default.light_theme,
                        "Used in light mode.",
                    ))
                    .item(theme_item(
                        "Dark theme",
                        &self.dark_theme,
                        false,
                        default.dark_theme,
                        "Used in dark mode.",
                    ))
                    .item(import),
            )
            .group(self.font_group(page, cx))
    }

    fn font_group(&self, page: &WeakEntity<Self>, cx: &App) -> SettingGroup {
        let family = self.font_family.clone();
        let theme_font = cx.theme().mono_font_family.clone();
        let theme_size = f32::from(cx.theme().mono_font_size).round() as u16;

        let font = SettingItem::new(
            "Font",
            SettingField::render(move |_, _, _| Input::new(&family).small().w_56()).on_reset(
                |cx| current(cx).terminal.font_family.is_some(),
                {
                    let page = page.clone();
                    move |window, cx| change(&page, |s| s.terminal.font_family = None, window, cx)
                },
            ),
        )
        .id("item-font-family")
        .keywords(["typeface", "monospace", "family"])
        .description(format!(
            "A monospaced font on this computer. Empty uses the theme’s ({theme_font})."
        ));

        let size = SettingItem::new(
            "Font size",
            SettingField::render({
                let page = page.clone();
                move |_, _, cx| {
                    let size = current(cx).terminal.font_size().unwrap_or(theme_size);
                    let step = |id: &'static str, label: &'static str, by: i32| {
                        let page = page.clone();
                        let next = (i32::from(size) + by).clamp(
                            i32::from(TerminalSettings::MIN_FONT_SIZE),
                            i32::from(TerminalSettings::MAX_FONT_SIZE),
                        ) as u16;
                        Button::new(id)
                            .outline()
                            .small()
                            .label(label)
                            .disabled(next == size)
                            .on_click(move |_, window, cx| {
                                change(&page, |s| s.terminal.font_size = Some(next), window, cx)
                            })
                    };
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(step("font-smaller", "−", -1))
                        .child(
                            div()
                                .id("font-size")
                                .test_support()
                                .w_12()
                                .text_center()
                                .text_sm()
                                .child(format!("{size} pt")),
                        )
                        .child(step("font-larger", "+", 1))
                }
            })
            .on_reset(|cx| current(cx).terminal.font_size.is_some(), {
                let page = page.clone();
                move |window, cx| change(&page, |s| s.terminal.font_size = None, window, cx)
            }),
        )
        .id("item-font-size")
        .keywords(["text size", "zoom", "bigger", "smaller"])
        .description("Also ⌘+ and ⌘− in a terminal; ⌘0 goes back to the theme’s size.");

        let preview = SettingItem::render(move |_, _, cx| {
            let terminal = &current(cx).terminal;
            let family: SharedString = terminal
                .font_family
                .clone()
                .map_or_else(|| cx.theme().mono_font_family.clone(), Into::into);
            let size = terminal.font_size().unwrap_or(theme_size);
            let c = crate::theme::colors::colors(cx);
            let line = |prompt: &'static str, rest: &'static str| {
                h_flex()
                    .child(
                        div()
                            .text_color(c.success)
                            .font_weight(FontWeight::MEDIUM)
                            .child(prompt),
                    )
                    .child(div().text_color(c.fg).child(rest))
            };
            v_flex()
                .id("font-preview")
                .test_support()
                .w_full()
                .gap_0p5()
                .px_4()
                .py_3()
                .rounded(crate::theme::tokens::RADIUS_SM)
                .border_1()
                .border_color(c.border)
                .bg(cx.theme().background)
                .font_family(family)
                .text_size(px(f32::from(size)))
                .child(line("deploy@web-01:~$ ", "ls -la /var/log"))
                .child(
                    div()
                        .text_color(c.muted)
                        .child("drwxr-xr-x  12 root  syslog  4096 Dec 12 09:41 ."),
                )
                .child(line("deploy@web-01:~$ ", "echo {0O} [1lI] => ok"))
        })
        .keywords(["preview", "sample"]);

        SettingGroup::new()
            .title("Terminal font")
            .item(font)
            .item(size)
            .item(preview)
    }

    fn terminal_page(&self, page: &WeakEntity<Self>) -> SettingPage {
        let scrollback = self.scrollback.clone();
        let mut input = SettingGroup::new().title("Input");
        if cfg!(target_os = "macos") {
            input = input.item(
                switch_item(
                    page,
                    "terminal-option-meta",
                    "Use Option as Meta",
                    "Option+B, F and D move and delete by word in the shell. Off, Option \
                     types special characters (å, ©, €), as in Terminal.app.",
                    |s| s.terminal.option_as_meta,
                    |s, on| s.terminal.option_as_meta = on,
                )
                .keywords(["alt", "meta", "keyboard"]),
            );
        }
        input = input.item(
            switch_item(
                page,
                "terminal-copy-on-select",
                "Copy on select",
                "Copy text to the clipboard as soon as it’s selected.",
                |s| s.terminal.copy_on_select,
                |s, on| s.terminal.copy_on_select = on,
            )
            .keywords(["clipboard", "selection"]),
        );

        let history = SettingItem::new(
            "Command history",
            SettingField::render(|_, _, _| {
                Button::new("clear-history")
                    .outline()
                    .small()
                    .label("Clear…")
                    .on_click(|_, window, cx| clear_history(window, cx))
            }),
        )
        .id("item-clear-history")
        .keywords(["forget", "delete", "privacy"])
        .description(
            "Kept on this computer only. Commands starting with a space, or that look like \
             they hold a password or token, are never saved.",
        );

        SettingPage::new("Terminal")
            .icon(Lucide::SquareTerminal)
            .group(input)
            .group(
                SettingGroup::new()
                    .title("Suggestions")
                    .item(
                        switch_item(
                            page,
                            "terminal-suggestions",
                            "Show suggestions",
                            "A completion menu at shell prompts: commands, subcommands, \
                             options, files, branches and services on the server, and \
                             commands you’ve run. Tab completes; → takes the grey hint; \
                             ⌘I (Ctrl+Space on Linux and Windows) opens the menu.",
                            |s| s.terminal.suggestions,
                            |s, on| s.terminal.suggestions = on,
                        )
                        .keywords([
                            "completion",
                            "autocomplete",
                            "tab",
                            "fuzzy",
                        ]),
                    )
                    .item(
                        switch_item(
                            page,
                            "terminal-suggestions-on-demand",
                            "Menu only when asked",
                            "Keeps the menu closed while you type until you press ⌘I \
                             (Ctrl+Space on Linux and Windows). The grey hint still shows.",
                            |s| s.terminal.suggestions_on_demand,
                            |s, on| s.terminal.suggestions_on_demand = on,
                        )
                        .keywords([
                            "completion",
                            "on demand",
                            "manual",
                            "ctrl space",
                            "cmd i",
                        ]),
                    )
                    .item(
                        switch_item(
                            page,
                            "terminal-shell-integration",
                            "Shell integration",
                            "Types a one-line hook at the first prompt of Bash, Zsh and Fish so \
                             the shell reports its folder; completion then knows exactly \
                             where you are. Applies to new tabs.",
                            |s| s.terminal.shell_integration,
                            |s, on| s.terminal.shell_integration = on,
                        )
                        .keywords(["osc", "folder", "cwd", "bash", "zsh", "fish", "hook"]),
                    )
                    .item(history),
            )
            .group(
                SettingGroup::new()
                    .title("Display")
                    .item(
                        SettingItem::new(
                            "Scrollback",
                            SettingField::render(move |_, _, _| {
                                Select::new(&scrollback).small().w_40()
                            })
                            .on_reset(
                                |cx| {
                                    current(cx).terminal.scrollback()
                                        != TerminalSettings::DEFAULT_SCROLLBACK as usize
                                },
                                {
                                    let page = page.clone();
                                    move |window, cx| {
                                        change(
                                            &page,
                                            |s| {
                                                s.terminal.scrollback =
                                                    TerminalSettings::DEFAULT_SCROLLBACK
                                            },
                                            window,
                                            cx,
                                        )
                                    }
                                },
                            ),
                        )
                        .id("item-scrollback")
                        .keywords(["history", "lines", "buffer"])
                        .description("Lines of output each tab keeps."),
                    )
                    .item(
                        switch_item(
                            page,
                            "terminal-server-stats",
                            "Show server stats",
                            "CPU, disk and network under the terminal, every 2 seconds, read \
                             with a fixed read-only command on a channel of its own. Linux \
                             servers only.",
                            |s| s.terminal.server_stats,
                            |s, on| s.terminal.server_stats = on,
                        )
                        .keywords(["cpu", "memory", "disk", "network", "monitor"]),
                    ),
            )
    }
}

fn sync_page() -> SettingPage {
    SettingPage::new("Sync")
        .icon(Lucide::Cloud)
        .resettable(false)
        .group(
            SettingGroup::new().item(SettingItem::render(|_, _, cx| sync_body(cx)).keywords([
                "devices",
                "passphrase",
                "icloud",
                "dropbox",
                "encrypted",
            ])),
        )
}

fn data_page(cx: &App) -> SettingPage {
    let database = crate::core(cx).paths().database_file();
    let synced = crate::sync::SyncModel::global(cx).read(cx).is_on();
    SettingPage::new("Data")
        .icon(Lucide::Database)
        .resettable(false)
        .group(
            SettingGroup::new()
                .title("Storage")
                .description(if synced {
                    "Everything is stored on this computer; hosts and snippets are also \
                     synced, encrypted."
                } else {
                    "Hosts and settings are stored only on this computer."
                })
                .item(
                    SettingItem::render(move |_, _, cx| {
                        let c = crate::theme::colors::colors(cx);
                        let path = database.clone();
                        let copied = database.display().to_string();
                        v_flex()
                            .gap_2()
                            .w_full()
                            .child(div().text_sm().child("Database"))
                            .child(
                                div()
                                    .id("database-path")
                                    .test_support()
                                    .text_xs()
                                    .text_color(c.muted)
                                    .font_family(cx.theme().mono_font_family.clone())
                                    .child(copied.clone()),
                            )
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        Button::new("reveal-database")
                                            .outline()
                                            .small()
                                            .icon(IconName::FolderOpen)
                                            .label(if cfg!(target_os = "macos") {
                                                "Show in Finder"
                                            } else {
                                                "Show in folder"
                                            })
                                            .on_click(move |_, _, cx| cx.reveal_path(&path)),
                                    )
                                    .child(
                                        Button::new("copy-database-path")
                                            .ghost()
                                            .small()
                                            .icon(Lucide::Copy)
                                            .label("Copy path")
                                            .on_click(move |_, window, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    copied.clone(),
                                                ));
                                                window.push_notification(
                                                    Notification::success("Path copied."),
                                                    cx,
                                                );
                                            }),
                                    ),
                            )
                    })
                    .keywords(["database", "path", "folder", "location", "sqlite"]),
                ),
        )
}

impl Render for SettingsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = cx.entity().downgrade();
        let content = SettingsView::new("settings")
            .state(&self.state)
            .sidebar_width(px(200.))
            .sidebar_size_range(px(170.)..px(280.))
            .with_group_variant(GroupBoxVariant::Outline)
            .page(self.appearance_page(&page, cx))
            .page(self.terminal_page(&page))
            .page(super::agent::agent_page(&self.agent, &page))
            .page(sync_page())
            .page(data_page(cx));
        div().size_full().min_h_0().child(content)
    }
}

/// Settings → Sync: turn it on, see devices, sync now, remove a device.
fn sync_body(cx: &App) -> gpui_kit::AnyElement {
    use crate::sync::{Mode, SyncModel, ago, choose_folder, confirm_turn_off, open_sync_dialog};
    use gpui_kit::component::description_list::DescriptionList;
    use termon_core::SyncStatus;

    let muted = cx.theme().muted_foreground;
    let warning = cx.theme().warning;
    let model = SyncModel::global(cx).read(cx);
    let status = model.status().cloned();
    let syncing = model.syncing();
    let last = model.last().cloned();
    let devices = model.devices().to_vec();
    let now = time::OffsetDateTime::now_utc();
    let body = match status {
        None => v_flex().child(div().text_sm().text_color(muted).child("Checking…")),
        Some(SyncStatus::Off) => v_flex()
            .gap_3()
            .child(div().text_sm().font_medium().child("Sync is off"))
            .child(div().text_sm().text_color(muted).child(
                "Keep hosts, groups, snippets and trusted host keys the same on your computers. \
                 Pick a folder they all see (iCloud Drive, Dropbox, Syncthing, a network share): \
                 Termon writes there only what it encrypts first with your sync passphrase. \
                 Passwords, private keys and settings never leave this computer.",
            ))
            .child(
                h_flex().child(
                    Button::new("sync-turn-on")
                        .primary()
                        .small()
                        .icon(IconName::FolderOpen)
                        .label("Turn on sync…")
                        .on_click(|_, window, cx| choose_folder(window, cx)),
                ),
            ),
        Some(SyncStatus::NeedsPassphrase { folder, .. }) => v_flex()
            .gap_3()
            .child(div().text_sm().text_color(warning).child(
                "Sync is paused: the passphrase was changed on another device (a device was \
                 removed). Enter the new one to continue.",
            ))
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(folder.display().to_string()),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("sync-unlock")
                            .primary()
                            .small()
                            .label("Enter passphrase…")
                            .on_click(|_, window, cx| {
                                open_sync_dialog(Mode::Unlock, window, cx);
                            }),
                    )
                    .child(
                        Button::new("sync-turn-off")
                            .outline()
                            .small()
                            .label("Turn off sync…")
                            .on_click(|_, window, cx| confirm_turn_off(window, cx)),
                    ),
            ),
        Some(SyncStatus::On {
            folder,
            device_name,
            last_synced_at,
        }) => {
            let summary = match &last {
                Some(Err(error)) => format!("The last sync failed: {error}"),
                _ => {
                    let when = last_synced_at.map_or_else(|| "not yet".into(), |at| ago(at, now));
                    let mut text = format!("Last synced {when}.");
                    if let Some(Ok(report)) = &last {
                        if report.unreadable > 0 {
                            text.push_str(&format!(
                                " {} device{} still on an older passphrase.",
                                report.unreadable,
                                if report.unreadable == 1 {
                                    " is"
                                } else {
                                    "s are"
                                }
                            ));
                        }
                        if report.skipped > 0 {
                            text.push_str(&format!(
                                " {} item{} from other devices couldn’t be used.",
                                report.skipped,
                                if report.skipped == 1 { "" } else { "s" }
                            ));
                        }
                        if report.conflicting_host_keys > 0 {
                            text.push_str(
                                " Devices disagree about some host keys; those weren’t added.",
                            );
                        }
                    }
                    text
                }
            };
            let failed = matches!(last, Some(Err(_)));
            let rows = devices.into_iter().map(|device| {
                let name: SharedString = device
                    .name
                    .clone()
                    .unwrap_or_else(|| "Device on an older passphrase".into())
                    .into();
                let detail = if device.this_device {
                    "This device".to_string()
                } else {
                    device
                        .last_synced_at
                        .map_or_else(String::new, |at| format!("Synced {}", ago(at, now)))
                };
                let (id, remove_name) = (device.id, name.clone());
                h_flex()
                    .id(SharedString::from(format!("sync-device-{}", device.id)))
                    .w_full()
                    .gap_2()
                    .py_1()
                    .child(div().flex_1().text_sm().child(name))
                    .child(div().text_xs().text_color(muted).child(detail))
                    .when(!device.this_device, |this| {
                        this.child(
                            Button::new(SharedString::from(format!("sync-remove-{id}")))
                                .ghost()
                                .xsmall()
                                .label("Remove…")
                                .on_click(move |_, window, cx| {
                                    open_sync_dialog(
                                        Mode::RemoveDevice {
                                            id,
                                            name: remove_name.clone(),
                                        },
                                        window,
                                        cx,
                                    );
                                }),
                        )
                    })
            });
            v_flex()
                .gap_3()
                .child(
                    div()
                        .id("sync-summary")
                        .test_support()
                        .text_sm()
                        .text_color(if failed { warning } else { muted })
                        .child(summary),
                )
                .child(
                    DescriptionList::horizontal()
                        .bordered(true)
                        .columns(1)
                        .item(
                            "Folder",
                            folder
                                .join(termon_core::SYNC_FOLDER_NAME)
                                .display()
                                .to_string(),
                            1,
                        )
                        .item("This device", device_name, 1),
                )
                .child(v_flex().id("sync-devices").test_support().children(rows))
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("sync-now")
                                .outline()
                                .small()
                                .label("Sync now")
                                .loading(syncing)
                                .on_click(|_, _, cx| {
                                    SyncModel::global(cx).update(cx, |m, cx| m.sync_now(cx));
                                }),
                        )
                        .child(
                            Button::new("sync-turn-off")
                                .ghost()
                                .small()
                                .label("Turn off sync…")
                                .on_click(|_, window, cx| confirm_turn_off(window, cx)),
                        ),
                )
        }
    };
    body.w_full().into_any_element()
}
