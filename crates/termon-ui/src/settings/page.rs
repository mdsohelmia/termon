use gpui_kit::TestSupportExt as _;
use gpui_kit::component::{
    ActiveTheme as _, IconName, IndexPath, Sizable as _, StyledExt as _, ThemeMode, WindowExt as _,
    button::{Button, ButtonVariants as _},
    description_list::DescriptionList,
    form::{Field, Form},
    h_flex,
    notification::Notification,
    radio::RadioGroup,
    scroll::ScrollableElement as _,
    select::{Select, SelectEvent, SelectState},
    switch::Switch,
    v_flex,
};
use gpui_kit::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    PathPromptOptions, Render, SharedString, Styled as _, Subscription, Task, Window, div,
    prelude::FluentBuilder as _, rems,
};
use termon_core::CoreError;
use termon_settings::{Settings, ThemePreference};

use super::SettingsModel;
use crate::theme;

type ThemeSelect = SelectState<Vec<SharedString>>;

/// Settings destination: appearance and data location.
pub(crate) struct SettingsPage {
    model: Entity<SettingsModel>,
    light_theme: Entity<ThemeSelect>,
    dark_theme: Entity<ThemeSelect>,
    /// Warp's theme folder on this machine and how many themes it holds.
    warp_folder: Option<(std::path::PathBuf, usize)>,
    importing: bool,
    scrollback: Entity<ThemeSelect>,
    font_family: Entity<gpui_kit::component::input::InputState>,
    _subscriptions: Vec<Subscription>,
}

/// History lengths offered in Settings → Terminal.
const SCROLLBACK_CHOICES: [(u32, &str); 4] = [
    (1_000, "1,000 lines"),
    (10_000, "10,000 lines"),
    (50_000, "50,000 lines"),
    (100_000, "100,000 lines"),
];

impl SettingsPage {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let model = SettingsModel::global(cx);
        let appearance = model.read(cx).settings().appearance.clone();

        let light_theme = Self::theme_select(ThemeMode::Light, &appearance.light_theme, window, cx);
        let dark_theme = Self::theme_select(ThemeMode::Dark, &appearance.dark_theme, window, cx);

        let subscriptions = vec![
            cx.observe(&crate::sync::SyncModel::global(cx), |_, _, cx| cx.notify()),
            cx.subscribe_in(
                &light_theme,
                window,
                |this, _, event: &SelectEvent<Vec<SharedString>>, window, cx| {
                    if let SelectEvent::Confirm(Some(name)) = event {
                        let name = name.to_string();
                        this.save(|s| s.appearance.light_theme = name, window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &dark_theme,
                window,
                |this, _, event: &SelectEvent<Vec<SharedString>>, window, cx| {
                    if let SelectEvent::Confirm(Some(name)) = event {
                        let name = name.to_string();
                        this.save(|s| s.appearance.dark_theme = name, window, cx);
                    }
                },
            ),
            cx.observe(&model, |_, _, cx| cx.notify()),
        ];

        let terminal = model.read(cx).settings().terminal.clone();
        let scrollback = cx.new(|cx| {
            let names: Vec<SharedString> = SCROLLBACK_CHOICES
                .iter()
                .map(|(_, label)| SharedString::from(*label))
                .collect();
            let selected = SCROLLBACK_CHOICES
                .iter()
                .position(|(lines, _)| *lines as usize >= terminal.scrollback())
                .unwrap_or(SCROLLBACK_CHOICES.len() - 1);
            SelectState::new(names, Some(IndexPath::default().row(selected)), window, cx)
        });
        let font_family = cx.new(|cx| {
            let mut input = gpui_kit::component::input::InputState::new(window, cx)
                .placeholder(cx.theme().mono_font_family.clone());
            if let Some(family) = &terminal.font_family {
                input.set_value(family.clone(), window, cx);
            }
            input
        });
        let mut subscriptions = subscriptions;
        subscriptions.push(cx.subscribe_in(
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
        ));
        subscriptions.push(cx.subscribe_in(
            &font_family,
            window,
            |this, input, event: &gpui_kit::component::input::InputEvent, window, cx| {
                use gpui_kit::component::input::InputEvent;
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    let family = input.read(cx).value().trim().to_owned();
                    let family = (!family.is_empty()).then_some(family);
                    this.save(|s| s.terminal.font_family = family, window, cx);
                }
            },
        ));

        let warp_folder = theme::warp_themes_dir().and_then(|dir| {
            let count = theme::theme_files(&dir, 3)
                .map(|files| files.len())
                .unwrap_or(0);
            (count > 0).then_some((dir, count))
        });

        Self {
            model,
            light_theme,
            dark_theme,
            warp_folder,
            importing: false,
            scrollback,
            font_family,
            _subscriptions: subscriptions,
        }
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

    fn clear_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

impl Render for SettingsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = self.model.read(cx).settings();
        let preference = settings.appearance.theme;
        let selected = ThemePreference::ALL.iter().position(|p| *p == preference);
        let suggestions = settings.terminal.suggestions;
        let terminal = settings.terminal.clone();
        let theme_size = f32::from(cx.theme().mono_font_size).round() as u16;
        let font_size = terminal.font_size().unwrap_or(theme_size);
        let database = crate::core(cx).paths().database_file();

        let content = v_flex()
            .w_full()
            .p_6()
            .gap_6()
            .max_w(rems(40.))
            .child(div().text_xl().font_medium().child("Settings"))
            .child(
                v_flex()
                    .gap_3()
                    .child(div().text_base().font_medium().child("Appearance"))
                    .child(
                        Form::new()
                            .child(
                                Field::new().label("Theme").child(
                                    RadioGroup::horizontal("theme-preference")
                                        .children(ThemePreference::ALL.map(|p| p.label()))
                                        .selected_index(selected)
                                        .on_change(cx.listener(
                                            |this, index: &usize, window, cx| {
                                                let preference = ThemePreference::ALL[*index];
                                                this.save(
                                                    |s| s.appearance.theme = preference,
                                                    window,
                                                    cx,
                                                );
                                            },
                                        )),
                                ),
                            )
                            .child(
                                Field::new()
                                    .label("Light theme")
                                    .child(Select::new(&self.light_theme).w_64()),
                            )
                            .child(
                                Field::new()
                                    .label("Dark theme")
                                    .child(Select::new(&self.dark_theme).w_64()),
                            )
                            .child(
                                Field::new()
                                    .label("Warp themes")
                                    .description(format!(
                                        "{} Warp themes are included. Import more from Warp \
                                         theme files (.yaml); background images aren’t used.",
                                        theme::BUNDLED_WARP_THEMES.len()
                                    ))
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .child(
                                                Button::new("import-themes")
                                                    .outline()
                                                    .small()
                                                    .icon(IconName::FolderOpen)
                                                    .label("Import theme files…")
                                                    .loading(self.importing)
                                                    .on_click(cx.listener(
                                                        |this, _, window, cx| {
                                                            this.choose_theme_files(window, cx)
                                                        },
                                                    )),
                                            )
                                            .when_some(
                                                self.warp_folder.clone(),
                                                |this, (_, count)| {
                                                    this.child(
                                                        Button::new("import-warp-folder")
                                                            .outline()
                                                            .small()
                                                            .label(format!(
                                                                "Import from Warp ({count})"
                                                            ))
                                                            .loading(self.importing)
                                                            .on_click(cx.listener(
                                                                |this, _, window, cx| {
                                                                    this.import_warp_folder(
                                                                        window, cx,
                                                                    )
                                                                },
                                                            )),
                                                    )
                                                },
                                            ),
                                    ),
                            ),
                    ),
            )
            .child(
                v_flex()
                    .gap_3()
                    .child(div().text_base().font_medium().child("Terminal"))
                    .child(
                        Form::new()
                            .child(
                                Field::new()
                                    .label("Suggestions")
                                    .description(
                                        "A completion menu at shell prompts: commands you’ve \
                                         run, common commands, and words on screen. Tab \
                                         completes. Commands are remembered on this computer \
                                         only; ones starting with a space or that look like \
                                         they contain a password or token are never saved.",
                                    )
                                    .child(
                                        Switch::new("terminal-suggestions")
                                            .checked(suggestions)
                                            .label("Show suggestions")
                                            .on_change(cx.listener(
                                                |this, on: &bool, window, cx| {
                                                    let on = *on;
                                                    this.save(
                                                        |s| s.terminal.suggestions = on,
                                                        window,
                                                        cx,
                                                    );
                                                    cx.notify();
                                                },
                                            )),
                                    ),
                            )
                            .child(
                                Field::new()
                                    .label("Server stats")
                                    .description(
                                        "CPU, disk space on / and network traffic under the \
                                         terminal, every 2 seconds. Termon reads them with a \
                                         fixed, read-only command on its own channel; your \
                                         shell isn’t touched. Linux servers only.",
                                    )
                                    .child(
                                        Switch::new("terminal-server-stats")
                                            .checked(terminal.server_stats)
                                            .label("Show server stats")
                                            .on_change(cx.listener(
                                                |this, on: &bool, window, cx| {
                                                    let on = *on;
                                                    this.save(
                                                        |s| s.terminal.server_stats = on,
                                                        window,
                                                        cx,
                                                    );
                                                    cx.notify();
                                                },
                                            )),
                                    ),
                            )
                            .child(
                                Field::new()
                                    .label("Font")
                                    .description(
                                        "A monospaced font installed on this computer. Empty \
                                         uses the theme’s.",
                                    )
                                    .child(
                                        gpui_kit::component::input::Input::new(&self.font_family)
                                            .small()
                                            .w_64(),
                                    ),
                            )
                            .child(
                                Field::new()
                                    .label("Font size")
                                    .description("Also ⌘+ and ⌘− in a terminal; ⌘0 resets.")
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .items_center()
                                            .child(
                                                Button::new("font-smaller")
                                                    .outline()
                                                    .small()
                                                    .label("−")
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            let size = font_size.saturating_sub(1).max(
                                                                termon_settings::TerminalSettings::MIN_FONT_SIZE,
                                                            );
                                                            this.save(|s| s.terminal.font_size = Some(size), window, cx);
                                                        },
                                                    )),
                                            )
                                            .child(
                                                div()
                                                    .w_12()
                                                    .text_center()
                                                    .text_sm()
                                                    .child(format!("{font_size} pt")),
                                            )
                                            .child(
                                                Button::new("font-larger")
                                                    .outline()
                                                    .small()
                                                    .label("+")
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            let size = (font_size + 1).min(
                                                                termon_settings::TerminalSettings::MAX_FONT_SIZE,
                                                            );
                                                            this.save(|s| s.terminal.font_size = Some(size), window, cx);
                                                        },
                                                    )),
                                            )
                                            .when(terminal.font_size.is_some(), |this| {
                                                this.child(
                                                    Button::new("font-reset")
                                                        .ghost()
                                                        .small()
                                                        .label("Use theme size")
                                                        .on_click(cx.listener(|this, _, window, cx| {
                                                            this.save(|s| s.terminal.font_size = None, window, cx);
                                                        })),
                                                )
                                            }),
                                    ),
                            )
                            .child(
                                Field::new()
                                    .label("Scrollback")
                                    .description("Lines of history each tab keeps.")
                                    .child(Select::new(&self.scrollback).small().w_48()),
                            )
                            .when(cfg!(target_os = "macos"), |form| {
                                form.child(
                                    Field::new()
                                        .label("Option key")
                                        .description(
                                            "As Meta, Option+B/F/D move and delete by word in \
                                             the shell. Off, Option types special characters \
                                             (å, ©, €), as in Terminal.app.",
                                        )
                                        .child(
                                            Switch::new("terminal-option-meta")
                                                .checked(terminal.option_as_meta)
                                                .label("Use Option as Meta")
                                                .on_change(cx.listener(|this, on: &bool, window, cx| {
                                                    let on = *on;
                                                    this.save(|s| s.terminal.option_as_meta = on, window, cx);
                                                })),
                                        ),
                                )
                            })
                            .child(
                                Field::new().label("Selection").child(
                                    Switch::new("terminal-copy-on-select")
                                        .checked(terminal.copy_on_select)
                                        .label("Copy text as soon as it’s selected")
                                        .on_change(cx.listener(|this, on: &bool, window, cx| {
                                            let on = *on;
                                            this.save(|s| s.terminal.copy_on_select = on, window, cx);
                                        })),
                                ),
                            )
                            .child(
                                Field::new().label("History").child(
                                    Button::new("clear-history")
                                        .outline()
                                        .small()
                                        .label("Clear command history…")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.clear_history(window, cx)
                                        })),
                                ),
                            ),
                    ),
            )
            .child(sync_section(cx))
            .child(
                v_flex()
                    .gap_3()
                    .child(div().text_base().font_medium().child("Data"))
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(if crate::sync::SyncModel::global(cx).read(cx).is_on() {
                                "Everything is stored on this computer; hosts and snippets \
                                 are also synced, encrypted."
                            } else {
                                "Hosts and settings are stored only on this computer."
                            }),
                    )
                    .child(
                        DescriptionList::horizontal()
                            .bordered(true)
                            .columns(1)
                            .item("Database", database.display().to_string(), 1),
                    ),
            );
        // The page is taller than most windows: it scrolls.
        v_flex()
            .id("settings-scroll")
            .size_full()
            .min_h_0()
            .overflow_y_scrollbar()
            .child(content)
    }
}

/// Settings → Sync: turn it on, see devices, sync now, remove a device.
fn sync_section(cx: &mut Context<SettingsPage>) -> impl IntoElement {
    use crate::sync::{Mode, SyncModel, ago, choose_folder, confirm_turn_off, open_sync_dialog};
    use termon_core::SyncStatus;

    let muted = cx.theme().muted_foreground;
    let warning = cx.theme().warning;
    let model = SyncModel::global(cx).read(cx);
    let status = model.status().cloned();
    let syncing = model.syncing();
    let last = model.last().cloned();
    let devices = model.devices().to_vec();
    let now = time::OffsetDateTime::now_utc();
    let heading = div().text_base().font_medium().child("Sync");
    let body = match status {
        None => v_flex().child(div().text_sm().text_color(muted).child("Checking…")),
        Some(SyncStatus::Off) => v_flex()
            .gap_3()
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
    v_flex().gap_3().child(heading).child(body)
}
