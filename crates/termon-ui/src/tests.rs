//! UI integration tests: the production `Workspace` in a headless window,
//! driven by real pointer and keyboard events, backed by an in-memory core.

use std::time::Duration;

use gpui_kit::component::{ActiveTheme as _, ThemeMode, WindowExt as _};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, Entity, TestAppContext, WindowBounds,
    WindowOptions, px, size,
};
use termon_core::AppCore;
use termon_settings::ThemePreference;

use crate::hosts::HostStore;
use crate::settings::SettingsModel;
use crate::shell::Workspace;

async fn open_workspace(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<Workspace>) {
    open_workspace_sized(cx, 1100.).await
}

async fn open_workspace_sized(
    cx: &mut TestAppContext,
    width: f32,
) -> (AnyWindowHandle, Entity<Workspace>) {
    // Service calls complete on the core's Tokio threads.
    cx.executor().allow_parking();
    let core = AppCore::start_in_memory().expect("in-memory core");
    cx.update(|cx| crate::init(core, cx).expect("init"));
    let (handle, workspace) = cx
        .update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(width), px(760.)),
                    ))),
                    ..Default::default()
                },
                cx,
                |window, cx| cx.new(|cx| Workspace::new(window, cx)),
            )
        })
        .await
        .expect("open window");
    settle(cx, |cx| {
        HostStore::global(cx).read(cx).state() == &crate::store::LoadState::Ready
    });
    (handle, workspace)
}

/// Runs GPUI work until `done` holds, giving the I/O runtime real time to answer.
fn settle(cx: &mut TestAppContext, done: impl Fn(&App) -> bool) {
    for _ in 0..500 {
        cx.run_until_parked();
        if cx.update(|cx| done(cx)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("condition not reached");
}

/// Clicks at a window-local point, for targets found by accessibility label.
fn click_point(
    window: &mut gpui_kit::Window,
    point: gpui_kit::Point<gpui_kit::Pixels>,
    cx: &mut App,
) {
    use gpui_kit::test::TestEventExt as _;
    window.pointer_down(point, gpui_kit::MouseButton::Left, cx);
    window.pointer_up(point, gpui_kit::MouseButton::Left, cx);
}

/// Lets the side sheet finish sliding in so its controls are at their final position.
fn finish_animations(cx: &mut TestAppContext, handle: AnyWindowHandle) {
    for _ in 0..4 {
        cx.executor().advance_clock(Duration::from_millis(100));
        render(cx, handle);
        cx.run_until_parked();
    }
}

fn render(cx: &mut TestAppContext, handle: AnyWindowHandle) {
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .unwrap();
}

#[gpui_kit::test]
async fn adds_a_host_through_the_new_host_sheet(cx: &mut TestAppContext) {
    let (handle, _) = open_workspace(cx).await;

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("host-hostname").is_none());
        window.click("new-host", cx);
    })
    .unwrap();
    cx.run_until_parked();
    finish_animations(cx, handle);

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        // The sheet opens with the required field focused.
        assert_eq!(window.find("host-hostname").focused(), Some(true));
        window.input("db.example.com", cx);
        window.click("host-username", cx);
        window.input("deploy", cx);
        window.click("host-port", cx);
        window.input("2222", cx);
        window.click("host-save", cx);
    })
    .unwrap();

    settle(cx, |cx| HostStore::global(cx).read(cx).hosts().len() == 1);
    cx.update(|cx| {
        let store = HostStore::global(cx);
        let host = &store.read(cx).hosts()[0];
        assert_eq!(host.name, "db.example.com");
        assert_eq!(host.username, "deploy");
        assert_eq!(host.port, 2222);
    });
    render(cx, handle);
    cx.update_window(handle, |_, window, _| {
        assert!(
            window.try_find("host-hostname").is_none(),
            "sheet closes after saving"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
async fn invalid_input_keeps_the_sheet_open_and_saves_nothing(cx: &mut TestAppContext) {
    let (handle, _) = open_workspace(cx).await;

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("new-host", cx);
    })
    .unwrap();
    cx.run_until_parked();
    finish_animations(cx, handle);

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("host-port", cx);
        window.input("70000", cx);
        window.click("host-save", cx);
    })
    .unwrap();
    cx.run_until_parked();

    render(cx, handle);
    cx.update_window(handle, |_, window, _| {
        let hostname = window.find("host-hostname");
        assert!(hostname.visible(), "sheet stays open");
        // Focus moves to the first field that needs attention.
        assert_eq!(hostname.focused(), Some(true));
    })
    .unwrap();
    cx.update(|cx| assert!(HostStore::global(cx).read(cx).hosts().is_empty()));
}

#[gpui_kit::test]
async fn theme_toggle_switches_mode_and_persists_the_preference(cx: &mut TestAppContext) {
    let (handle, _) = open_workspace(cx).await;
    let was_dark = cx.update(|cx| cx.theme().mode.is_dark());

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("toggle-theme", cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update(|cx| {
        let expected = if was_dark {
            ThemeMode::Light
        } else {
            ThemeMode::Dark
        };
        assert_eq!(cx.theme().mode, expected);
        let preference = SettingsModel::global(cx)
            .read(cx)
            .settings()
            .appearance
            .theme;
        let expected = if was_dark {
            ThemePreference::Light
        } else {
            ThemePreference::Dark
        };
        assert_eq!(preference, expected);
    });

    // The preference reached storage, not just memory.
    let expected = if was_dark {
        ThemePreference::Light
    } else {
        ThemePreference::Dark
    };
    settle(cx, |cx| {
        crate::core(cx)
            .settings()
            .load_blocking()
            .unwrap()
            .appearance
            .theme
            == expected
    });
}

#[gpui_kit::test]
async fn deleting_a_host_requires_confirmation(cx: &mut TestAppContext) {
    use gpui_kit::test::TestQueryExt as _;
    let (handle, _) = open_workspace(cx).await;

    let draft = termon_hosts::HostDraft {
        hostname: "old.example.com".into(),
        ..Default::default()
    };
    let task = cx.update(|cx| {
        HostStore::global(cx).update(cx, |store, cx| {
            store.create(draft, termon_core::PasswordChange::Keep, cx)
        })
    });
    settle(cx, |cx| HostStore::global(cx).read(cx).hosts().len() == 1);
    let host = task.await.expect("created");
    let card = format!("host-card-{}", host.id);

    // The card's context menu offers Delete….
    let open_delete_alert = |cx: &mut TestAppContext| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.right_click(gpui_kit::SharedString::from(card.clone()), cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let item = window.find_by_label("Delete…");
            click_point(window, item.bounds().center(), cx);
        })
        .unwrap();
        cx.run_until_parked();
    };

    open_delete_alert(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let cancel = window.find_by_label("Cancel");
        click_point(window, cancel.bounds().center(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(
            HostStore::global(cx).read(cx).hosts().len(),
            1,
            "cancel keeps the host"
        )
    });

    open_delete_alert(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let delete = window.find_by_label("Delete");
        click_point(window, delete.bounds().center(), cx);
    })
    .unwrap();
    settle(cx, |cx| HostStore::global(cx).read(cx).hosts().is_empty());
}

#[gpui_kit::test]
async fn row_context_menu_acts_on_the_right_clicked_host(cx: &mut TestAppContext) {
    use gpui_kit::test::TestQueryExt as _;
    let (handle, _) = open_workspace(cx).await;

    for hostname in ["a.example.com", "b.example.com"] {
        let draft = termon_hosts::HostDraft {
            hostname: hostname.into(),
            ..Default::default()
        };
        cx.update(|cx| {
            HostStore::global(cx).update(cx, |store, cx| {
                store.create(draft, termon_core::PasswordChange::Keep, cx)
            })
        })
        .detach();
    }
    settle(cx, |cx| HostStore::global(cx).read(cx).hosts().len() == 2);
    let target = cx.update(|cx| {
        HostStore::global(cx)
            .read(cx)
            .hosts()
            .iter()
            .find(|h| h.hostname == "a.example.com")
            .unwrap()
            .id
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.right_click(
            gpui_kit::SharedString::from(format!("host-card-{target}")),
            cx,
        );
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let item = window.find_by_label("Duplicate");
        click_point(window, item.bounds().center(), cx);
    })
    .unwrap();

    settle(cx, |cx| HostStore::global(cx).read(cx).hosts().len() == 3);
    cx.update(|cx| {
        let store = HostStore::global(cx);
        let names: Vec<String> = store
            .read(cx)
            .hosts()
            .iter()
            .map(|h| h.name.clone())
            .collect();
        assert!(
            names.contains(&"a.example.com copy".to_string()),
            "{names:?}"
        );
    });
}

fn create_host(cx: &mut TestAppContext, draft: termon_hosts::HostDraft) -> termon_hosts::Host {
    let before = cx.update(|cx| HostStore::global(cx).read(cx).hosts().len());
    let task = cx.update(|cx| {
        HostStore::global(cx).update(cx, |store, cx| {
            store.create(draft, termon_core::PasswordChange::Keep, cx)
        })
    });
    settle(cx, |cx| {
        HostStore::global(cx).read(cx).hosts().len() == before + 1
    });
    cx.foreground_executor().block_on(task).expect("created")
}

fn create_group(cx: &mut TestAppContext, name: &str) -> termon_hosts::HostGroup {
    let task = cx.update(|cx| {
        HostStore::global(cx).update(cx, |store, cx| store.create_group(name.into(), cx))
    });
    let name = name.to_string();
    settle(cx, move |cx| {
        HostStore::global(cx)
            .read(cx)
            .groups()
            .iter()
            .any(|g| g.name == name)
    });
    cx.foreground_executor()
        .block_on(task)
        .expect("group created")
}

fn exists(cx: &mut TestAppContext, handle: AnyWindowHandle, id: String) -> bool {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.try_find(gpui_kit::SharedString::from(id)).is_some()
    })
    .unwrap()
}

#[gpui_kit::test]
async fn layout_toggle_switches_cards_to_rows_and_persists(cx: &mut TestAppContext) {
    use termon_settings::HostLayout;
    let (handle, _) = open_workspace(cx).await;
    let host = create_host(
        cx,
        termon_hosts::HostDraft {
            hostname: "web.example.com".into(),
            ..Default::default()
        },
    );
    assert!(exists(cx, handle, format!("host-card-{}", host.id)));
    assert!(!exists(cx, handle, format!("host-row-{}", host.id)));

    cx.update_window(handle, |_, window, cx| window.click("layout-list", cx))
        .unwrap();
    cx.run_until_parked();

    assert!(exists(cx, handle, format!("host-row-{}", host.id)));
    assert!(!exists(cx, handle, format!("host-card-{}", host.id)));
    settle(cx, |cx| {
        crate::core(cx)
            .settings()
            .load_blocking()
            .unwrap()
            .hosts
            .layout
            == HostLayout::List
    });
}

#[gpui_kit::test]
async fn opening_a_group_shows_its_hosts_and_new_hosts_start_in_it(cx: &mut TestAppContext) {
    let (handle, _) = open_workspace(cx).await;
    let group = create_group(cx, "prod");
    let inside = create_host(
        cx,
        termon_hosts::HostDraft {
            hostname: "db.prod.internal".into(),
            group_id: Some(group.id),
            ..Default::default()
        },
    );

    // At the top level the group is a card and its host is not listed.
    assert!(exists(cx, handle, format!("group-card-{}", group.id)));
    assert!(!exists(cx, handle, format!("host-card-{}", inside.id)));

    cx.update_window(handle, |_, window, cx| {
        window.click(
            gpui_kit::SharedString::from(format!("group-card-{}", group.id)),
            cx,
        )
    })
    .unwrap();
    cx.run_until_parked();
    assert!(exists(cx, handle, format!("host-card-{}", inside.id)));

    cx.update_window(handle, |_, window, cx| window.click("new-host", cx))
        .unwrap();
    cx.run_until_parked();
    finish_animations(cx, handle);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.input("cache.prod.internal", cx);
        window.click("host-save", cx);
    })
    .unwrap();
    settle(cx, |cx| HostStore::global(cx).read(cx).hosts().len() == 2);
    cx.update(|cx| {
        let store = HostStore::global(cx);
        let created = store
            .read(cx)
            .hosts()
            .iter()
            .find(|h| h.hostname == "cache.prod.internal")
            .cloned()
            .unwrap();
        assert_eq!(created.group_id, Some(group.id));
    });
}

#[gpui_kit::test]
async fn the_edit_button_opens_the_host_in_the_side_sheet(cx: &mut TestAppContext) {
    let (handle, _) = open_workspace(cx).await;
    let host = create_host(
        cx,
        termon_hosts::HostDraft {
            hostname: "old.example.com".into(),
            ..Default::default()
        },
    );

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click(
            gpui_kit::SharedString::from(format!("edit-{}", host.id)),
            cx,
        );
    })
    .unwrap();
    cx.run_until_parked();
    finish_animations(cx, handle);

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.find("host-delete").visible(),
            "edit sheet offers delete"
        );
        window.click("host-name", cx);
        window.press(&secondary("a"), cx);
        window.input("Primary web", cx);
        window.click("host-save", cx);
    })
    .unwrap();
    settle(cx, |cx| {
        HostStore::global(cx).read(cx).hosts()[0].name == "Primary web"
    });
    render(cx, handle);
    assert!(
        !exists(cx, handle, "host-save".into()),
        "sheet closes after saving"
    );
}

#[gpui_kit::test]
async fn search_filters_hosts_across_groups(cx: &mut TestAppContext) {
    let (handle, _) = open_workspace(cx).await;
    let group = create_group(cx, "staging");
    let grouped = create_host(
        cx,
        termon_hosts::HostDraft {
            hostname: "api.staging.internal".into(),
            group_id: Some(group.id),
            ..Default::default()
        },
    );
    let other = create_host(
        cx,
        termon_hosts::HostDraft {
            hostname: "mail.example.com".into(),
            ..Default::default()
        },
    );

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("host-search", cx);
        window.input("api", cx);
    })
    .unwrap();
    cx.run_until_parked();

    // Results are flat: the grouped match shows, the group card and non-match don't.
    assert!(exists(cx, handle, format!("host-card-{}", grouped.id)));
    assert!(!exists(cx, handle, format!("host-card-{}", other.id)));
    assert!(!exists(cx, handle, format!("group-card-{}", group.id)));
}

#[gpui_kit::test]
async fn deleting_a_group_keeps_its_hosts(cx: &mut TestAppContext) {
    use gpui_kit::test::TestQueryExt as _;
    let (handle, _) = open_workspace(cx).await;
    let group = create_group(cx, "old");
    let host = create_host(
        cx,
        termon_hosts::HostDraft {
            hostname: "keep.example.com".into(),
            group_id: Some(group.id),
            ..Default::default()
        },
    );

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.right_click(
            gpui_kit::SharedString::from(format!("group-card-{}", group.id)),
            cx,
        );
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let item = window.find_by_label("Delete group…");
        click_point(window, item.bounds().center(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let delete = window.find_by_label("Delete group");
        click_point(window, delete.bounds().center(), cx);
    })
    .unwrap();

    settle(cx, |cx| HostStore::global(cx).read(cx).groups().is_empty());
    cx.update(|cx| {
        let store = HostStore::global(cx);
        let kept = store.read(cx).host(host.id).expect("host kept");
        assert_eq!(kept.group_id, None);
    });
    assert!(exists(cx, handle, format!("host-card-{}", host.id)));
}

#[gpui_kit::test]
async fn typing_user_at_host_offers_to_add_it_prefilled(cx: &mut TestAppContext) {
    let (handle, _) = open_workspace(cx).await;

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("add-typed-host").is_none());
        window.click("host-search", cx);
        window.input("deploy@web-9.example.com:2222", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("add-typed-host", cx);
    })
    .unwrap();
    cx.run_until_parked();
    finish_animations(cx, handle);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("host-save", cx);
    })
    .unwrap();

    settle(cx, |cx| HostStore::global(cx).read(cx).hosts().len() == 1);
    cx.update(|cx| {
        let store = HostStore::global(cx);
        let host = &store.read(cx).hosts()[0];
        assert_eq!(host.hostname, "web-9.example.com");
        assert_eq!(host.username, "deploy");
        assert_eq!(host.port, 2222);
    });
}

/// A raw chord with the platform's primary modifier: ⌘ on macOS, Ctrl
/// elsewhere. Only for keys a view reads itself (the Files panel, inputs);
/// app commands are pressed with [`key_for`], as their chords differ by
/// platform.
fn secondary(key: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("cmd-{key}")
    } else {
        format!("ctrl-{key}")
    }
}

/// The keys bound to `action` where the focus is now, as a user would press
/// them. Panics if nothing there runs it: the action is unbound there, or
/// another handled binding takes its keys first.
fn key_for(window: &mut gpui_kit::Window, action: &dyn gpui_kit::Action, cx: &mut App) -> String {
    window.render_frame(cx);
    let os = cx.platform_info().os;
    let stack = window.context_stack();
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    // As dispatch does: of the bindings for the keys, in precedence order
    // (disabled ones left out), each handled along the focus path runs in
    // turn until one doesn't pass the key on. GPUI's
    // `highest_precedence_binding_for_action` only looks at the first,
    // handled or not.
    let reaches = |binding: &&gpui_kit::KeyBinding, first: bool| {
        let (matches, _) = keymap.bindings_for_input(binding.keystrokes(), &stack);
        let mut handled = matches
            .iter()
            .filter(|m| window.is_action_available(m.action(), cx));
        if first {
            // Nothing handled ranks above it.
            handled
                .next()
                .is_some_and(|m| m.action().partial_eq(action))
        } else {
            // Ranked below a handler that may pass the key on (an input's
            // Redo with nothing to redo).
            handled.any(|m| m.action().partial_eq(action))
        }
    };
    let binding = keymap
        .bindings_for_action(action)
        .rev()
        .find(|binding| reaches(binding, true))
        .or_else(|| {
            keymap
                .bindings_for_action(action)
                .rev()
                .find(|binding| reaches(binding, false))
        })
        .unwrap_or_else(|| panic!("no key runs {} with focus in {stack:?}", action.name()));
    let keys: Vec<String> = binding
        .keystrokes()
        .iter()
        .map(|keystroke| keystroke.unparse(os))
        .collect();
    assert_eq!(keys.len(), 1, "{} is bound to a sequence", action.name());
    keys.into_iter().next().unwrap()
}

/// Presses the keys bound to `action` where the focus is now.
fn press_action(window: &mut gpui_kit::Window, action: &dyn gpui_kit::Action, cx: &mut App) {
    let key = key_for(window, action, cx);
    window.press(&key, cx);
}

/// [`press_action`] in `handle`'s window, then lets the app settle.
fn press_for(cx: &mut TestAppContext, handle: AnyWindowHandle, action: &dyn gpui_kit::Action) {
    cx.update_window(handle, |_, window, cx| press_action(window, action, cx))
        .unwrap();
    cx.run_until_parked();
}

/// Opens the ⌘K palette, types `query` and confirms the first match.
fn run_in_palette(cx: &mut TestAppContext, handle: AnyWindowHandle, query: &str) {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("host-search", cx);
        press_action(window, &crate::actions::OpenPalette, cx);
    })
    .unwrap();
    cx.run_until_parked();
    finish_animations(cx, handle);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.input(query, cx);
    })
    .unwrap();
    cx.run_until_parked();
    render(cx, handle);
    cx.update_window(handle, |_, window, cx| window.press("enter", cx))
        .unwrap();
    cx.run_until_parked();
    finish_animations(cx, handle);
}

#[gpui_kit::test]
async fn command_palette_runs_commands_and_connects_to_hosts(cx: &mut TestAppContext) {
    let (handle, workspace) = open_workspace(cx).await;
    // A closed local port: connecting fails fast without touching the network.
    let closed_port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    create_host(
        cx,
        termon_hosts::HostDraft {
            name: "Billing database".into(),
            hostname: "127.0.0.1".into(),
            port: closed_port.to_string(),
            username: "deploy".into(),
            ..Default::default()
        },
    );

    run_in_palette(cx, handle, "new host");
    assert!(
        exists(cx, handle, "host-hostname".into()),
        "“New host…” opens the sheet"
    );
    assert!(!exists(cx, handle, "host-delete".into()), "in create mode");

    cx.update_window(handle, |_, window, cx| window.close_sheet(cx))
        .unwrap();
    finish_animations(cx, handle);

    run_in_palette(cx, handle, "billing");
    cx.update(|cx| {
        let session = workspace.read(cx).active_session(cx);
        let session = session.expect("choosing a host opens a session tab");
        assert_eq!(session.read(cx).name(), "Billing database");
    });
    // The refused connection is reported in the tab, with a way to retry.
    let mut reported = false;
    for _ in 0..500 {
        cx.run_until_parked();
        render(cx, handle);
        if exists(cx, handle, "session-error".into()) {
            reported = exists(cx, handle, "session-retry".into());
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(reported, "the failure and Try again are shown");
}

#[gpui_kit::test]
async fn a_typed_password_is_saved_to_the_keychain_not_the_host(cx: &mut TestAppContext) {
    let (handle, _) = open_workspace(cx).await;
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("new-host", cx);
    })
    .unwrap();
    cx.run_until_parked();
    finish_animations(cx, handle);

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.input("db.example.com", cx);
        window.click("host-password", cx);
        window.input("hunter2", cx);
        window.click("host-save", cx);
    })
    .unwrap();
    settle(cx, |cx| HostStore::global(cx).read(cx).hosts().len() == 1);

    let (id, saved) = cx.update(|cx| {
        let store = HostStore::global(cx);
        let host = &store.read(cx).hosts()[0];
        (host.id, host.password_saved)
    });
    assert!(saved, "the host records that a password is saved");
    let password = cx.update(|cx| crate::core(cx).hosts().password(id));
    let password = futures_lite_block_on(password).unwrap().unwrap();
    assert_eq!(password.expose(), "hunter2");

    // Editing offers to forget it instead of showing it.
    cx.update(|cx| {
        cx.update_window(handle, |_, window, cx| {
            crate::hosts::edit_host(id, window, cx)
        })
        .unwrap()
    });
    cx.run_until_parked();
    finish_animations(cx, handle);
    assert!(exists(cx, handle, "host-forget-password".into()));
}

#[gpui_kit::test]
async fn generating_a_key_from_the_palette_saves_it_to_the_library(cx: &mut TestAppContext) {
    let (handle, _) = open_workspace(cx).await;
    settle(cx, |cx| {
        crate::keys::KeyStore::global(cx).read(cx).state() == &crate::store::LoadState::Ready
    });

    run_in_palette(cx, handle, "generate ssh");
    assert!(exists(cx, handle, "generate-key-name".into()));
    cx.update_window(handle, |_, window, cx| window.press("enter", cx))
        .unwrap();
    settle(cx, |cx| {
        crate::keys::KeyStore::global(cx).read(cx).keys().len() == 1
    });

    let key = cx.update(|cx| crate::keys::KeyStore::global(cx).read(cx).keys()[0].clone());
    assert_eq!(key.name, "Termon key");
    assert_eq!(key.algorithm, "ssh-ed25519");
    let clipboard = cx.update(|cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(clipboard.as_deref(), Some(key.public_key.as_str()));

    // Let the dialog finish closing before reopening the palette.
    finish_animations(cx, handle);
    run_in_palette(cx, handle, "go to keys");
    render(cx, handle);

    assert!(exists(cx, handle, format!("key-row-{}", key.id)));
}

/// Waits for a core future from a test thread; service futures complete on
/// the core's own runtime.
fn futures_lite_block_on<T>(future: impl std::future::Future<Output = T>) -> T {
    futures_lite::future::block_on(future)
}

#[gpui_kit::test]
async fn typing_a_destination_in_the_palette_offers_to_add_it(cx: &mut TestAppContext) {
    let (handle, _) = open_workspace(cx).await;
    run_in_palette(cx, handle, "deploy@web.example.com:2222");
    assert!(
        exists(cx, handle, "host-hostname".into()),
        "the new host sheet opened"
    );
    cx.update_window(handle, |_, window, cx| {
        window.click("host-save", cx);
    })
    .unwrap();
    settle(cx, |cx| HostStore::global(cx).read(cx).hosts().len() == 1);
    cx.update(|cx| {
        let store = HostStore::global(cx);
        let host = &store.read(cx).hosts()[0];
        assert_eq!(host.hostname, "web.example.com");
        assert_eq!(host.username, "deploy");
        assert_eq!(host.port, 2222);
    });
}

/// Runs GPUI work until `done` holds, allowing several seconds for network I/O.
fn settle_slowly(cx: &mut TestAppContext, what: &str, done: impl Fn(&App) -> bool) {
    for _ in 0..1000 {
        cx.run_until_parked();
        if cx.update(|cx| done(cx)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("never reached: {what}");
}

fn active_session_text(workspace: &Entity<Workspace>, cx: &App) -> String {
    workspace
        .read(cx)
        .active_session(cx)
        .map(|session| session.read(cx).visible_text())
        .unwrap_or_default()
}

#[gpui_kit::test]
async fn double_clicking_a_host_opens_a_live_terminal(cx: &mut TestAppContext) {
    use termon_ssh::testing::{MethodKind, PASSWORD, TestServer, USER};

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let server = runtime.block_on(TestServer::start(&[MethodKind::Password], None));
    let (handle, workspace) = open_workspace(cx).await;
    let draft = termon_hosts::HostDraft {
        name: "Test box".into(),
        hostname: "127.0.0.1".into(),
        port: server.port.to_string(),
        username: USER.into(),
        ..Default::default()
    };
    let host = cx
        .update(|cx| {
            HostStore::global(cx).update(cx, |store, cx| {
                store.create(
                    draft,
                    termon_core::PasswordChange::Set(termon_core::Secret::new(PASSWORD)),
                    cx,
                )
            })
        })
        .await
        .unwrap();
    settle(cx, |cx| HostStore::global(cx).read(cx).hosts().len() == 1);

    // Double-click: a session tab opens and asks about the unknown host key.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.double_click(
            gpui_kit::SharedString::from(format!("host-card-{}", host.id)),
            cx,
        );
    })
    .unwrap();
    let mut trusted = false;
    for _ in 0..500 {
        cx.run_until_parked();
        render(cx, handle);
        if exists(cx, handle, "session-trust".into()) {
            cx.update_window(handle, |_, window, cx| {
                assert!(window.find("session-fingerprint").visible());
                window.click("session-trust", cx);
            })
            .unwrap();
            trusted = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(trusted, "the host key question never appeared");

    // The shell's greeting arrives, and typing is echoed back.
    settle_slowly(cx, "greeting", |cx| {
        active_session_text(&workspace, cx).contains("welcome")
    });
    let saved = cx
        .update(|cx| crate::core(cx).known_hosts().get("127.0.0.1", server.port))
        .await
        .unwrap()
        .expect("the trusted key is saved");
    assert_eq!(saved.fingerprint, server.fingerprint());
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        for key in ["h", "i", "!"] {
            window.press(key, cx);
        }
    })
    .unwrap();
    settle_slowly(cx, "echo", |cx| {
        active_session_text(&workspace, cx).contains("$ hi!")
    });

    // The server's OS was detected and saved.
    settle_slowly(cx, "os detection", |cx| {
        HostStore::global(cx).read(cx).hosts()[0].os == termon_hosts::HostOs::Ubuntu
    });

    // The network drops. The tab stays with its scrollback, reconnects in
    // the background (the saved key and password need no questions), marks
    // the new shell, and typing works again.
    server.drop_connections();
    settle_slowly(cx, "reconnection", |cx| {
        let text = active_session_text(&workspace, cx);
        text.contains("Reconnected") && text.trim_end().ends_with("$")
    });
    let text = cx.update(|cx| active_session_text(&workspace, cx));
    assert!(text.contains("$ hi!"), "scrollback was lost:\n{text}");
    cx.update(|cx| assert_eq!(workspace.read(cx).sessions(cx).len(), 1));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("session-reconnecting").is_none());
        for key in ["o", "k"] {
            window.press(key, cx);
        }
    })
    .unwrap();
    settle_slowly(cx, "echo after reconnecting", |cx| {
        active_session_text(&workspace, cx).contains("$ ok")
    });

    // Closing the tab returns to the library.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        press_action(window, &crate::sessions::CloseTab, cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        assert!(workspace.read(cx).active_session(cx).is_none());
        assert!(workspace.read(cx).sessions(cx).is_empty());
    });
    drop(server);
    runtime.shutdown_background();
}

#[gpui_kit::test]
async fn the_default_themes_are_termon_with_their_own_terminal_colours(cx: &mut TestAppContext) {
    use termon_terminal::Rgb;
    let _ = open_workspace(cx).await;
    for (preference, name, background, red) in [
        (
            ThemePreference::Dark,
            "Termon Dark",
            Rgb::new(0x19, 0x17, 0x1f),
            Rgb::new(0xec, 0x48, 0x99),
        ),
        (
            ThemePreference::Light,
            "Termon Light",
            Rgb::new(0xf0, 0xf0, 0xf5),
            Rgb::new(0xa3, 0x2d, 0x68),
        ),
    ] {
        cx.update(|cx| {
            let appearance = termon_settings::AppearanceSettings {
                theme: preference,
                ..Default::default()
            };
            crate::theme::apply(&appearance, None, cx);
            assert_eq!(cx.theme().theme_name().as_ref(), name);
            // The file's terminal block, not colours derived from the UI.
            let palette = crate::theme::terminal_palette(cx);
            assert_eq!(palette.background, background, "{name}");
            assert_eq!(palette.ansi[1], red, "{name}");
        });
    }
}

#[gpui_kit::test]
async fn terminal_colors_stay_legible_in_light_and_dark_themes(cx: &mut TestAppContext) {
    let (handle, _) = open_workspace(cx).await;
    for _ in 0..2 {
        cx.update(|cx| {
            let palette = crate::theme::terminal_palette(cx);
            let mode = cx.theme().mode;
            let bg = palette.background;
            assert!(palette.foreground.contrast(bg) >= 4.5, "{mode:?} text");
            // Red, green, yellow, blue, magenta, cyan and their bright variants
            // (bright is also how bold text is drawn).
            for i in (1..=6).chain(9..=14) {
                let ratio = palette.ansi[i].contrast(bg);
                assert!(
                    ratio >= crate::theme::MIN_TERMINAL_CONTRAST,
                    "{mode:?} ANSI color {i} has contrast {ratio:.2}"
                );
            }
        });
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click("toggle-theme", cx);
        })
        .unwrap();
        cx.run_until_parked();
    }
}

#[gpui_kit::test]
async fn borders_are_faint_but_visible_in_every_bundled_theme(cx: &mut TestAppContext) {
    use crate::theme::colors::colors;
    use crate::theme::contrast_over;
    let _ = open_workspace(cx).await;
    for mode in [ThemeMode::Light, ThemeMode::Dark] {
        let names = cx.update(|cx| crate::theme::theme_names(mode, cx));
        for name in names {
            cx.update(|cx| {
                let appearance = termon_settings::AppearanceSettings {
                    theme: if mode.is_dark() {
                        ThemePreference::Dark
                    } else {
                        ThemePreference::Light
                    },
                    light_theme: name.to_string(),
                    dark_theme: name.to_string(),
                    ..Default::default()
                };
                crate::theme::apply(&appearance, None, cx);
                let c = colors(cx);
                let border = contrast_over(c.border, c.bg);
                let divider = contrast_over(c.divider, c.bg);
                assert!(
                    (1.1..=1.6).contains(&border),
                    "{name}: border contrast {border:.2}"
                );
                assert!(
                    divider > 1.03 && divider < border,
                    "{name}: divider contrast {divider:.2} (border {border:.2})"
                );
                // Text roles stay readable on the page and on cards; where
                // the theme's own text is softer than the target, as strong
                // as that. Warm Dark keeps its exact design values.
                use crate::theme::colors::{
                    HOUSE_DARK, MIN_FG_2_CONTRAST, MIN_META_CONTRAST, MIN_MUTED_CONTRAST,
                };
                let strongest = contrast_over(c.fg, c.bg).min(contrast_over(c.fg, c.surface));
                let roles = if name.as_ref() == HOUSE_DARK {
                    vec![]
                } else {
                    vec![
                        ("fg_2", c.fg_2, MIN_FG_2_CONTRAST),
                        ("muted", c.muted, MIN_MUTED_CONTRAST),
                        ("meta", c.meta, MIN_META_CONTRAST),
                    ]
                };
                for (role, color, min) in roles {
                    let want = min.min(strongest) - 0.01;
                    for (over, under) in [("background", c.bg), ("surface", c.surface)] {
                        let ratio = contrast_over(color, under);
                        assert!(ratio >= want, "{name}: {role} on {over} {ratio:.2}");
                    }
                }
                // GPUI Kit's own controls draw with the same soft hairlines.
                let theme = cx.theme();
                assert_eq!(theme.muted_foreground, c.muted, "{name}: kit muted text");
                assert_eq!(theme.border, c.border, "{name}: kit border");
                let input = contrast_over(theme.input, c.bg);
                assert!(
                    (1.1..=1.7).contains(&input),
                    "{name}: input border contrast {input:.2}"
                );
                // A change of background separates the bars from the content;
                // a line is added only where the title bar matches the page.
                assert_eq!(theme.status_bar_border.a, 0., "{name}: status bar line");
                let title_differs = crate::theme::backgrounds_differ(theme.title_bar, c.bg);
                let expected = if title_differs { 0. } else { c.divider.a };
                assert_eq!(theme.title_bar_border.a, expected, "{name}: title bar line");
                // Focus stays clearly visible.
                let ring = contrast_over(theme.ring, c.bg);
                assert!(
                    ring >= crate::theme::MIN_FOCUS_CONTRAST,
                    "{name}: focus ring contrast {ring:.2}"
                );
            });
        }
    }
}

#[gpui_kit::test]
async fn a_server_outage_keeps_the_tab_and_offers_reconnect_now(cx: &mut TestAppContext) {
    use termon_ssh::testing::{MethodKind, PASSWORD, TestServer, USER};

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut server = runtime.block_on(TestServer::start(&[MethodKind::Password], None));
    let (handle, workspace) = open_workspace(cx).await;
    let draft = termon_hosts::HostDraft {
        name: "Flaky box".into(),
        hostname: "127.0.0.1".into(),
        port: server.port.to_string(),
        username: USER.into(),
        ..Default::default()
    };
    let host = cx
        .update(|cx| {
            HostStore::global(cx).update(cx, |store, cx| {
                store.create(
                    draft,
                    termon_core::PasswordChange::Set(termon_core::Secret::new(PASSWORD)),
                    cx,
                )
            })
        })
        .await
        .unwrap();
    settle(cx, |cx| HostStore::global(cx).read(cx).hosts().len() == 1);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.double_click(
            gpui_kit::SharedString::from(format!("host-card-{}", host.id)),
            cx,
        );
    })
    .unwrap();
    for _ in 0..500 {
        cx.run_until_parked();
        if exists(cx, handle, "session-trust".into()) {
            cx.update_window(handle, |_, window, cx| window.click("session-trust", cx))
                .unwrap();
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    settle_slowly(cx, "greeting", |cx| {
        active_session_text(&workspace, cx).contains("welcome")
    });

    // The server goes away. After the immediate retry fails, the bar counts
    // down to the next attempt; the terminal and its text stay.
    server.stop();
    for _ in 0..1000 {
        cx.run_until_parked();
        if exists(cx, handle, "session-reconnect-now".into()) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(exists(cx, handle, "session-reconnect-now".into()));
    cx.update(|cx| {
        assert!(active_session_text(&workspace, cx).contains("welcome"));
        assert_eq!(workspace.read(cx).sessions(cx).len(), 1);
    });

    // Typing while it's down goes nowhere, now or later.
    cx.update_window(handle, |_, window, cx| {
        window.press("z", cx);
        window.press("z", cx);
    })
    .unwrap();

    // The server is back; "Reconnect now" skips the wait.
    runtime.block_on(server.resume());
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("session-reconnect-now", cx);
    })
    .unwrap();
    settle_slowly(cx, "reconnection", |cx| {
        let text = active_session_text(&workspace, cx);
        text.contains("Reconnected") && text.trim_end().ends_with("$")
    });
    let text = cx.update(|cx| active_session_text(&workspace, cx));
    assert!(!text.contains("zz"), "offline typing was sent:\n{text}");
    assert!(!exists(cx, handle, "session-reconnecting".into()));
    drop(server);
    runtime.shutdown_background();
}

#[gpui_kit::test]
async fn the_completion_menu_completes_with_tab_and_learns_commands(cx: &mut TestAppContext) {
    use termon_ssh::testing::{MethodKind, PASSWORD, TestServer, USER};

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let server = runtime.block_on(TestServer::start(&[MethodKind::Password], None));
    let (handle, workspace) = open_workspace(cx).await;
    let draft = termon_hosts::HostDraft {
        name: "Box".into(),
        hostname: "127.0.0.1".into(),
        port: server.port.to_string(),
        username: USER.into(),
        ..Default::default()
    };
    let host = cx
        .update(|cx| {
            HostStore::global(cx).update(cx, |store, cx| {
                store.create(
                    draft,
                    termon_core::PasswordChange::Set(termon_core::Secret::new(PASSWORD)),
                    cx,
                )
            })
        })
        .await
        .unwrap();
    settle(cx, |cx| HostStore::global(cx).read(cx).hosts().len() == 1);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.double_click(
            gpui_kit::SharedString::from(format!("host-card-{}", host.id)),
            cx,
        );
    })
    .unwrap();
    for _ in 0..500 {
        cx.run_until_parked();
        if exists(cx, handle, "session-trust".into()) {
            cx.update_window(handle, |_, window, cx| window.click("session-trust", cx))
                .unwrap();
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    settle_slowly(cx, "prompt", |cx| {
        active_session_text(&workspace, cx).contains("welcome")
    });
    let press = |cx: &mut TestAppContext, keys: &[&str]| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            for key in keys {
                window.press(key, cx);
            }
        })
        .unwrap();
    };
    let wait_for_menu = |cx: &mut TestAppContext, open: bool| {
        for _ in 0..500 {
            // A new list shows after a pause in typing (test time).
            cx.executor().advance_clock(Duration::from_millis(20));
            cx.run_until_parked();
            if exists(cx, handle, "completion-menu".into()) == open {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let text = cx.update(|cx| active_session_text(&workspace, cx));
        panic!(
            "the menu never {}:\n{}",
            if open { "opened" } else { "closed" },
            text.trim_end()
        );
    };

    // A command name completes with Tab.
    press(cx, &["s", "y", "s", "t"]);
    wait_for_menu(cx, true);
    press(cx, &["tab"]);
    // Completing a word adds the space after it, as shells do (the screen
    // text has trailing blanks trimmed).
    settle_slowly(cx, "command completed", |cx| {
        active_session_text(&workspace, cx).contains("$ systemctl")
    });

    // Then its subcommand, from the built-in spec.
    press(cx, &["r", "e", "s"]);
    wait_for_menu(cx, true);
    press(cx, &["tab"]);
    settle_slowly(cx, "subcommand completed", |cx| {
        active_session_text(&workspace, cx).contains("$ systemctl restart")
    });

    // Enter runs it (the shell's own line), and it's remembered.
    press(cx, &["n", "g", "i", "n", "x", "enter"]);
    settle_slowly(cx, "fresh prompt", |cx| {
        active_session_text(&workspace, cx)
            .trim_end()
            .ends_with("$")
    });
    let mut saved = Vec::new();
    for _ in 0..500 {
        saved = cx
            .update(|cx| crate::core(cx).history().load(host.id))
            .await
            .unwrap();
        if !saved.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].command, "systemctl restart nginx");
    assert!(saved[0].this_host);

    // History comes first next time; Esc closes the menu, and Tab then goes
    // to the shell instead.
    press(cx, &["s", "y"]);
    wait_for_menu(cx, true);
    press(cx, &["escape"]);
    wait_for_menu(cx, false);
    press(cx, &["enter"]);

    // ↓ then Enter picks the history line and runs it.
    press(cx, &["s", "y"]);
    wait_for_menu(cx, true);
    press(cx, &["down", "up", "enter"]);
    settle_slowly(cx, "history line run", |cx| {
        active_session_text(&workspace, cx)
            .matches("$ systemctl restart nginx\n")
            .count()
            == 2
    });
    let mut uses = 0;
    for _ in 0..500 {
        uses = cx
            .update(|cx| crate::core(cx).history().load(host.id))
            .await
            .unwrap()
            .iter()
            .find(|e| e.command == "systemctl restart nginx")
            .map_or(0, |e| e.uses);
        if uses == 2 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(uses, 2, "running it from the menu counts as a use");

    // With no menu, Tab goes to the shell (here echoed as a tab stop).
    press(cx, &["x", "q"]);
    press(cx, &["tab", "z"]);
    settle_slowly(cx, "tab reached the shell", |cx| {
        active_session_text(&workspace, cx).contains("$ xq    z")
    });
    drop(server);
    runtime.shutdown_background();
}

#[gpui_kit::test]
async fn the_sidebar_navigates_by_click_and_keyboard_and_shows_counts(cx: &mut TestAppContext) {
    use crate::shell::Destination;
    let (handle, workspace) = open_workspace(cx).await;
    create_host(
        cx,
        termon_hosts::HostDraft {
            hostname: "web.example.com".into(),
            favorite: true,
            ..Default::default()
        },
    );
    settle(cx, |cx| HostStore::global(cx).read(cx).hosts().len() == 1);
    // Wide window: labels and counts and Settings; where data lives is in the
    // status bar.
    assert!(!workspace.read_with(cx, |w, _| w.sidebar_compact()));
    for id in [
        "nav-hosts-count",
        "nav-favorites-count",
        "nav-settings",
        "storage-status",
    ] {
        assert!(exists(cx, handle, id.into()), "{id} missing");
    }
    assert!(!exists(cx, handle, "nav-settings-count".into()));
    // No snippets: no "0".
    assert!(!exists(cx, handle, "nav-snippets-count".into()));

    cx.update_window(handle, |_, window, cx| window.click("nav-favorites", cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        workspace.read_with(cx, |w, _| w.destination()),
        Destination::Favorites
    );

    // ↓ moves focus to the next row, Enter opens it and keeps focus there.
    let sidebar = workspace.read_with(cx, |w, _| w.sidebar().clone());
    cx.update_window(handle, |_, window, cx| {
        let row = sidebar.read(cx).row_focus(1);
        window.focus(&row, cx);
        window.render_frame(cx);
        window.press("down", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(
        workspace.read_with(cx, |w, _| w.destination()),
        Destination::Keys
    );
    cx.update_window(handle, |_, window, cx| {
        window.press("up", cx);
        window.press("up", cx);
        window.press("space", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(
        workspace.read_with(cx, |w, _| w.destination()),
        Destination::Hosts
    );
}

#[gpui_kit::test]
async fn the_sidebar_toggle_saves_compact_mode_and_hides_counts(cx: &mut TestAppContext) {
    let (handle, workspace) = open_workspace(cx).await;
    // Counts show for non-empty sections only.
    create_host(
        cx,
        termon_hosts::HostDraft {
            hostname: "web.example.com".into(),
            ..Default::default()
        },
    );
    settle(cx, |cx| HostStore::global(cx).read(cx).hosts().len() == 1);
    render(cx, handle);
    assert!(exists(cx, handle, "nav-hosts-count".into()));

    cx.update_window(handle, |_, window, cx| window.click("collapse", cx))
        .unwrap();
    cx.run_until_parked();
    render(cx, handle);
    assert!(workspace.read_with(cx, |w, _| w.sidebar_compact()));
    assert!(!exists(cx, handle, "nav-hosts-count".into()));
    assert!(exists(cx, handle, "nav-hosts".into()));
    settle(cx, |cx| {
        crate::core(cx)
            .settings()
            .load_blocking()
            .unwrap()
            .layout
            .sidebar_collapsed
    });
}

#[gpui_kit::test]
async fn a_narrow_window_is_compact_and_the_toggle_expands_it_without_saving(
    cx: &mut TestAppContext,
) {
    let (handle, workspace) = open_workspace_sized(cx, 900.).await;
    // Counts show for non-empty sections only.
    create_host(
        cx,
        termon_hosts::HostDraft {
            hostname: "web.example.com".into(),
            ..Default::default()
        },
    );
    settle(cx, |cx| HostStore::global(cx).read(cx).hosts().len() == 1);
    render(cx, handle);
    assert!(workspace.read_with(cx, |w, _| w.sidebar_compact()));
    assert!(!exists(cx, handle, "nav-hosts-count".into()));

    cx.update_window(handle, |_, window, cx| window.click("collapse", cx))
        .unwrap();
    cx.run_until_parked();
    render(cx, handle);
    assert!(!workspace.read_with(cx, |w, _| w.sidebar_compact()));
    assert!(exists(cx, handle, "nav-hosts-count".into()));
    cx.run_until_parked();
    let saved = cx.update(|cx| {
        crate::core(cx)
            .settings()
            .load_blocking()
            .unwrap()
            .layout
            .sidebar_collapsed
    });
    assert!(!saved, "a narrow-window expand is not saved");
}

#[gpui_kit::test]
async fn compact_sidebar_rows_name_themselves_in_a_tooltip(cx: &mut TestAppContext) {
    let (handle, workspace) = open_workspace(cx).await;
    cx.update_window(handle, |_, window, cx| window.click("collapse", cx))
        .unwrap();
    cx.run_until_parked();
    render(cx, handle);
    assert!(workspace.read_with(cx, |w, _| w.sidebar_compact()));
    // No visible text: the label names the row.
    let label = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.find("nav-keys").label().map(str::to_owned)
        })
        .unwrap();
    assert_eq!(label.as_deref(), Some("Keys"));
    assert!(!exists(cx, handle, "nav-keys-tooltip".into()));

    cx.update_window(handle, |_, window, cx| window.hover("nav-keys", cx))
        .unwrap();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert!(exists(cx, handle, "nav-keys-tooltip".into()));
}

#[gpui_kit::test]
async fn hovering_a_sidebar_row_shows_its_shortcut_in_place_of_the_count(cx: &mut TestAppContext) {
    let (handle, _) = open_workspace(cx).await;
    create_host(
        cx,
        termon_hosts::HostDraft {
            hostname: "web.example.com".into(),
            ..Default::default()
        },
    );
    settle(cx, |cx| HostStore::global(cx).read(cx).hosts().len() == 1);
    render(cx, handle);
    assert!(exists(cx, handle, "nav-hosts-count".into()));
    assert!(!exists(cx, handle, "nav-hosts-shortcut".into()));

    cx.update_window(handle, |_, window, cx| window.hover("nav-hosts", cx))
        .unwrap();
    cx.run_until_parked();
    assert!(exists(cx, handle, "nav-hosts-shortcut".into()));
    assert!(!exists(cx, handle, "nav-hosts-count".into()));
    // Only the hovered row swaps.
    assert!(!exists(cx, handle, "nav-keys-shortcut".into()));

    cx.update_window(handle, |_, window, cx| window.hover("nav-keys", cx))
        .unwrap();
    cx.run_until_parked();
    assert!(exists(cx, handle, "nav-keys-shortcut".into()));
    assert!(exists(cx, handle, "nav-hosts-count".into()));
    assert!(!exists(cx, handle, "nav-hosts-shortcut".into()));
}

#[gpui_kit::test]
async fn a_session_tab_dot_shows_the_connection(cx: &mut TestAppContext) {
    let (_runtime, _server, handle, _) = live_session(cx).await;
    let label = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window
                .find(gpui_kit::ElementId::from(("tab-status", 0usize)))
                .label()
                .map(str::to_owned)
        })
        .unwrap();
    assert_eq!(label.as_deref(), Some("Connected"));
}

#[gpui_kit::test]
async fn keys_and_snippets_centre_their_content(cx: &mut TestAppContext) {
    let (handle, _) = open_workspace_sized(cx, 1600.).await;
    for (nav, column, scroll) in [
        ("nav-keys", "keys-column", "keys-page"),
        ("nav-snippets", "snippets-column", "snippets-page"),
    ] {
        let (column, page) = cx
            .update_window(handle, |_, window, cx| {
                window.click(nav, cx);
                window.render_frame(cx);
                (window.find(column).bounds(), window.find(scroll).bounds())
            })
            .unwrap();
        assert!(column.size.width < page.size.width, "{column:?} is capped");
        let left = column.left() - page.left();
        let right = page.right() - column.right();
        assert!(
            (left - right).abs() <= gpui_kit::px(1.),
            "{nav}: {left:?} left of the column, {right:?} right"
        );
    }
}

#[gpui_kit::test]
async fn the_library_tab_is_a_design_tab(cx: &mut TestAppContext) {
    let (handle, _) = open_workspace(cx).await;
    assert!(exists(cx, handle, "tab-library".into()));
    assert!(exists(cx, handle, "session-tabs".into()));
}

/// Connects to a fresh test server and waits for its greeting.
async fn live_session(
    cx: &mut TestAppContext,
) -> (
    tokio::runtime::Runtime,
    termon_ssh::testing::TestServer,
    AnyWindowHandle,
    Entity<Workspace>,
) {
    use termon_ssh::testing::{MethodKind, PASSWORD, TestServer, USER};
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let server = runtime.block_on(TestServer::start(&[MethodKind::Password], None));
    let (handle, workspace) = open_workspace(cx).await;
    let draft = termon_hosts::HostDraft {
        name: "Box".into(),
        hostname: "127.0.0.1".into(),
        port: server.port.to_string(),
        username: USER.into(),
        ..Default::default()
    };
    let host = cx
        .update(|cx| {
            HostStore::global(cx).update(cx, |store, cx| {
                store.create(
                    draft,
                    termon_core::PasswordChange::Set(termon_core::Secret::new(PASSWORD)),
                    cx,
                )
            })
        })
        .await
        .unwrap();
    settle(cx, |cx| HostStore::global(cx).read(cx).hosts().len() == 1);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.double_click(
            gpui_kit::SharedString::from(format!("host-card-{}", host.id)),
            cx,
        );
    })
    .unwrap();
    for _ in 0..500 {
        cx.run_until_parked();
        if exists(cx, handle, "session-trust".into()) {
            cx.update_window(handle, |_, window, cx| window.click("session-trust", cx))
                .unwrap();
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    settle_slowly(cx, "prompt", |cx| {
        active_session_text(&workspace, cx).contains("welcome")
    });
    (runtime, server, handle, workspace)
}

/// Commits text through the platform text-input path, as an IME does.
fn commit_text(
    cx: &mut TestAppContext,
    handle: AnyWindowHandle,
    workspace: &Entity<Workspace>,
    text: &str,
) {
    let session = workspace.read_with(cx, |w, cx| w.active_session(cx).unwrap());
    cx.update_window(handle, |_, window, cx| {
        let bounds = Bounds::new(Default::default(), size(px(800.), px(600.)));
        gpui_kit::test::TestInput::new(gpui_kit::ElementInputHandler::new(bounds, session), window)
            .commit_text(text, cx);
    })
    .unwrap();
}

fn server_input(server: &termon_ssh::testing::TestServer) -> String {
    String::from_utf8_lossy(&server.seen().input).into_owned()
}

#[gpui_kit::test]
async fn input_methods_compose_text_and_commit_it_to_the_server(cx: &mut TestAppContext) {
    let (_runtime, server, handle, workspace) = live_session(cx).await;
    let session = workspace.read_with(cx, |w, cx| w.active_session(cx).unwrap());

    // A dead key: the accent is shown at the cursor, nothing is sent yet.
    cx.update_window(handle, |_, window, cx| {
        let bounds = Bounds::new(Default::default(), size(px(800.), px(600.)));
        gpui_kit::test::TestInput::new(
            gpui_kit::ElementInputHandler::new(bounds, session.clone()),
            window,
        )
        .compose_text(None, "´", None, cx);
    })
    .unwrap();
    assert_eq!(
        session.read_with(cx, |v, _| v.marked_text().map(str::to_owned)),
        Some("´".into())
    );
    assert!(!server_input(&server).contains('´'));

    // Committing replaces the composition and goes to the shell.
    commit_text(cx, handle, &workspace, "é");
    assert_eq!(
        session.read_with(cx, |v, _| v.marked_text().map(str::to_owned)),
        None
    );
    settle_slowly(cx, "echo", |cx| {
        active_session_text(&workspace, cx).contains("$ é")
    });
    commit_text(cx, handle, &workspace, "日本");
    settle_slowly(cx, "cjk echo", |cx| {
        active_session_text(&workspace, cx).contains("$ é日本")
    });
    assert!(server_input(&server).contains("é日本"));

    // Plain keys still arrive (through the same path).
    cx.update_window(handle, |_, window, cx| {
        window.press("a", cx);
        window.press("enter", cx);
    })
    .unwrap();
    settle_slowly(cx, "line", |_| server_input(&server).ends_with("é日本a\r"));
}

#[gpui_kit::test]
async fn programs_with_mouse_reporting_get_clicks_and_shift_still_selects(cx: &mut TestAppContext) {
    let (_runtime, server, handle, workspace) = live_session(cx).await;
    // The test shell echoes input, so typing the mode switch turns it on:
    // click reports in SGR encoding, plus a title.
    commit_text(
        cx,
        handle,
        &workspace,
        "\u{1b}[?1000h\u{1b}[?1006h\u{1b}]0;deploy logs\u{7}",
    );
    settle_slowly(cx, "title", |cx| {
        workspace
            .read(cx)
            .active_session(cx)
            .unwrap()
            .read(cx)
            .title()
            .as_deref()
            == Some("deploy logs")
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("terminal", cx);
    })
    .unwrap();
    settle_slowly(cx, "press and release", |_| {
        let input = server_input(&server);
        input.contains("\u{1b}[<0;") && input.contains("m")
    });
    let reports = server_input(&server).matches("\u{1b}[<0;").count();
    assert_eq!(reports, 2, "one press and one release");

    // Shift-click is the user's: a selection, no report.
    cx.update_window(handle, |_, window, cx| {
        window.click_with_modifiers("terminal", gpui_kit::Modifiers::shift(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    std::thread::sleep(Duration::from_millis(50));
    cx.run_until_parked();
    assert_eq!(server_input(&server).matches("\u{1b}[<0;").count(), 2);
}

#[gpui_kit::test]
async fn find_select_all_and_zoom_work_from_the_keyboard(cx: &mut TestAppContext) {
    let (_runtime, _server, handle, _workspace) = live_session(cx).await;
    let press = |cx: &mut TestAppContext, key: &str| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.press(key, cx);
        })
        .unwrap();
        cx.run_until_parked();
    };

    // Select all + copy takes the whole screen.
    press_for(cx, handle, &crate::sessions::SelectAll);
    press_for(cx, handle, &crate::sessions::Copy);
    let copied = cx
        .update(|cx| cx.read_from_clipboard().and_then(|i| i.text()))
        .unwrap();
    assert!(copied.contains("welcome"), "{copied:?}");

    // Find: a match selects it; a miss says so; Esc closes.
    press_for(cx, handle, &crate::sessions::Find);
    assert!(exists(cx, handle, "find-bar".into()));
    cx.update_window(handle, |_, window, cx| window.input("WELCOME", cx))
        .unwrap();
    cx.run_until_parked();
    assert!(
        exists(cx, handle, "find-missed".into()),
        "capitals are case-sensitive"
    );
    cx.update_window(handle, |_, window, cx| {
        for _ in 0.."WELCOME".len() {
            window.press("backspace", cx);
        }
        window.input("welc", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(!exists(cx, handle, "find-missed".into()));
    // Esc closes the bar; the match stays selected for ⌘C.
    press(cx, "escape");
    assert!(!exists(cx, handle, "find-bar".into()));
    press_for(cx, handle, &crate::sessions::Copy);
    let copied = cx
        .update(|cx| cx.read_from_clipboard().and_then(|i| i.text()))
        .unwrap();
    assert_eq!(copied, "welc");

    // Zoom is saved; ⌘0 goes back to the theme's size.
    let theme_size = cx.update(|cx| f32::from(cx.theme().mono_font_size).round() as u16);
    press_for(cx, handle, &crate::sessions::IncreaseFontSize);
    settle(cx, |cx| {
        crate::settings::SettingsModel::global(cx)
            .read(cx)
            .settings()
            .terminal
            .font_size
            == Some(theme_size + 1)
    });
    press_for(cx, handle, &crate::sessions::ResetFontSize);
    settle(cx, |cx| {
        crate::settings::SettingsModel::global(cx)
            .read(cx)
            .settings()
            .terminal
            .font_size
            .is_none()
    });
}

#[gpui_kit::test]
async fn the_settings_page_scrolls(cx: &mut TestAppContext) {
    let (handle, workspace) = open_workspace(cx).await;
    cx.update_window(handle, |_, window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.open_settings(crate::settings::SettingsSection::Terminal, window, cx)
        })
    })
    .unwrap();
    cx.run_until_parked();
    let top = |cx: &mut TestAppContext| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.find("clear-history").bounds().origin.y
        })
        .unwrap()
    };
    let before = top(cx);
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_event(
            gpui_kit::PlatformInput::Scroll(gpui_kit::ScrollEvent {
                position: gpui_kit::point(px(700.), px(400.)),
                delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-300.))),
                ..Default::default()
            }),
            cx,
        );
    })
    .unwrap();
    cx.run_until_parked();
    let after = top(cx);
    assert!(
        after < before - px(100.),
        "the page didn't scroll: {before:?} → {after:?}"
    );
}

/// Scrolls the pointer's area by `dy` pixels (negative: content moves up).
fn scroll_at(cx: &mut TestAppContext, handle: AnyWindowHandle, x: f32, y: f32, dy: f32) {
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_event(
            gpui_kit::PlatformInput::Scroll(gpui_kit::ScrollEvent {
                position: gpui_kit::point(px(x), px(y)),
                delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(dy))),
                ..Default::default()
            }),
            cx,
        );
    })
    .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
async fn the_hosts_page_scrolls_in_grid_and_list(cx: &mut TestAppContext) {
    let (handle, _) = open_workspace(cx).await;
    let mut last = None;
    for i in 0..40 {
        last = Some(create_host(
            cx,
            termon_hosts::HostDraft {
                name: format!("host-{i:02}"),
                hostname: format!("h{i}.example.com"),
                ..Default::default()
            },
        ));
    }
    settle(cx, |cx| HostStore::global(cx).read(cx).hosts().len() == 40);
    let last = last.unwrap();
    for (layout, prefix) in [(None, "host-card"), (Some("layout-list"), "host-row")] {
        if let Some(toggle) = layout {
            cx.update_window(handle, |_, window, cx| window.click(toggle, cx))
                .unwrap();
            cx.run_until_parked();
        }
        let id = format!("{prefix}-{}", last.id);
        let y = |cx: &mut TestAppContext| {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window
                    .find(gpui_kit::SharedString::from(id.clone()))
                    .bounds()
                    .origin
                    .y
            })
            .unwrap()
        };
        let before = y(cx);
        scroll_at(cx, handle, 700., 400., -400.);
        let after = y(cx);
        assert!(
            after < before - px(100.),
            "{prefix}: didn't scroll: {before:?} → {after:?}"
        );
        scroll_at(cx, handle, 700., 400., 4000.);
    }
}

#[gpui_kit::test]
async fn the_hosts_page_is_driven_from_the_keyboard(cx: &mut TestAppContext) {
    use gpui_kit::test::TestQueryExt as _;
    let (handle, workspace) = open_workspace(cx).await;
    let group = create_group(cx, "prod");
    let host = create_host(
        cx,
        termon_hosts::HostDraft {
            name: "Box".into(),
            hostname: "127.0.0.1".into(),
            port: "1".into(),
            username: "deploy".into(),
            ..Default::default()
        },
    );
    let press = |cx: &mut TestAppContext, key: &str| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.press(key, cx);
        })
        .unwrap();
        cx.run_until_parked();
    };

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from("host-search"), cx);
    })
    .unwrap();
    cx.run_until_parked();

    // ↓ leaves the search for the first item (the group), → moves to the host.
    press(cx, "down");
    press(cx, "right");
    // Delete asks first; Cancel keeps the host.
    press(cx, "delete");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let cancel = window.find_by_label("Cancel");
        click_point(window, cancel.bounds().center(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| assert!(HostStore::global(cx).read(cx).host(host.id).is_some()));

    // Enter connects the selected host in a new tab.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click(
            gpui_kit::SharedString::from(format!("host-card-{}", host.id)),
            cx,
        );
    })
    .unwrap();
    cx.run_until_parked();
    press(cx, "enter");
    cx.update(|cx| assert_eq!(workspace.read(cx).sessions(cx).len(), 1, "enter connects"));

    // Back on the hosts page, ← then Enter opens the group.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from("tab-library"), cx);
        window.render_frame(cx);
        window.click(
            gpui_kit::SharedString::from(format!("host-card-{}", host.id)),
            cx,
        );
    })
    .unwrap();
    cx.run_until_parked();
    press(cx, "left");
    press(cx, "enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .try_find(gpui_kit::SharedString::from("empty-new-host"))
                .is_some(),
            "the empty group is open"
        );
        assert!(
            window
                .try_find(gpui_kit::SharedString::from(format!(
                    "group-card-{}",
                    group.id
                )))
                .is_none(),
            "inside the group, its chip is gone"
        );
    })
    .unwrap();
}

/// Waits (letting the SSH runtime work) until `done` holds after a frame.
fn settle_window(
    cx: &mut TestAppContext,
    handle: AnyWindowHandle,
    what: &str,
    done: impl Fn(&mut gpui_kit::Window) -> bool,
) {
    for _ in 0..500 {
        cx.run_until_parked();
        let ok = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                done(window)
            })
            .unwrap();
        if ok {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timed out waiting for {what}");
}

fn row_shown(window: &mut gpui_kit::Window, name: &str) -> bool {
    window
        .try_find(gpui_kit::SharedString::from(format!("file-row-{name}")))
        .is_some()
}

/// Drops local files onto the Files panel, as Finder would.
fn drop_files(cx: &mut TestAppContext, handle: AnyWindowHandle, paths: Vec<std::path::PathBuf>) {
    let at = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.find("files-scroll").bounds().center()
        })
        .unwrap();
    for event in [
        gpui_kit::FileDropEvent::Entered {
            position: at,
            paths: gpui_kit::ExternalPaths(paths.into()),
        },
        gpui_kit::FileDropEvent::Pending { position: at },
        gpui_kit::FileDropEvent::Submit { position: at },
    ] {
        cx.update_window(handle, |_, window, cx| {
            window.dispatch_event(gpui_kit::PlatformInput::FileDrop(event), cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();
    }
    let started = cx
        .update_window(handle, |_, window, _| {
            window
                .try_find(gpui_kit::ElementId::from(("transfer", 2usize)))
                .is_some()
        })
        .unwrap();
    assert!(started, "the drop started an upload");
    // (The last input was the keyboard: drops must work regardless.)
}

#[gpui_kit::test]
async fn the_files_panel_browses_and_transfers_over_the_session(cx: &mut TestAppContext) {
    use gpui_kit::test::TestQueryExt as _;
    let scratch = std::env::temp_dir().join(format!("termon-ui-files-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    let (remote, local, downloads) = (
        scratch.join("remote"),
        scratch.join("local"),
        scratch.join("dl"),
    );
    for dir in [&remote, &local, &downloads] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::create_dir(remote.join("docs")).unwrap();
    std::fs::write(remote.join("docs/a.txt"), b"in docs").unwrap();
    std::fs::write(remote.join("notes.txt"), b"hello").unwrap();
    cx.update(|cx| cx.set_global(crate::files::DownloadFolder(downloads.clone())));

    let (_runtime, server, handle, _workspace) = live_session(cx).await;
    server.serve_files(&remote);
    let press = |cx: &mut TestAppContext, key: &str| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.press(key, cx);
        })
        .unwrap();
        cx.run_until_parked();
    };

    // ⌘⇧E opens the panel on the session's connection, at the home folder.
    press_for(cx, handle, &crate::sessions::ToggleFiles);
    settle_window(cx, handle, "the listing", |w| row_shown(w, "notes.txt"));
    assert!(
        cx.update_window(handle, |_, w, _| row_shown(w, "docs"))
            .unwrap()
    );

    // Double-clicking a file downloads it to the download folder.
    cx.update_window(handle, |_, window, cx| {
        window.double_click("file-row-notes.txt", cx)
    })
    .unwrap();
    for _ in 0..500 {
        cx.run_until_parked();
        if std::fs::read(downloads.join("notes.txt")).is_ok_and(|b| b == b"hello") {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        std::fs::read(downloads.join("notes.txt")).unwrap(),
        b"hello"
    );

    // Double-clicking a folder opens it; the parent is one key away.
    cx.update_window(handle, |_, window, cx| {
        window.double_click("file-row-docs", cx)
    })
    .unwrap();
    settle_window(cx, handle, "the docs folder", |w| row_shown(w, "a.txt"));

    // New folder, named by typing.
    cx.update_window(handle, |_, window, cx| window.click("files-new-folder", cx))
        .unwrap();
    cx.run_until_parked();
    press(cx, &secondary("a"));
    cx.update_window(handle, |_, window, cx| window.input("drafts", cx))
        .unwrap();
    press(cx, "enter");
    settle_window(cx, handle, "the new folder", |w| row_shown(w, "drafts"));
    assert!(remote.join("docs/drafts").is_dir());

    // Dropping files uploads them here; a name that exists waits for Replace.
    std::fs::write(local.join("report.csv"), b"1,2,3").unwrap();
    std::fs::write(local.join("a.txt"), b"replaced").unwrap();
    drop_files(
        cx,
        handle,
        vec![local.join("report.csv"), local.join("a.txt")],
    );
    settle_window(cx, handle, "the upload", |w| row_shown(w, "report.csv"));
    assert_eq!(
        std::fs::read(remote.join("docs/report.csv")).unwrap(),
        b"1,2,3"
    );
    settle_window(cx, handle, "the replace question", |w| {
        w.try_find_by_label("Replace").is_some()
    });
    assert_eq!(
        std::fs::read(remote.join("docs/a.txt")).unwrap(),
        b"in docs"
    );
    cx.update_window(handle, |_, window, cx| {
        let replace = window.find_by_label("Replace");
        click_point(window, replace.bounds().center(), cx);
    })
    .unwrap();
    for _ in 0..500 {
        cx.run_until_parked();
        if std::fs::read(remote.join("docs/a.txt")).is_ok_and(|b| b == b"replaced") {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        std::fs::read(remote.join("docs/a.txt")).unwrap(),
        b"replaced"
    );

    // Rename from the row's menu, then delete with confirmation.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.right_click("file-row-report.csv", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let item = window.find_by_label("Rename…");
        click_point(window, item.bounds().center(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    press(cx, &secondary("a"));
    cx.update_window(handle, |_, window, cx| window.input("q4.csv", cx))
        .unwrap();
    press(cx, "enter");
    settle_window(cx, handle, "the renamed file", |w| row_shown(w, "q4.csv"));
    assert!(remote.join("docs/q4.csv").exists());

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.right_click("file-row-q4.csv", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let item = window.find_by_label("Delete…");
        click_point(window, item.bounds().center(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let delete = window.find_by_label("Delete");
        click_point(window, delete.bounds().center(), cx);
    })
    .unwrap();
    settle_window(cx, handle, "the deletion", |w| !row_shown(w, "q4.csv"));
    assert!(!remote.join("docs/q4.csv").exists());

    // ← goes back up; ⌘⇧E hides the panel again.
    cx.update_window(handle, |_, window, cx| window.click("file-row-a.txt", cx))
        .unwrap();
    press(cx, "left");
    settle_window(cx, handle, "the home folder", |w| row_shown(w, "notes.txt"));
    press_for(cx, handle, &crate::sessions::ToggleFiles);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("files-panel").is_none());
    })
    .unwrap();

    std::fs::remove_dir_all(&scratch).unwrap();
}

/// Waits until `path` holds `bytes`.
fn settle_file(cx: &mut TestAppContext, path: &std::path::Path, bytes: &[u8]) {
    for _ in 0..500 {
        cx.run_until_parked();
        if std::fs::read(path).is_ok_and(|b| b == bytes) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timed out waiting for {}", path.display());
}

#[gpui_kit::test]
async fn the_sftp_page_opens_a_two_pane_tab_that_copies_by_dragging(cx: &mut TestAppContext) {
    let scratch = std::env::temp_dir().join(format!("termon-ui-sftp-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    let (remote, local) = (scratch.join("remote"), scratch.join("local"));
    for dir in [&remote, &local] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(remote.join("notes.txt"), b"hello").unwrap();
    std::fs::write(local.join("report.csv"), b"1,2,3").unwrap();
    std::fs::create_dir(local.join("photos")).unwrap();
    // More rows than fit, so the list must scroll inside its column.
    for n in 0..80 {
        std::fs::write(local.join(format!("z{n:02}.txt")), b"").unwrap();
    }
    cx.update(|cx| cx.set_global(crate::files::LocalFolder(local.clone())));

    let (_runtime, server, handle, workspace) = live_session(cx).await;
    server.serve_files(&remote);
    let host = cx.update(|cx| HostStore::global(cx).read(cx).hosts()[0].id);
    let sftp_host = gpui_kit::SharedString::from(format!("sftp-host-{host}"));

    // ⌘4 shows the SFTP page: the open session, then the saved hosts.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        press_action(window, &crate::actions::ShowFiles, cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(exists(cx, handle, "sftp-session-0".into()));
    assert!(exists(cx, handle, sftp_host.to_string()));

    // The search has focus: typing finds the host and Enter opens a new tab
    // with only its files, this computer | server.
    cx.update_window(handle, |_, window, cx| {
        window.input("box", cx);
        window.press("enter", cx);
    })
    .unwrap();
    settle_window(cx, handle, "the server listing", |w| {
        row_shown(w, "notes.txt")
    });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("terminal").is_none(),
            "the terminal is hidden"
        );
        assert!(window.try_find("local-row-report.csv").is_some());
        assert!(window.try_find("local-row-photos").is_some());
        // A long local folder scrolls inside its column: the column, its
        // path bar and its list stay below the header and within the panel.
        let panel = window.find("files-panel").bounds();
        let column = window.find("files-local").bounds();
        let up = window.find("local-up").bounds();
        let list = window.find("local-scroll").bounds();
        let header = window.find("files-show-terminal").bounds();
        assert!(
            column.top() >= header.bottom(),
            "{column:?} below {header:?}"
        );
        assert!(column.bottom() <= panel.bottom(), "{column:?} in {panel:?}");
        assert!(up.top() >= column.top() && list.top() >= up.bottom());
        assert!(list.bottom() <= column.bottom(), "{list:?} in {column:?}");
    })
    .unwrap();
    assert_eq!(cx.update(|cx| workspace.read(cx).sessions(cx).len()), 2);

    // Dragging a local file onto the server uploads it there…
    cx.update_window(handle, |_, window, cx| {
        window.drag_to("local-row-report.csv", "files-scroll", cx)
    })
    .unwrap();
    settle_file(cx, &remote.join("report.csv"), b"1,2,3");
    settle_window(cx, handle, "the uploaded row", |w| {
        row_shown(w, "report.csv")
    });

    // …and a server file onto this computer downloads it into the folder
    // shown, which lists it.
    cx.update_window(handle, |_, window, cx| {
        window.drag_to("file-row-notes.txt", "local-scroll", cx)
    })
    .unwrap();
    settle_file(cx, &local.join("notes.txt"), b"hello");
    settle_window(cx, handle, "the downloaded row", |w| {
        w.try_find("local-row-notes.txt").is_some()
    });

    // Double-clicking a local folder opens it; the up button comes back.
    cx.update_window(handle, |_, window, cx| {
        window.double_click("local-row-photos", cx)
    })
    .unwrap();
    settle_window(cx, handle, "the photos folder", |w| {
        w.try_find("local-row-report.csv").is_none()
    });
    cx.update_window(handle, |_, window, cx| window.click("local-up", cx))
        .unwrap();
    settle_window(cx, handle, "the local folder", |w| {
        w.try_find("local-row-report.csv").is_some()
    });

    // Terminal brings the shell back beside the (narrow) files panel.
    cx.update_window(handle, |_, window, cx| {
        window.click("files-show-terminal", cx)
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("terminal").is_some());
        assert!(window.try_find("files-panel").is_some());
        assert!(window.try_find("local-row-report.csv").is_none());
    })
    .unwrap();

    // …and the panel's expand button goes back to files only.
    cx.update_window(handle, |_, window, cx| window.click("files-expand", cx))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("terminal").is_none());
        assert!(window.try_find("local-row-report.csv").is_some());
    })
    .unwrap();

    std::fs::remove_dir_all(&scratch).unwrap();
}

fn top_of(cx: &mut TestAppContext, handle: AnyWindowHandle, id: &str) -> gpui_kit::Pixels {
    let id = gpui_kit::SharedString::from(id.to_owned());
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.find(id).bounds().top()
    })
    .unwrap()
}

fn shown(cx: &mut TestAppContext, handle: AnyWindowHandle, id: &str) -> bool {
    let id = gpui_kit::SharedString::from(id.to_owned());
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.try_find(id).is_some()
    })
    .unwrap()
}

#[gpui_kit::test]
async fn the_two_pane_tab_sorts_selects_and_goes_to_typed_paths(cx: &mut TestAppContext) {
    let scratch = std::env::temp_dir().join(format!("termon-ui-panes-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    let (remote, local) = (scratch.join("remote"), scratch.join("local"));
    for dir in [
        &remote,
        &local,
        &remote.join("srv/app"),
        &local.join("deep/er"),
    ] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(remote.join("big.bin"), vec![0u8; 5_000]).unwrap();
    std::fs::write(remote.join("small.txt"), b"hi").unwrap();
    std::fs::write(remote.join(".bashrc"), b"alias").unwrap();
    std::fs::write(remote.join("srv/app/app.log"), b"log").unwrap();
    std::fs::write(local.join("one.txt"), b"1").unwrap();
    std::fs::write(local.join("two.txt"), b"22").unwrap();
    std::fs::write(local.join("readme.md"), b"r").unwrap();
    std::fs::write(local.join(".zshrc"), b"z").unwrap();
    cx.update(|cx| cx.set_global(crate::files::LocalFolder(local.clone())));

    let (_runtime, server, handle, _workspace) = live_session(cx).await;
    server.serve_files(&remote);
    let press = |cx: &mut TestAppContext, key: &str| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.press(key, cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    let click = |cx: &mut TestAppContext, id: &str| {
        let id = gpui_kit::SharedString::from(id.to_owned());
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click(id, cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    press_for(cx, handle, &crate::actions::ShowFiles);
    cx.update_window(handle, |_, window, cx| {
        window.input("box", cx);
        window.press("enter", cx);
    })
    .unwrap();
    settle_window(cx, handle, "the server listing", |w| {
        row_shown(w, "big.bin")
    });

    // Dot files stay hidden on both sides until asked for.
    assert!(!shown(cx, handle, "file-row-.bashrc"));
    assert!(!shown(cx, handle, "local-row-.zshrc"));
    click(cx, "files-hidden");
    assert!(shown(cx, handle, "file-row-.bashrc"));
    assert!(shown(cx, handle, "local-row-.zshrc"));
    press(cx, &secondary("shift-."));
    assert!(
        !shown(cx, handle, "file-row-.bashrc"),
        "⌘⇧. hides them again"
    );

    // Name order, then largest first by Size, then back.
    assert!(top_of(cx, handle, "file-row-big.bin") < top_of(cx, handle, "file-row-small.txt"));
    click(cx, "files-sort-size");
    assert!(top_of(cx, handle, "file-row-big.bin") < top_of(cx, handle, "file-row-small.txt"));
    click(cx, "files-sort-size");
    assert!(top_of(cx, handle, "file-row-small.txt") < top_of(cx, handle, "file-row-big.bin"));
    click(cx, "files-sort-name");
    click(cx, "local-sort-name");
    assert!(
        top_of(cx, handle, "local-row-two.txt") < top_of(cx, handle, "local-row-one.txt"),
        "Z–A"
    );
    click(cx, "local-sort-name");

    // ⌘-click picks two local files; → uploads both.
    click(cx, "local-row-one.txt");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let toggle = gpui_kit::Modifiers::secondary_key(cx);
        window.click_with_modifiers("local-row-two.txt", toggle, cx);
    })
    .unwrap();
    cx.run_until_parked();
    click(cx, "files-copy-up");
    settle_file(cx, &remote.join("one.txt"), b"1");
    settle_file(cx, &remote.join("two.txt"), b"22");

    // Typing jumps to a name in the active pane; Enter copies it across.
    press(cx, "r");
    press(cx, "enter");
    settle_file(cx, &remote.join("readme.md"), b"r");

    // Tab moves to the server pane: a letter jumps, ⇧↓ extends, Enter
    // downloads both (a name taken locally gets a free one).
    press(cx, "tab");
    settle_window(cx, handle, "the uploaded rows", |w| row_shown(w, "two.txt"));
    press(cx, "b");
    press(cx, "shift-down");
    press(cx, "enter");
    settle_file(cx, &local.join("one (1).txt"), b"1");
    // The two downloads finish in either order.
    let big = local.join("big.bin");
    for _ in 0..500 {
        cx.run_until_parked();
        if std::fs::metadata(&big).is_ok_and(|m| m.len() == 5_000) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(std::fs::read(&big).unwrap().len(), 5_000);

    // ⌘L types a server path; the path bar's text opens a local one.
    press(cx, &secondary("l"));
    cx.update_window(handle, |_, window, cx| {
        window.input("/srv/app", cx);
        window.press("enter", cx);
    })
    .unwrap();
    settle_window(cx, handle, "the typed folder", |w| row_shown(w, "app.log"));
    click(cx, "local-path");
    cx.update_window(handle, |_, window, cx| {
        window.input("deep/er", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(!shown(cx, handle, "local-row-one.txt"), "now in deep/er");
    press(cx, &secondary("l"));
    cx.update_window(handle, |_, window, cx| {
        window.input("..", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(
        shown(cx, handle, "local-row-er"),
        "⌘L acts on the active (local) pane"
    );

    std::fs::remove_dir_all(&scratch).unwrap();
}

#[gpui_kit::test]
async fn server_files_open_in_an_editor_tab_that_saves_safely(cx: &mut TestAppContext) {
    use gpui_kit::test::TestQueryExt as _;
    let remote = std::env::temp_dir().join(format!("termon-ui-editor-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&remote);
    std::fs::create_dir_all(&remote).unwrap();
    let config = remote.join("app.yml");
    std::fs::write(&config, b"name: one\n").unwrap();
    std::fs::write(remote.join("blob.bin"), [0x7f, b'E', 0, 1]).unwrap();

    let (_runtime, server, handle, workspace) = live_session(cx).await;
    server.serve_files(&remote);
    let press = |cx: &mut TestAppContext, key: &str| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.press(key, cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    let type_text = |cx: &mut TestAppContext, text: &str| {
        cx.update_window(handle, |_, window, cx| window.input(text, cx))
            .unwrap();
        cx.run_until_parked();
    };
    let text = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            let editor = workspace.read(cx).active_editor().cloned();
            editor.map(|e| e.read(cx).text(cx))
        })
    };
    press_for(cx, handle, &crate::sessions::ToggleFiles);
    settle_window(cx, handle, "the listing", |w| row_shown(w, "app.yml"));

    // ⌘E on a file opens it in its own tab, highlighted as YAML.
    cx.update_window(handle, |_, window, cx| window.click("file-row-app.yml", cx))
        .unwrap();
    press(cx, &secondary("e"));
    settle_window(cx, handle, "the editor", |w| {
        w.try_find("editor-text").is_some()
    });
    assert_eq!(text(cx).as_deref(), Some("name: one\n"));
    assert!(!shown(cx, handle, "editor-edited"));

    // Typing marks it edited; ⌘S saves it to the server.
    type_text(cx, "# hi\n");
    assert!(shown(cx, handle, "editor-edited"));
    press_for(cx, handle, &crate::editor::SaveFile);
    settle_file(cx, &config, b"# hi\nname: one\n");
    settle_window(cx, handle, "the saved note", |w| {
        w.try_find("editor-note").is_some()
    });
    assert!(!shown(cx, handle, "editor-edited"));
    let leftovers: Vec<_> = std::fs::read_dir(&remote)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains("termon-save"))
        .collect();
    assert!(leftovers.is_empty(), "no temporary copies: {leftovers:?}");

    // A change made on the server meanwhile isn't overwritten silently.
    std::fs::write(&config, b"name: changed elsewhere\n").unwrap();
    type_text(cx, "x");
    press_for(cx, handle, &crate::editor::SaveFile);
    settle_window(cx, handle, "the changed question", |w| {
        w.try_find_by_label("Overwrite").is_some()
    });
    assert_eq!(
        std::fs::read(&config).unwrap(),
        b"name: changed elsewhere\n"
    );
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let overwrite = window.find_by_label("Overwrite");
        click_point(window, overwrite.bounds().center(), cx);
    })
    .unwrap();
    settle_file(cx, &config, b"# hi\nxname: one\n");

    // Opening it again shows the same tab.
    press_for(cx, handle, &crate::actions::ShowHosts);
    cx.update(|cx| assert!(workspace.read(cx).active_editor().is_none()));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::ElementId::from(("tab-session", 0usize)), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("file-row-app.yml", cx);
    })
    .unwrap();
    press(cx, &secondary("e"));
    cx.update(|cx| assert_eq!(workspace.read(cx).sessions(cx).len(), 1));
    assert_eq!(text(cx).as_deref(), Some("# hi\nxname: one\n"));

    // Closing with unsaved changes asks first.
    type_text(cx, "y");
    press_for(cx, handle, &crate::sessions::CloseTab);
    settle_window(cx, handle, "the discard question", |w| {
        w.try_find_by_label("Discard Changes").is_some()
    });
    cx.update(|cx| assert!(workspace.read(cx).active_editor().is_some()));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let discard = window.find_by_label("Discard Changes");
        click_point(window, discard.bounds().center(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| assert!(workspace.read(cx).active_editor().is_none()));
    assert_eq!(std::fs::read(&config).unwrap(), b"# hi\nxname: one\n");

    // A binary file says why it can't be edited.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("file-row-blob.bin", cx);
    })
    .unwrap();
    press(cx, &secondary("e"));
    settle_window(cx, handle, "the refusal", |w| {
        w.try_find("editor-failed").is_some()
    });

    std::fs::remove_dir_all(&remote).unwrap();
}

#[gpui_kit::test]
async fn the_terminal_shows_server_stats_and_settings_turn_them_off(cx: &mut TestAppContext) {
    let (_runtime, server, handle, workspace) = live_session(cx).await;
    // The test server can't run the stats loop at first: like a Mac.
    settle_window(cx, handle, "the unsupported note", |w| {
        w.try_find("stats-unsupported").is_some()
    });

    let frame = |uptime: u32, busy: u64, idle: u64, rx: u64| {
        format!(
            "@sample\n@uptime\n{uptime}.00 1.00\n@cpu\ncpu  {busy} 0 0 {idle} 0 0 0 0\n2\n\
             @mem\nMemTotal: 4000000 kB\nMemAvailable: 1000000 kB\n\
             @load\n0.42 0.30 0.10 1/99 123\n\
             @net\neth0: {rx} 1 0 0 0 0 0 0 {rx} 1 0 0 0 0 0 0\n\
             @df\n/dev/sda1 1000 950 50 95% /\n/dev/sdb1 2000 500 1500 25% /data\n\
             @ps\n4242 33.0 5.0 nginx\n@end\n"
        )
    };
    server.serve_stats(vec![
        frame(100, 100, 300, 0),
        frame(102, 400, 400, 2_468_000),
    ]);
    let set = |cx: &mut TestAppContext, on: bool| {
        cx.update_window(handle, |_, window, cx| {
            crate::settings::SettingsModel::global(cx)
                .update(cx, |model, cx| {
                    model.update(|s| s.terminal.server_stats = on, window, cx)
                })
                .detach();
        })
        .unwrap();
        cx.run_until_parked();
    };
    set(cx, false);
    settle_window(cx, handle, "the bar to go", |w| {
        w.try_find("stats-bar").is_none()
    });
    set(cx, true);
    let text = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            let session = workspace.read(cx).active_session(cx).unwrap();
            session.read(cx).stats_text()
        })
    };
    for _ in 0..500 {
        cx.run_until_parked();
        if text(cx).is_some_and(|t| !t[0].is_empty()) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        text(cx).unwrap(),
        ["75%", "95%", "1.2 MB/s", "1.2 MB/s"].map(String::from)
    );
    for id in [
        "stats-cpu",
        "stats-memory",
        "stats-load",
        "stats-disk",
        "stats-in",
        "stats-out",
    ] {
        assert!(shown(cx, handle, id), "{id}");
    }
    assert!(!shown(cx, handle, "stats-unsupported"));

    // Clicking the bar opens the detail panel; its close button shuts it.
    let session = workspace.read_with(cx, |w, cx| w.active_session(cx).unwrap());
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("stats-bar", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(session.read_with(cx, |v, _| v.stats_open()));
    for id in [
        "stats-detail",
        "stats-uptime",
        "stats-spark-cpu",
        "stats-spark-memory",
        "stats-processes",
    ] {
        assert!(shown(cx, handle, id), "{id}");
    }
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("stats-detail-close", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(!shown(cx, handle, "stats-detail"));

    // The host list shows the live figures, with a red dot for the full disk.
    let host = session.read_with(cx, |v, _| v.host_id());
    let live = cx.update(|cx| {
        crate::sessions::LiveStats::global(cx)
            .read(cx)
            .get(host)
            .cloned()
    });
    let live = live.expect("published for the host list");
    assert_eq!(
        crate::sessions::summary(&live),
        "CPU 75% · RAM 75% · Disk 95%"
    );
    assert_eq!(
        crate::sessions::health(&live),
        crate::sessions::Level::Danger
    );
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        press_action(window, &crate::actions::ShowHosts, cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(shown(cx, handle, &format!("host-health-{host}")));

    // Closing the pane withdraws them.
    cx.update_window(handle, |_, window, cx| {
        workspace.update(cx, |w, cx| w.reveal_pane(&session, window, cx));
    })
    .unwrap();
    drop(session);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        press_action(window, &crate::sessions::CloseTab, cx);
    })
    .unwrap();
    settle(cx, |cx| {
        crate::sessions::LiveStats::global(cx)
            .read(cx)
            .get(host)
            .is_none()
    });
}

/// The active tab's panes, in order.
fn panes_of(workspace: &Entity<Workspace>, cx: &App) -> Vec<Entity<crate::sessions::SessionView>> {
    workspace
        .read(cx)
        .active_panes()
        .map(|panes| panes.read(cx).panes())
        .unwrap_or_default()
}

#[gpui_kit::test]
async fn splits_share_the_connection_move_focus_zoom_and_are_saved(cx: &mut TestAppContext) {
    use termon_core::{LayoutNode, SplitAxis};
    let (_runtime, server, handle, workspace) = live_session(cx).await;
    let connected = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            panes_of(&workspace, cx)
                .iter()
                .all(|p| p.read(cx).is_connected())
        })
    };
    let active = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            let panes = panes_of(&workspace, cx);
            let active = workspace.read(cx).active_session(cx).unwrap();
            panes.iter().position(|p| *p == active).unwrap()
        })
    };

    // ⌘D: a second shell beside the first, on the same connection, with no
    // questions asked.
    press_for(cx, handle, &crate::panes::SplitRight);
    settle_slowly(cx, "two panes connected", |cx| {
        panes_of(&workspace, cx).len() == 2
            && panes_of(&workspace, cx)
                .iter()
                .all(|p| p.read(cx).is_connected())
    });
    assert!(connected(cx));
    assert_eq!(server.open_connections(), 1);
    assert_eq!(active(cx), 1, "the new pane has focus");
    assert!(shown(cx, handle, "tab-panes"));

    // ⌘⇧D: the new pane splits downwards.
    press_for(cx, handle, &crate::panes::SplitDown);
    settle_slowly(cx, "three panes connected", |cx| {
        panes_of(&workspace, cx).len() == 3
            && panes_of(&workspace, cx)
                .iter()
                .all(|p| p.read(cx).is_connected())
    });
    assert_eq!(active(cx), 2);
    let layout = cx.update(|cx| {
        workspace
            .read(cx)
            .active_panes()
            .unwrap()
            .read(cx)
            .to_layout(cx)
    });
    let Some(LayoutNode::Split { axis, children, .. }) = layout else {
        panic!("{layout:?}")
    };
    assert_eq!(axis, SplitAxis::Horizontal);
    assert!(matches!(
        &children[1],
        LayoutNode::Split {
            axis: SplitAxis::Vertical,
            ..
        }
    ));

    // ⌘⌥ arrows move between panes.
    press_for(cx, handle, &crate::panes::FocusLeft);
    assert_eq!(active(cx), 0);
    press_for(cx, handle, &crate::panes::FocusRight);
    assert_eq!(active(cx), 1, "enters the right column at its top");
    press_for(cx, handle, &crate::panes::FocusDown);
    assert_eq!(active(cx), 2);

    // Zoom fills the tab with one pane; again brings the rest back.
    press_for(cx, handle, &crate::panes::ZoomPane);
    cx.update(|cx| {
        assert!(
            workspace
                .read(cx)
                .active_panes()
                .unwrap()
                .read(cx)
                .is_zoomed()
        )
    });
    press_for(cx, handle, &crate::panes::ZoomPane);
    cx.update(|cx| {
        assert!(
            !workspace
                .read(cx)
                .active_panes()
                .unwrap()
                .read(cx)
                .is_zoomed()
        )
    });

    // ⌘W closes one pane; the others and the connection stay.
    press_for(cx, handle, &crate::sessions::CloseTab);
    cx.update(|cx| assert_eq!(panes_of(&workspace, cx).len(), 2));
    assert_eq!(active(cx), 1, "focus moves to the pane before");
    assert!(connected(cx));
    assert_eq!(server.open_connections(), 1);

    // The layout is saved (host ids and sizes only).
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    let saved = cx
        .update(|cx| crate::core(cx).layouts().load())
        .await
        .unwrap();
    assert_eq!(saved.active, 1);
    assert!(matches!(
        &saved.tabs[..],
        [LayoutNode::Split {
            axis: SplitAxis::Horizontal,
            children,
            ..
        }] if children.len() == 2
    ));
}

#[gpui_kit::test]
async fn tabs_reorder_by_dragging_and_drop_into_a_split(cx: &mut TestAppContext) {
    let (_runtime, _server, handle, workspace) = live_session(cx).await;
    let host = cx.update(|cx| panes_of(&workspace, cx)[0].read(cx).host_id());
    cx.update_window(handle, |_, window, cx| {
        workspace.update(cx, |w, cx| w.open_session(host, window, cx))
    })
    .unwrap();
    settle_slowly(cx, "the second tab", |cx| {
        workspace.read(cx).sessions(cx).len() == 2
            && workspace
                .read(cx)
                .sessions(cx)
                .iter()
                .all(|s| s.read(cx).is_connected())
    });
    let first = cx.update(|cx| workspace.read(cx).sessions(cx)[0].clone());
    let second = cx.update(|cx| workspace.read(cx).sessions(cx)[1].clone());

    // Dragging the second tab onto the first puts it first.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.drag_to(
            gpui_kit::ElementId::from(("tab-session", 1usize)),
            gpui_kit::ElementId::from(("tab-session", 0usize)),
            cx,
        );
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(
            workspace.read(cx).sessions(cx),
            vec![second.clone(), first.clone()]
        )
    });

    // Dragging a tab onto the right edge of the shown pane makes it a split.
    cx.update_window(handle, |_, window, cx| {
        workspace.update(cx, |w, cx| w.reveal_pane(&second, window, cx));
        window.render_frame(cx);
        let tab = window
            .find(gpui_kit::ElementId::from(("tab-session", 1usize)))
            .bounds();
        let pane = window
            .find(gpui_kit::ElementId::from((
                "pane",
                second.entity_id().as_u64() as usize,
            )))
            .bounds();
        let right_edge = gpui_kit::point(
            pane.right() - gpui_kit::px(20.),
            pane.top() + pane.size.height / 2.,
        );
        window.drag(tab.center(), right_edge, cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(
            panes_of(&workspace, cx),
            vec![second.clone(), first.clone()]
        );
        assert_eq!(workspace.read(cx).sessions(cx).len(), 2, "one tab now");
        assert!(first.read(cx).is_connected() && second.read(cx).is_connected());
    });
    assert!(!shown(cx, handle, "tab-session-1"));
}

/// Brings back a saved layout of one tab split in two panes for the live
/// session's host, as at launch, with `active` as the saved active tab.
async fn restore_split(
    active: usize,
    cx: &mut TestAppContext,
) -> (
    tokio::runtime::Runtime,
    termon_ssh::testing::TestServer,
    AnyWindowHandle,
    Entity<Workspace>,
    Vec<Entity<crate::sessions::SessionView>>,
) {
    use termon_core::{Layout, LayoutNode, SplitAxis};
    let (runtime, server, handle, workspace) = live_session(cx).await;
    let host = cx.update(|cx| panes_of(&workspace, cx)[0].read(cx).host_id());
    // Closing the live tab leaves the library; then the saved layout comes
    // back as at launch.
    cx.update_window(handle, |_, window, cx| {
        press_action(window, &crate::sessions::CloseTab, cx)
    })
    .unwrap();
    cx.run_until_parked();
    let pane = |files_only| LayoutNode::Pane { host, files_only };
    let layout = Layout {
        tabs: vec![LayoutNode::Split {
            axis: SplitAxis::Vertical,
            children: vec![pane(false), pane(false)],
            sizes: vec![0.7, 0.3],
        }],
        active,
    };
    cx.update_window(handle, |_, window, cx| {
        workspace.update(cx, |w, cx| w.restore(layout, window, cx))
    })
    .unwrap();
    cx.run_until_parked();
    let panes = cx.update(|cx| workspace.read(cx).sessions(cx));
    assert_eq!(panes.len(), 2);
    (runtime, server, handle, workspace, panes)
}

#[gpui_kit::test]
async fn a_restored_tab_in_the_background_waits_then_connects_when_shown(cx: &mut TestAppContext) {
    // Saved with the host library in front: the tab stays idle.
    let (_runtime, server, handle, _workspace, panes) = restore_split(0, cx).await;
    cx.update(|cx| assert!(panes.iter().all(|p| p.read(cx).is_idle())));
    draw(cx, handle);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(server.open_connections(), 0, "nothing reaches the server");

    // Showing it connects both panes, over one connection.
    press_for(cx, handle, &crate::sessions::NextTab);
    settle_slowly(cx, "both panes connected", |cx| {
        panes.iter().all(|p| p.read(cx).is_connected())
    });
    assert_eq!(server.open_connections(), 1);
}

#[gpui_kit::test]
async fn the_restored_active_tab_connects_at_launch(cx: &mut TestAppContext) {
    let (_runtime, server, _handle, _workspace, panes) = restore_split(1, cx).await;
    settle_slowly(cx, "both panes connected", |cx| {
        panes.iter().all(|p| p.read(cx).is_connected())
    });
    assert_eq!(server.open_connections(), 1);
}

/// Counts the active tab's `TabPanesEvent::Changed` while the subscription
/// is kept.
fn count_tab_changes(
    workspace: &Entity<Workspace>,
    cx: &mut TestAppContext,
) -> (std::rc::Rc<std::cell::Cell<usize>>, gpui_kit::Subscription) {
    let count = std::rc::Rc::new(std::cell::Cell::new(0));
    let panes = cx
        .update(|cx| workspace.read(cx).active_panes())
        .expect("terminal tab");
    let subscription = cx.update(|cx| {
        let count = count.clone();
        cx.subscribe(&panes, move |_, event, _| {
            if let crate::panes::TabPanesEvent::Changed = event {
                count.set(count.get() + 1);
            }
        })
    });
    (count, subscription)
}

#[gpui_kit::test]
async fn terminal_output_leaves_the_tab_alone_until_its_title_changes(cx: &mut TestAppContext) {
    let (_runtime, _server, handle, workspace) = live_session(cx).await;
    let session = cx
        .update(|cx| workspace.read(cx).active_session(cx))
        .expect("session");
    draw(cx, handle);
    cx.run_until_parked();
    let (changes, _subscription) = count_tab_changes(&workspace, cx);

    // Redraws of the terminal (output, cursor blink, selection) don't
    // concern the tab strip or the saved layout.
    for _ in 0..10 {
        cx.update(|cx| session.update(cx, |_, cx| cx.notify()));
        draw(cx, handle);
    }
    commit_text(cx, handle, &workspace, "hello");
    settle_slowly(cx, "echo", |cx| {
        active_session_text(&workspace, cx).contains("$ hello")
    });
    draw(cx, handle);
    assert_eq!(changes.get(), 0, "output alone changes nothing in the tab");

    // A title the program sets is shown on the tab.
    commit_text(cx, handle, &workspace, "\u{1b}]0;deploy logs\u{7}");
    settle_slowly(cx, "title", |cx| {
        session.read(cx).title().as_deref() == Some("deploy logs")
    });
    assert!(changes.get() >= 1, "a new title changes the tab");
}

#[gpui_kit::test]
async fn focus_reports_and_the_bell_follow_the_terminal_focus(cx: &mut TestAppContext) {
    let (_runtime, server, handle, workspace) = live_session(cx).await;
    let session = cx
        .update(|cx| workspace.read(cx).active_session(cx))
        .expect("session");
    // Focus counts in the active window only.
    cx.update_window(handle, |_, window, _| window.activate_window())
        .unwrap();
    cx.run_until_parked();
    // The test shell echoes input: this turns focus reporting (1004) on.
    commit_text(cx, handle, &workspace, "\u{1b}[?1004hready");
    settle_slowly(cx, "mode on", |cx| {
        active_session_text(&workspace, cx).contains("$ ready")
    });
    draw(cx, handle);
    cx.run_until_parked();
    let reports = |server: &termon_ssh::testing::TestServer, report: &str| {
        server_input(server).matches(report).count()
    };
    assert_eq!(reports(&server, "\u{1b}[O"), 0);

    // Another tab takes the keyboard: the program hears it lost focus.
    cx.update_window(handle, |_, window, cx| {
        window.click(gpui_kit::SharedString::from("tab-library"), cx);
        window.draw(cx).clear(cx);
    })
    .unwrap();
    settle_slowly(cx, "focus out", |_| reports(&server, "\u{1b}[O") == 1);

    // The bell rings in the background tab: it's marked.
    cx.update_window(handle, |_, window, cx| {
        let bounds = Bounds::new(Default::default(), size(px(800.), px(600.)));
        gpui_kit::test::TestInput::new(
            gpui_kit::ElementInputHandler::new(bounds, session.clone()),
            window,
        )
        .commit_text("\u{7}", cx);
    })
    .unwrap();
    settle_slowly(cx, "bell", |cx| session.read(cx).rang());

    // Back to the terminal: focus in is reported and the mark goes.
    cx.update_window(handle, |_, window, cx| {
        window.click(gpui_kit::ElementId::from(("tab-session", 0usize)), cx);
        window.draw(cx).clear(cx);
    })
    .unwrap();
    settle_slowly(cx, "focus in", |_| reports(&server, "\u{1b}[I") == 1);
    assert!(!cx.update(|cx| session.read(cx).rang()));

    // A bell in the tab being looked at isn't marked.
    commit_text(cx, handle, &workspace, "\u{7}x");
    settle_slowly(cx, "echo", |cx| {
        active_session_text(&workspace, cx).contains("x\n")
    });
    assert!(!cx.update(|cx| session.read(cx).rang()));
    assert_eq!(reports(&server, "\u{1b}[O"), 1, "no repeated reports");
}

/// What the server got, without bracketed-paste markers.
fn typed(server: &termon_ssh::testing::TestServer) -> String {
    server_input(server)
        .replace("\x1b[200~", "")
        .replace("\x1b[201~", "")
}

fn snippet_count(cx: &mut TestAppContext) -> usize {
    cx.update(|cx| {
        crate::snippets::SnippetStore::global(cx)
            .read(cx)
            .snippets()
            .len()
    })
}

fn save_snippet(cx: &mut TestAppContext, draft: termon_core::SnippetDraft) {
    let before = snippet_count(cx);
    cx.update(|cx| {
        crate::snippets::SnippetStore::global(cx)
            .update(cx, |store, cx| store.save(None, draft, cx))
            .detach();
    });
    settle(cx, |cx| {
        crate::snippets::SnippetStore::global(cx)
            .read(cx)
            .snippets()
            .len()
            > before
    });
}

#[gpui_kit::test]
async fn claude_drafts_a_snippet_into_the_form_and_nothing_is_saved(cx: &mut TestAppContext) {
    let (handle, _workspace) = open_workspace(cx).await;
    let open_form = |cx: &mut TestAppContext| {
        let form = cx
            .update_window(handle, |_, window, cx| {
                crate::snippets::open_snippet_sheet(None, None, window, cx)
            })
            .unwrap();
        cx.run_until_parked();
        finish_animations(cx, handle);
        render(cx, handle);
        form
    };

    // With the agent off, the form says how to turn it on.
    let _ = open_form(cx);
    assert!(exists(cx, handle, "snippet-ai-off".into()));
    assert!(!exists(cx, handle, "snippet-ai-ask".into()));
    cx.update_window(handle, |_, window, cx| window.close_sheet(cx))
        .unwrap();
    cx.run_until_parked();

    // On: a description becomes a draft in the form, not a saved snippet.
    cx.update(|cx| {
        crate::core(cx).agent().connect_with(|| {
            termon_agent::AgentClient::connect(termon_agent::testing::scripted_agent().0)
        })
    });
    set_agent(cx, handle, |s| s.agent.enabled = true);
    let form = open_form(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("snippet-ai-ask", cx);
        window.input("Say a word", cx);
        window.press("enter", cx);
    })
    .unwrap();
    settle_slowly(cx, "the draft", |cx| {
        form.read(cx).values(cx).body == "echo {{word:hi}}"
    });
    let values = cx.update(|cx| form.read(cx).values(cx));
    assert_eq!(values.name, "Say a word");
    assert_eq!(values.tags, "test");
    assert!(!values.run_immediately);
    assert!(cx.update(|cx| {
        crate::snippets::SnippetStore::global(cx)
            .read(cx)
            .snippets()
            .is_empty()
    }));
}

#[gpui_kit::test]
async fn snippets_are_written_in_the_sheet_listed_and_deleted(cx: &mut TestAppContext) {
    use gpui_kit::test::TestQueryExt as _;
    let (handle, workspace) = open_workspace(cx).await;
    let host = create_host(
        cx,
        termon_hosts::HostDraft {
            name: "Web".into(),
            hostname: "web.example.com".into(),
            ..Default::default()
        },
    );

    // ⌘5 shows the page, empty.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        press_action(window, &crate::actions::ShowSnippets, cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(
        workspace.read_with(cx, |w, _| w.destination()),
        crate::shell::Destination::Snippets
    );
    assert!(exists(cx, handle, "empty-new-snippet".into()));

    // A search with no results offers to clear itself.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        press_action(window, &crate::actions::FocusSearch, cx);
        window.input("zzz", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(exists(cx, handle, "empty-clear-search".into()));
    assert!(!exists(cx, handle, "empty-new-snippet".into()));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("empty-clear-search", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(!exists(cx, handle, "empty-clear-search".into()));
    assert!(exists(cx, handle, "empty-new-snippet".into()));

    // The sheet: name, a command with a placeholder, run immediately, one host.
    let form = cx
        .update_window(handle, |_, window, cx| {
            crate::snippets::open_snippet_sheet(None, None, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    finish_animations(cx, handle);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.input("Tail log", cx);
        form.update(cx, |form, cx| {
            form.set_body("tail -n {{lines:20}} {{file}}", window, cx)
        });
    })
    .unwrap();
    cx.run_until_parked();
    render(cx, handle);
    assert!(exists(cx, handle, "snippet-asks".into()));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("snippet-run", cx);
        window.render_frame(cx);
        window.click(
            gpui_kit::SharedString::from(format!("snippet-host-{}", host.id)),
            cx,
        );
        window.render_frame(cx);
        window.click("snippet-save", cx);
    })
    .unwrap();
    settle(cx, |cx| {
        crate::snippets::SnippetStore::global(cx)
            .read(cx)
            .snippets()
            .len()
            == 1
    });
    let saved = cx.update(|cx| {
        crate::snippets::SnippetStore::global(cx)
            .read(cx)
            .snippets()[0]
            .clone()
    });
    assert_eq!(saved.name, "Tail log");
    assert_eq!(saved.body, "tail -n {{lines:20}} {{file}}");
    assert!(saved.run_immediately);
    assert_eq!(saved.hosts, [host.id]);

    // A bad command keeps the sheet open and saves nothing.
    let form = cx
        .update_window(handle, |_, window, cx| {
            crate::snippets::open_snippet_sheet(None, None, window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    finish_animations(cx, handle);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.input("Broken", cx);
        form.update(cx, |form, cx| {
            form.set_body("echo {{not closed", window, cx)
        });
        window.render_frame(cx);
        window.click("snippet-save", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(snippet_count(cx), 1);
    assert!(exists(cx, handle, "snippet-name".into()), "still open");
    cx.update_window(handle, |_, window, cx| window.close_sheet(cx))
        .unwrap();
    finish_animations(cx, handle);

    // Listed with its row; deleting asks first.
    let row = format!("snippet-row-{}", saved.id);
    assert!(exists(cx, handle, row.clone()));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.right_click(gpui_kit::SharedString::from(row.clone()), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let item = window.find_by_label("Delete snippet…");
        click_point(window, item.bounds().center(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let delete = window.find_by_label("Delete snippet");
        click_point(window, delete.bounds().center(), cx);
    })
    .unwrap();
    settle(cx, |cx| {
        crate::snippets::SnippetStore::global(cx)
            .read(cx)
            .snippets()
            .is_empty()
    });
}

#[gpui_kit::test]
async fn snippets_run_in_the_focused_pane_ask_for_values_and_broadcast(cx: &mut TestAppContext) {
    use gpui_kit::test::TestQueryExt as _;
    let (_runtime, server, handle, workspace) = live_session(cx).await;
    let draft = |name: &str, body: &str, run: bool| termon_core::SnippetDraft {
        name: name.into(),
        body: body.into(),
        run_immediately: run,
        ..Default::default()
    };
    save_snippet(cx, draft("Disk usage", "df -h /srv", false));
    save_snippet(
        cx,
        draft("Tail a log", "tail -n {{lines:5}} {{file}}", false),
    );
    save_snippet(cx, draft("Uptime everywhere", "uptime -p", true));
    let type_and_enter = |cx: &mut TestAppContext, text: &str| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.input(text, cx);
        })
        .unwrap();
        cx.run_until_parked();
        render(cx, handle);
        cx.update_window(handle, |_, window, cx| window.press("enter", cx))
            .unwrap();
        cx.run_until_parked();
        finish_animations(cx, handle);
    };

    // ⌘⇧S: pick one; it's typed at the prompt, not run.
    press_for(cx, handle, &crate::snippets::RunSnippet);
    finish_animations(cx, handle);
    type_and_enter(cx, "disk");
    settle_slowly(cx, "the snippet typed", |_| {
        typed(&server).contains("df -h /srv")
    });
    assert!(!typed(&server).contains("df -h /srv\r"), "not run");

    // From ⌘K, with values: the default is filled in, the rest asked for.
    press_for(cx, handle, &crate::actions::OpenPalette);
    finish_animations(cx, handle);
    type_and_enter(cx, "tail a log");
    assert!(exists(cx, handle, "snippet-value-file".into()));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("snippet-value-file", cx);
        window.input("/var/log/syslog", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    settle_slowly(cx, "the filled snippet", |_| {
        typed(&server).contains("tail -n 5 /var/log/syslog")
    });

    // Every pane: asks first, then runs in both.
    press_for(cx, handle, &crate::panes::SplitRight);
    finish_animations(cx, handle);
    settle_slowly(cx, "two panes connected", |cx| {
        let panes = panes_of(&workspace, cx);
        panes.len() == 2 && panes.iter().all(|p| p.read(cx).is_connected())
    });
    press_for(cx, handle, &crate::snippets::RunSnippetOnAllPanes);
    finish_animations(cx, handle);
    type_and_enter(cx, "uptime");
    assert!(
        !typed(&server).contains("uptime -p"),
        "nothing before confirming"
    );
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let ok = window.find_by_label("Send to 2 panes");
        click_point(window, ok.bounds().center(), cx);
    })
    .unwrap();
    for _ in 0..200 {
        cx.run_until_parked();
        if typed(&server).matches("uptime -p\r").count() == 2 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        typed(&server).matches("uptime -p\r").count(),
        2,
        "{:?}",
        typed(&server)
    );
}

#[gpui_kit::test]
async fn openssh_hosts_and_keys_import_after_picking(cx: &mut TestAppContext) {
    let (handle, _workspace) = open_workspace(cx).await;
    // A stand-in ~/.ssh: the real one is never touched by tests.
    let dir = std::env::temp_dir().join(format!("termon-ui-import-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("config"),
        "Host web\n  HostName web.example.com\n  User deploy\n\
         Host db\n  HostName db.example.com\n  ProxyJump bastion\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("known_hosts"),
        "web.example.com ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl\n",
    )
    .unwrap();

    cx.update_window(handle, |_, window, cx| {
        crate::hosts::open_openssh_import_from(dir.clone(), window, cx);
    })
    .unwrap();
    settle(cx, |_| true);
    finish_animations(cx, handle);
    for _ in 0..200 {
        cx.run_until_parked();
        if exists(cx, handle, "import-host-1".into()) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(exists(cx, handle, "import-keys-note".into()));

    // Leave db (it needs a jump host) out; keep the key.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("import-host-1", cx);
        window.render_frame(cx);
        window.click("import-save", cx);
    })
    .unwrap();
    settle(cx, |cx| HostStore::global(cx).read(cx).hosts().len() == 1);
    let host = cx.update(|cx| HostStore::global(cx).read(cx).hosts()[0].clone());
    assert_eq!(host.name, "web");
    assert_eq!(host.username, "deploy");
    let core = cx.update(|cx| crate::core(cx).clone());
    let key = futures_lite::future::block_on(core.known_hosts().get("web.example.com", 22))
        .unwrap()
        .expect("the key is trusted");
    assert_eq!(key.algorithm, "ssh-ed25519");
    let _ = std::fs::remove_dir_all(dir);
}

#[gpui_kit::test]
async fn a_public_key_is_copied_to_the_server_after_confirming(cx: &mut TestAppContext) {
    use gpui_kit::test::TestQueryExt as _;
    let remote = std::env::temp_dir().join(format!("termon-ui-authkeys-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&remote);
    std::fs::create_dir_all(&remote).unwrap();
    let (_runtime, server, handle, _workspace) = live_session(cx).await;
    server.serve_files(&remote);
    let mut keys = Vec::new();
    for name in ["desk", "laptop"] {
        let task = cx.update(|cx| {
            crate::keys::KeyStore::global(cx)
                .update(cx, |store, cx| store.generate(name.into(), cx))
        });
        keys.push(task.await.unwrap());
    }
    let laptop = keys[1].public_key.clone();
    let type_and_enter = |cx: &mut TestAppContext, text: &str| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.input(text, cx);
        })
        .unwrap();
        cx.run_until_parked();
        render(cx, handle);
        cx.update_window(handle, |_, window, cx| window.press("enter", cx))
            .unwrap();
        cx.run_until_parked();
        finish_animations(cx, handle);
    };
    let file = remote.join(".ssh/authorized_keys");

    // ⌘K → the command, pick "laptop": nothing is written before confirming.
    press_for(cx, handle, &crate::actions::OpenPalette);
    finish_animations(cx, handle);
    type_and_enter(cx, "copy public key");
    type_and_enter(cx, "laptop");
    settle_window(cx, handle, "the confirmation", |w| {
        w.try_find_by_label("Add key").is_some()
    });
    assert!(!file.exists(), "nothing before confirming");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let ok = window.find_by_label("Add key");
        click_point(window, ok.bounds().center(), cx);
    })
    .unwrap();
    settle_file(cx, &file, format!("{laptop}\n").as_bytes());
}

#[gpui_kit::test]
async fn sync_turns_on_in_settings_and_brings_in_another_devices_hosts(cx: &mut TestAppContext) {
    use futures_lite::future::block_on;
    let folder = std::env::temp_dir().join(format!("termon-ui-sync-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    const PASS: &str = "purple otter battery staple";
    let (handle, _workspace) = open_workspace(cx).await;
    let badge = |cx: &mut TestAppContext| cx.update(|cx| crate::sync::badge(cx).1.to_string());
    settle(cx, |cx| {
        crate::sync::SyncModel::global(cx)
            .read(cx)
            .status()
            .is_some()
    });
    assert_eq!(badge(cx), "Local only");

    // The status bar leads to Settings → Sync, which shows the way in.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("storage-status", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(shown(cx, handle, "sync-turn-on"));

    // The folder picker is the OS's; open the dialog it leads to.
    let dir = folder.clone();
    cx.update_window(handle, |_, window, cx| {
        crate::sync::open_sync_dialog(
            crate::sync::Mode::TurnOn {
                folder: dir,
                joining: false,
            },
            window,
            cx,
        );
    })
    .unwrap();
    cx.run_until_parked();
    finish_animations(cx, handle);
    let type_into = |cx: &mut TestAppContext, id: &'static str, text: &str| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click(id, cx);
            window.input(text, cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    type_into(cx, "sync-passphrase", PASS);
    type_into(cx, "sync-confirm", "a different passphrase");
    cx.update_window(handle, |_, window, cx| window.press("enter", cx))
        .unwrap();
    cx.run_until_parked();
    assert!(
        shown(cx, handle, "sync-error"),
        "mismatched passphrases are caught"
    );
    assert!(
        !folder.join(termon_core::SYNC_FOLDER_NAME).exists(),
        "nothing written"
    );

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("sync-confirm", cx);
        window.press(&secondary("a"), cx);
        window.input(PASS, cx);
        window.press("enter", cx);
    })
    .unwrap();
    settle_slowly(cx, "sync on", |cx| {
        let model = crate::sync::SyncModel::global(cx).read(cx);
        model.is_on() && !model.syncing() && model.devices().len() == 1
    });
    finish_animations(cx, handle);
    assert!(shown(cx, handle, "sync-summary"));
    assert_eq!(badge(cx), "Synced");

    // Another computer joins and adds a host; Sync now brings it here.
    let other = AppCore::start_in_memory().unwrap();
    block_on(other.sync().turn_on(termon_core::SyncSetup {
        folder: folder.clone(),
        device_name: "Desk".into(),
        passphrase: termon_core::Secret::new(PASS),
    }))
    .unwrap();
    block_on(other.hosts().create(
        termon_hosts::HostDraft {
            name: "from the desk".into(),
            hostname: "desk.example.com".into(),
            port: "22".into(),
            username: "me".into(),
            ..Default::default()
        },
        termon_core::PasswordChange::Keep,
    ))
    .unwrap();
    block_on(other.sync().sync_now()).unwrap();

    // What **Sync now** does (the button is below the fold in a test window).
    assert!(shown(cx, handle, "sync-now"));
    cx.update(|cx| {
        crate::sync::SyncModel::global(cx).update(cx, |model, cx| model.sync_now(cx));
    });
    settle_slowly(cx, "the desk's host", |cx| {
        HostStore::global(cx)
            .read(cx)
            .hosts()
            .iter()
            .any(|h| h.name == "from the desk")
    });
    settle_slowly(cx, "two devices listed", |cx| {
        crate::sync::SyncModel::global(cx).read(cx).devices().len() == 2
    });
    cx.update(|cx| {
        let model = crate::sync::SyncModel::global(cx).read(cx);
        let names: Vec<_> = model
            .devices()
            .iter()
            .filter_map(|d| d.name.clone())
            .collect();
        assert!(names.contains(&"Desk".to_string()), "{names:?}");
        assert!(model.devices().iter().any(|d| d.this_device));
    });
    assert!(shown(cx, handle, "sync-devices"));
}

#[gpui_kit::test]
async fn hosts_open_from_the_search_and_the_host_key_question_is_answered_by_keyboard(
    cx: &mut TestAppContext,
) {
    use termon_ssh::testing::{MethodKind, PASSWORD, TestServer, USER};

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let trusted = runtime.block_on(TestServer::start(&[MethodKind::Password], None));
    let refused = runtime.block_on(TestServer::start(&[MethodKind::Password], None));
    let (handle, workspace) = open_workspace(cx).await;
    for (name, port) in [("Test box", trusted.port), ("Other box", refused.port)] {
        let draft = termon_hosts::HostDraft {
            name: name.into(),
            hostname: "127.0.0.1".into(),
            port: port.to_string(),
            username: USER.into(),
            ..Default::default()
        };
        cx.update(|cx| {
            HostStore::global(cx).update(cx, |store, cx| {
                store.create(
                    draft,
                    termon_core::PasswordChange::Set(termon_core::Secret::new(PASSWORD)),
                    cx,
                )
            })
        })
        .await
        .unwrap();
    }
    settle(cx, |cx| HostStore::global(cx).read(cx).hosts().len() == 2);

    let search_and_enter = |cx: &mut TestAppContext, text: &str| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click("host-search", cx);
            window.input(text, cx);
            window.press("enter", cx);
        })
        .unwrap();
    };
    let wait_for_question = |cx: &mut TestAppContext| {
        for _ in 0..500 {
            cx.run_until_parked();
            render(cx, handle);
            if exists(cx, handle, "session-trust".into()) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the host key question never appeared");
    };

    // Enter opens the match. The question takes focus on Cancel, so Tab
    // then Enter trusts.
    search_and_enter(cx, "test");
    wait_for_question(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.press("tab", cx);
    })
    .unwrap();
    cx.run_until_parked();
    // A real person presses Enter frames later.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        window.press("enter", cx);
    })
    .unwrap();
    settle_slowly(cx, "greeting", |cx| {
        active_session_text(&workspace, cx).contains("welcome")
    });

    // Escape refuses: nothing is trusted.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.dispatch_action(Box::new(crate::actions::ShowHosts), cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(
        exists(cx, handle, "host-search".into()),
        "back in the library"
    );
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("host-search", cx);
        for _ in "test".chars() {
            window.press("backspace", cx);
        }
    })
    .unwrap();
    search_and_enter(cx, "other");
    wait_for_question(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.press("escape", cx);
    })
    .unwrap();
    for _ in 0..50 {
        cx.run_until_parked();
        render(cx, handle);
    }
    assert!(!exists(cx, handle, "session-trust".into()));
    let saved = cx
        .update(|cx| crate::core(cx).known_hosts().get("127.0.0.1", refused.port))
        .await
        .unwrap();
    assert!(saved.is_none(), "a refused key was saved");
}

/// Waits for an open approval card; returns its index in the transcript.
fn wait_for_card(cx: &mut TestAppContext, workspace: &Entity<Workspace>) -> usize {
    settle_slowly(cx, "an approval card", |cx| {
        agent_transcript(workspace, cx)
            .iter()
            .any(|line| line.starts_with("asks:"))
    });
    cx.update(|cx| agent_transcript(workspace, cx))
        .iter()
        .position(|line| line.starts_with("asks:"))
        .unwrap()
}

fn click(cx: &mut TestAppContext, handle: AnyWindowHandle, id: &str) {
    let id = gpui_kit::SharedString::from(id.to_owned());
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
    })
    .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
async fn the_agent_waits_to_be_turned_on_and_follows_each_hosts_access(cx: &mut TestAppContext) {
    let (_runtime, _server, handle, workspace) = live_session(cx).await;
    cx.update(|cx| {
        crate::core(cx).agent().connect_with(|| {
            termon_agent::AgentClient::connect(termon_agent::testing::scripted_agent().0)
        })
    });
    let host = cx.update(|cx| {
        workspace
            .read(cx)
            .active_session(cx)
            .map(|session| session.read(cx).host_id())
            .unwrap()
            .to_string()
    });
    let panel = |cx: &App| {
        workspace
            .read(cx)
            .active_session(cx)
            .and_then(|session| session.read(cx).agent_panel())
            .unwrap()
    };

    // Off by default: the panel offers to turn it on and opens no thread.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        press_action(window, &crate::agent::ToggleAgent, cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(shown(cx, handle, "agent-gate"));
    assert!(!shown(cx, handle, "agent-composer"));
    assert!(!cx.update(|cx| panel(cx).read(cx).thread_open()));

    // Turning it on from the panel opens the usual intro.
    cx.update_window(handle, |_, window, cx| window.click("agent-gate-allow", cx))
        .unwrap();
    cx.run_until_parked();
    assert!(cx.update(|cx| {
        crate::settings::SettingsModel::global(cx)
            .read(cx)
            .settings()
            .agent
            .enabled
    }));
    assert!(!shown(cx, handle, "agent-gate"));
    assert!(shown(cx, handle, "agent-composer"));

    // Off for this host: the gate again, and the warm thread ends.
    let off = host.clone();
    set_agent(cx, handle, move |s| {
        s.agent.set_access(&off, termon_settings::HostAccess::Off)
    });
    assert!(shown(cx, handle, "agent-gate"));
    assert!(!cx.update(|cx| panel(cx).read(cx).thread_open()));

    // "Allow read-only" brings the panel back, read-only.
    cx.update_window(handle, |_, window, cx| window.click("agent-gate-allow", cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        cx.update(|cx| crate::settings::SettingsModel::global(cx)
            .read(cx)
            .settings()
            .agent
            .access(&host)),
        termon_settings::HostAccess::ReadOnly
    );
    assert!(shown(cx, handle, "agent-composer"));
    assert!(cx.update(|cx| panel(cx).read(cx).read_only()));
}

#[gpui_kit::test]
async fn a_suggested_command_is_typed_only_when_asked_and_the_terminal_asks_back(
    cx: &mut TestAppContext,
) {
    let (_runtime, server, handle, workspace) = live_session(cx).await;
    let seen = use_scripted_agent(cx, handle);
    let press = |cx: &mut TestAppContext, key: &str| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.press(key, cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    press_for(cx, handle, &crate::agent::ToggleAgent);
    // The thread starts with the playbook and this server's facts.
    settle_slowly(cx, "the thread", |_| !seen.sessions().is_empty());
    let host = cx.update(|cx| crate::hosts::HostStore::global(cx).read(cx).hosts()[0].clone());
    let prompt = seen.sessions()[0]["_meta"]["systemPrompt"]["append"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert!(prompt.contains("senior DevOps"), "{prompt}");
    assert!(
        prompt.contains(&format!("- Name: {}\n", host.name)),
        "{prompt}"
    );
    assert!(
        prompt.contains(&format!("{}:{}", host.hostname, host.port)),
        "{prompt}"
    );
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.input("suggest uptime -p", cx);
    })
    .unwrap();
    press(cx, "enter");
    settle_slowly(cx, "the suggestion", |cx| {
        agent_transcript(&workspace, cx).contains(&"suggests: uptime -p".to_owned())
    });
    let card = cx.update(|cx| {
        agent_transcript(&workspace, cx)
            .iter()
            .position(|line| line == "suggests: uptime -p")
            .unwrap()
    });
    // Shown, not typed.
    assert!(shown(cx, handle, &format!("agent-suggestion-{card}")));
    assert!(!server_input(&server).contains("uptime"));

    // "Save as snippet" opens the snippet form with it.
    assert!(!shown(cx, handle, "snippet-save"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click(
            gpui_kit::SharedString::from(format!("agent-suggestion-save-{card}")),
            cx,
        );
    })
    .unwrap();
    cx.run_until_parked();
    assert!(shown(cx, handle, "snippet-save"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.press("escape", cx);
    })
    .unwrap();
    cx.run_until_parked();

    // "Type at prompt" types it, without Return.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click(
            gpui_kit::SharedString::from(format!("agent-suggestion-type-{card}")),
            cx,
        );
    })
    .unwrap();
    settle_slowly(cx, "the typed command", |_| {
        server_input(&server).contains("uptime -p")
    });
    cx.run_until_parked();
    let input = server_input(&server);
    let after = &input[input.find("uptime -p").unwrap()..];
    assert!(!after.contains('\r'), "typed without Return: {input:?}");

    // From the terminal, "Explain the Screen" asks about what it shows.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.dispatch_action(Box::new(crate::agent::ExplainThis), cx);
    })
    .unwrap();
    settle_slowly(cx, "the question", |cx| {
        agent_transcript(&workspace, cx)
            .iter()
            .any(|line| line.starts_with("you: Explain this, from my terminal on this server:"))
    });
}

/// The agent turned on, with the scripted agent standing in for Claude
/// Code's adapter.
fn use_scripted_agent(
    cx: &mut TestAppContext,
    handle: gpui_kit::AnyWindowHandle,
) -> termon_agent::testing::Seen {
    let (agent, seen) = termon_agent::testing::scripted_agent();
    cx.update(|cx| {
        crate::core(cx)
            .agent()
            .connect_with(|| termon_agent::AgentClient::connect(agent))
    });
    set_agent(cx, handle, |s| s.agent.enabled = true);
    seen
}

/// Changes Settings → AI agent from the window.
fn set_agent(
    cx: &mut TestAppContext,
    handle: gpui_kit::AnyWindowHandle,
    edit: impl FnOnce(&mut termon_settings::Settings),
) {
    cx.update_window(handle, |_, window, cx| {
        crate::settings::SettingsModel::global(cx)
            .update(cx, |model, cx| model.update(edit, window, cx))
            .detach();
    })
    .unwrap();
    cx.run_until_parked();
}

fn agent_transcript(workspace: &Entity<Workspace>, cx: &App) -> Vec<String> {
    workspace
        .read(cx)
        .active_session(cx)
        .map(|session| session.read(cx).agent_transcript(cx))
        .unwrap_or_default()
}

/// The message box sits at the bottom of the agent panel.
fn composer_at_bottom(cx: &mut TestAppContext, handle: AnyWindowHandle) -> bool {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let panel = window
            .find(gpui_kit::SharedString::from("agent-panel"))
            .bounds();
        let composer = window
            .find(gpui_kit::SharedString::from("agent-composer"))
            .bounds();
        panel.bottom() - composer.bottom() < gpui_kit::px(16.)
    })
    .unwrap()
}

fn agent_header(workspace: &Entity<Workspace>, cx: &App) -> (String, Vec<(String, String)>, bool) {
    workspace
        .read(cx)
        .active_session(cx)
        .map(|session| session.read(cx).agent_header(cx))
        .unwrap_or_default()
}

/// The tab's agent panel, opened and warm.
async fn open_tab_agent(
    cx: &mut TestAppContext,
    handle: AnyWindowHandle,
    workspace: &Entity<Workspace>,
) -> Entity<crate::agent::AgentPanel> {
    press_for(cx, handle, &crate::agent::ToggleAgent);
    let panel = |cx: &App| {
        workspace
            .read(cx)
            .active_session(cx)
            .and_then(|session| session.read(cx).agent_panel())
    };
    settle_slowly(cx, "the warm thread", |cx| {
        panel(cx).is_some_and(|panel| panel.read(cx).is_ready())
    });
    cx.update(|cx| panel(cx).unwrap())
}

fn pick_label(cx: &mut TestAppContext, handle: AnyWindowHandle, menu: &str, label: &str) {
    use gpui_kit::test::TestQueryExt as _;
    click(cx, handle, menu);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let item = window.find_by_label(label);
        click_point(window, item.bounds().center(), cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn mine(trusted: bool) -> impl FnOnce(&mut termon_settings::Settings) {
    move |s| {
        s.agent.custom.name = "Mine".into();
        s.agent.custom.command = "/opt/my-acp".into();
        if trusted {
            s.agent.custom_trusted = vec![s.agent.custom.trust_key()];
        }
    }
}

#[gpui_kit::test]
async fn switching_agent_starts_a_new_thread(cx: &mut TestAppContext) {
    use termon_settings::AgentProvider;
    let (_runtime, _server, handle, workspace) = live_session(cx).await;
    let seen = use_scripted_agent(cx, handle);
    set_agent(cx, handle, mine(true));
    let panel = open_tab_agent(cx, handle, &workspace).await;
    assert_eq!(
        cx.update(|cx| panel.read(cx).provider_for_test()),
        AgentProvider::Claude
    );
    assert!(exists(cx, handle, "agent-provider".into()));

    // A model picked on Claude stays Claude's.
    pick_label(cx, handle, "agent-option-model", "Sonnet");
    settle(cx, |cx| {
        panel
            .read(cx)
            .header_state()
            .1
            .contains(&("model".into(), "sonnet".into()))
    });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.input("hello", cx);
        window.press("enter", cx);
    })
    .unwrap();
    settle_slowly(cx, "the reply", |cx| !panel.read(cx).is_busy());

    pick_label(cx, handle, "agent-provider", "Mine");
    assert_eq!(
        cx.update(|cx| panel.read(cx).provider_for_test()),
        AgentProvider::Custom
    );
    // Claude's menus went with its session: nothing to pick for Mine yet.
    assert!(cx.update(|cx| panel.read(cx).header_state().1).is_empty());
    let transcript = cx.update(|cx| agent_transcript(&workspace, cx));
    assert!(
        transcript
            .iter()
            .any(|l| l.contains("Your next message starts a new thread with Mine.")),
        "{transcript:?}"
    );
    let agent = cx.update(|cx| SettingsModel::global(cx).read(cx).settings().agent.clone());
    assert_eq!(agent.provider, AgentProvider::Custom);

    let opened = seen.sessions().len();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.input("again", cx);
        window.press("enter", cx);
    })
    .unwrap();
    settle_slowly(cx, "the new thread", |cx| {
        seen.sessions().len() > opened && !panel.read(cx).is_busy()
    });
    assert_eq!(
        cx.update(|cx| panel.read(cx).session_provider_for_test()),
        Some(AgentProvider::Custom)
    );
    // Custom has no model choice of its own: the session keeps its default.
    assert!(
        cx.update(|cx| panel.read(cx).header_state().1)
            .contains(&("model".into(), "opus".into()))
    );
    let agent = cx.update(|cx| SettingsModel::global(cx).read(cx).settings().agent.clone());
    assert_eq!(
        agent.choices_for(AgentProvider::Claude).model.as_deref(),
        Some("sonnet")
    );
    assert_eq!(agent.choices_for(AgentProvider::Custom).model, None);
}

#[gpui_kit::test]
async fn a_custom_agent_asks_once(cx: &mut TestAppContext) {
    use gpui_kit::test::TestQueryExt as _;
    use termon_settings::AgentProvider;
    let (_runtime, _server, handle, workspace) = live_session(cx).await;
    use_scripted_agent(cx, handle);
    set_agent(cx, handle, mine(false));
    let panel = open_tab_agent(cx, handle, &workspace).await;
    let press = |cx: &mut TestAppContext, label: &str| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let button = window.find_by_label(label);
            click_point(window, button.bounds().center(), cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    let provider = |cx: &mut TestAppContext| cx.update(|cx| panel.read(cx).provider_for_test());
    let trusted = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            SettingsModel::global(cx)
                .read(cx)
                .settings()
                .agent
                .custom_trusted
                .clone()
        })
    };

    pick_label(cx, handle, "agent-provider", "Mine");
    press(cx, "Cancel");
    assert_eq!(provider(cx), AgentProvider::Claude);
    assert!(trusted(cx).is_empty());

    pick_label(cx, handle, "agent-provider", "Mine");
    press(cx, "Use it");
    assert_eq!(provider(cx), AgentProvider::Custom);
    assert_eq!(trusted(cx), [r#"["/opt/my-acp"]"#]);
    // The empty thread names it, and where what you write goes.
    assert!(shown(cx, handle, "agent-intro"));
    let intro = cx.update(|cx| panel.read(cx).intro_text(cx)).join(" ");
    assert!(intro.contains("Mine"), "{intro}");
    assert!(intro.contains("sent to the agent's provider"), "{intro}");

    // Asked once: switching back and again doesn't ask.
    pick_label(cx, handle, "agent-provider", "Claude Code");
    assert_eq!(provider(cx), AgentProvider::Claude);
    pick_label(cx, handle, "agent-provider", "Mine");
    assert_eq!(provider(cx), AgentProvider::Custom);
}

#[gpui_kit::test]
async fn a_changed_command_asks_again(cx: &mut TestAppContext) {
    use termon_settings::AgentProvider;
    let (_runtime, _server, handle, workspace) = live_session(cx).await;
    use_scripted_agent(cx, handle);
    set_agent(cx, handle, mine(true));
    let panel = open_tab_agent(cx, handle, &workspace).await;
    pick_label(cx, handle, "agent-provider", "Mine");
    assert_eq!(
        cx.update(|cx| panel.read(cx).provider_for_test()),
        AgentProvider::Custom
    );
    // Another command was never allowed: Claude Code runs until it is.
    set_agent(cx, handle, |s| s.agent.custom.command = "/opt/other".into());
    assert_eq!(
        cx.update(|cx| panel.read(cx).provider_for_test()),
        AgentProvider::Claude
    );
    assert_ne!(
        cx.update(|cx| panel.read(cx).session_provider_for_test()),
        Some(AgentProvider::Custom)
    );
}

#[gpui_kit::test]
async fn a_sign_in_error_mid_thread_gets_the_hint(cx: &mut TestAppContext) {
    let (_runtime, _server, handle, workspace) = live_session(cx).await;
    use_scripted_agent(cx, handle);
    let panel = open_tab_agent(cx, handle, &workspace).await;
    cx.update(|cx| {
        panel.update(cx, |panel, cx| {
            panel.apply_for_test(
                termon_agent::AgentEvent::TurnEnded(Err("Authentication required".into())),
                cx,
            )
        })
    });
    let transcript = cx.update(|cx| agent_transcript(&workspace, cx)).join("\n");
    assert!(
        transcript.contains("Run `claude` in a terminal"),
        "{transcript}"
    );
}

#[gpui_kit::test]
async fn fleet_never_runs_a_custom_agent(cx: &mut TestAppContext) {
    use gpui_kit::test::TestQueryExt as _;
    use termon_settings::AgentProvider;
    let (handle, workspace) = open_workspace(cx).await;
    let seen = use_scripted_agent(cx, handle);
    set_agent(cx, handle, mine(true));
    set_agent(cx, handle, |s| s.agent.provider = AgentProvider::Custom);
    let page = show_fleet(cx, handle, &workspace);
    let panel = cx.update(|cx| page.read(cx).panel().clone());
    assert_eq!(
        cx.update(|cx| panel.read(cx).provider_for_test()),
        AgentProvider::Claude
    );
    click(cx, handle, "agent-provider");
    let offered = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.find_all_by_label("Mine").len()
        })
        .unwrap();
    assert_eq!(offered, 0, "Custom isn't offered in Fleet");
    cx.update_window(handle, |_, window, cx| window.press("escape", cx))
        .unwrap();
    cx.update_window(handle, |_, window, cx| {
        panel.update(cx, |panel, cx| panel.new_thread_for_test(window, cx))
    })
    .unwrap();
    settle(cx, |cx| {
        !seen.sessions().is_empty() && panel.read(cx).session_provider_for_test().is_some()
    });
    assert_eq!(
        cx.update(|cx| panel.read(cx).session_provider_for_test()),
        Some(AgentProvider::Claude)
    );
}

#[gpui_kit::test]
async fn the_agent_is_set_in_settings(cx: &mut TestAppContext) {
    use gpui_kit::component::input::InputEvent;
    use gpui_kit::component::select::{SelectEvent, SelectState};
    use gpui_kit::test::TestQueryExt as _;
    use termon_settings::AgentProvider;
    let (handle, workspace) = open_workspace(cx).await;
    cx.update_window(handle, |_, window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.open_settings(crate::settings::SettingsSection::Agent, window, cx)
        })
    })
    .unwrap();
    cx.run_until_parked();
    let page = cx.update(|cx| workspace.read(cx).settings_page());
    let (select, [name, command], [args, env]) = cx.update(|cx| page.read(cx).agent_inputs(cx));
    let agent = |cx: &mut TestAppContext| {
        cx.update(|cx| SettingsModel::global(cx).read(cx).settings().agent.clone())
    };
    let options = |cx: &mut TestAppContext| cx.update(|cx| page.read(cx).agent_choices(cx));
    // Only shipped agents until the user's own has a command.
    assert_eq!(options(cx), ["Claude Code"]);

    // The user's own agent: saved when a field loses focus.
    cx.update_window(handle, |_, window, cx| {
        name.update(cx, |i, cx| i.set_value("Mine", window, cx));
        command.update(cx, |i, cx| i.set_value(" /opt/my-acp ", window, cx));
        args.update(cx, |i, cx| i.set_value("--acp\n\n  --quiet ", window, cx));
        env.update(cx, |i, cx| {
            i.set_value("MY_HOME=/tmp/x\nnot a pair\n", window, cx)
        });
    })
    .unwrap();
    cx.update(|cx| {
        name.update(cx, |_, cx| cx.emit(InputEvent::Blur));
        command.update(cx, |_, cx| cx.emit(InputEvent::Blur));
        args.update(cx, |_, cx| cx.emit(InputEvent::Blur));
        env.update(cx, |_, cx| cx.emit(InputEvent::Blur));
    });
    cx.run_until_parked();
    let custom = agent(cx).custom;
    assert_eq!(custom.name, "Mine");
    assert_eq!(custom.command, "/opt/my-acp");
    assert_eq!(custom.args, ["--acp", "--quiet"]);
    assert_eq!(custom.env, [("MY_HOME".to_owned(), "/tmp/x".to_owned())]);
    assert_eq!(options(cx), ["Claude Code", "Mine"]);

    // Picking it asks once, as the panel does.
    let pick = |cx: &mut TestAppContext, label: &str| {
        let label = gpui_kit::SharedString::from(label.to_owned());
        cx.update_window(handle, |_, window, cx| {
            select.update(
                cx,
                |state: &mut SelectState<Vec<gpui_kit::SharedString>>, cx| {
                    state.set_selected_value(&label, window, cx);
                    cx.emit(SelectEvent::Confirm(Some(label.clone())));
                },
            )
        })
        .unwrap();
        cx.run_until_parked();
    };
    let press = |cx: &mut TestAppContext, label: &str| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let button = window.find_by_label(label);
            click_point(window, button.bounds().center(), cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    pick(cx, "Mine");
    press(cx, "Cancel");
    assert_eq!(agent(cx).provider, AgentProvider::Claude);
    assert_eq!(
        cx.update(|cx| select.read(cx).selected_value().cloned())
            .as_deref(),
        Some("Claude Code")
    );
    pick(cx, "Mine");
    press(cx, "Use it");
    assert_eq!(agent(cx).provider, AgentProvider::Custom);
    assert_eq!(
        agent(cx).custom_trusted,
        [r#"["/opt/my-acp","--acp","--quiet"]"#]
    );
}

#[gpui_kit::test]
async fn no_api_key_row_without_a_saved_key(cx: &mut TestAppContext) {
    let (handle, workspace) = open_workspace(cx).await;
    cx.update_window(handle, |_, window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.open_settings(crate::settings::SettingsSection::Agent, window, cx)
        })
    })
    .unwrap();
    for _ in 0..20 {
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(shown(cx, handle, "agent-provider-select"));
    assert!(!exists(cx, handle, "agent-key-row".into()));
    // How to sign in still shows.
    assert!(shown(cx, handle, "agent-sign-in-note"));
}

#[gpui_kit::test]
async fn the_api_key_field_is_gone(cx: &mut TestAppContext) {
    let (handle, workspace) = open_workspace(cx).await;
    // A key an older Termon saved can only be forgotten, not set.
    let saved = cx.update(|cx| crate::core(cx).agent().save_api_key_for_test("sk-old"));
    saved.await.unwrap();
    let has = cx.update(|cx| crate::core(cx).agent().has_saved_api_key());
    assert!(has.await.unwrap(), "the key is saved");
    cx.update_window(handle, |_, window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.open_settings(crate::settings::SettingsSection::Agent, window, cx)
        })
    })
    .unwrap();
    // The keyring answers off the UI thread.
    let mut shown_key = false;
    for _ in 0..200 {
        cx.run_until_parked();
        if exists(cx, handle, "agent-forget-key".into()) {
            shown_key = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(shown_key, "Forget the saved API key shows");
    assert!(exists(cx, handle, "agent-key-row".into()));
    assert!(!exists(cx, handle, "agent-key-save".into()));
    assert!(!exists(cx, handle, "agent-key-input".into()));
}

#[gpui_kit::test]
async fn claude_asks_before_running_a_command_on_the_tab_server(cx: &mut TestAppContext) {
    let (_runtime, server, handle, workspace) = live_session(cx).await;
    // The scripted agent stands in for Claude Code's adapter.
    use_scripted_agent(cx, handle);
    let press = |cx: &mut TestAppContext, key: &str| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.press(key, cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    let ask = |cx: &mut TestAppContext, text: &str| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.input(text, cx);
        })
        .unwrap();
        press(cx, "enter");
    };

    // ⌘⇧I opens the panel with its message field focused.
    press_for(cx, handle, &crate::agent::ToggleAgent);
    assert!(shown(cx, handle, "agent-intro"));
    // The thread opens while the panel does, before any message.
    settle_slowly(cx, "the warm thread", |cx| {
        workspace
            .read(cx)
            .active_session(cx)
            .and_then(|session| session.read(cx).agent_panel())
            .is_some_and(|panel| panel.read(cx).is_ready())
    });
    assert!(cx.update(|cx| agent_transcript(&workspace, cx)).is_empty());
    assert!(
        composer_at_bottom(cx, handle),
        "empty: the box is at the bottom"
    );

    // A command waits on a card; nothing runs before the answer.
    ask(cx, "run echo from-claude");
    let card = wait_for_card(cx, &workspace);
    let mut transcript = cx.update(|cx| agent_transcript(&workspace, cx));
    transcript.sort();
    assert_eq!(
        transcript,
        [
            "asks: run `echo from-claude`",
            "tool running: termon: run_command",
            "you: run echo from-claude",
        ]
    );
    assert!(server.seen().input.is_empty());
    // ⌘Y answers the open card, as Allow does.
    press_for(cx, handle, &crate::agent::AllowAction);
    settle_slowly(cx, "the reply", |cx| {
        agent_transcript(&workspace, cx)
            .last()
            .is_some_and(|line| line.starts_with("claude:"))
    });
    let transcript = cx.update(|cx| agent_transcript(&workspace, cx));
    assert_eq!(
        transcript[card], "Allow: run `echo from-claude`",
        "{transcript:?}"
    );
    assert!(transcript.contains(&"tool done: termon: run_command".to_owned()));
    assert_eq!(
        transcript.last().unwrap(),
        "claude: exit status: 0\nstdout:\nfrom-claude\n"
    );
    // The card shows what the command printed.
    let outputs = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            workspace
                .read(cx)
                .active_session(cx)
                .and_then(|session| session.read(cx).agent_panel())
                .map(|panel| panel.read(cx).outputs())
                .unwrap_or_default()
        })
    };
    assert_eq!(outputs(cx), ["exit status: 0\nstdout:\nfrom-claude"]);
    assert!(shown(cx, handle, &format!("agent-output-text-{card}")));
    // It ran on its own channel: nothing was typed into the shell.
    assert!(server.seen().input.is_empty());

    assert!(composer_at_bottom(cx, handle), "with messages too");
    // Send stays inside the panel, whatever the settings take.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let panel = window
            .find(gpui_kit::SharedString::from("agent-panel"))
            .bounds();
        let send = window
            .find(gpui_kit::SharedString::from("agent-send"))
            .bounds();
        assert!(send.right() <= panel.right(), "{send:?} in {panel:?}");
    })
    .unwrap();

    // The thread took its title from the first message, and shows Claude's
    // model and effort settings.
    let (title, options, wide) = cx.update(|cx| agent_header(&workspace, cx));
    assert_eq!(title, "run echo from-claude");
    let ids: Vec<_> = options.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, ["model", "effort"], "{options:?}");
    assert!(!wide);
    assert!(shown(cx, handle, "agent-option-model"));
    assert!(shown(cx, handle, "agent-option-effort"));

    // Fill the tab hides the terminal; again puts it back.
    click(cx, handle, "agent-wide");
    assert!(cx.update(|cx| agent_header(&workspace, cx)).2);
    assert!(!shown(cx, handle, "terminal"));
    click(cx, handle, "agent-wide");
    assert!(shown(cx, handle, "terminal"));

    // Denied: Claude is told, and nothing runs.
    ask(cx, "run warn nope");
    let card = wait_for_card(cx, &workspace);
    press_for(cx, handle, &crate::agent::DenyAction);
    settle_slowly(cx, "the refusal", |cx| {
        agent_transcript(&workspace, cx)
            .last()
            .is_some_and(|line| line.contains("declined"))
    });
    let transcript = cx.update(|cx| agent_transcript(&workspace, cx));
    assert_eq!(transcript[card], "Deny: run `warn nope`");
    assert!(transcript.contains(&"tool failed: termon: run_command".to_owned()));

    // Bypass permissions: the command runs without a card.
    let panel = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            workspace
                .read(cx)
                .active_session(cx)
                .and_then(|session| session.read(cx).agent_panel())
                .unwrap()
        })
    };
    let p = panel(cx);
    cx.update(|cx| p.update(cx, |p, cx| p.set_mode(termon_agent::Mode::Bypass, cx)));
    assert!(shown(cx, handle, "agent-mode"));
    // Fleet's Bypass switch is for the Fleet agent only.
    assert!(!exists(cx, handle, "agent-bypass".into()));
    let cards = |cx: &App| {
        agent_transcript(&workspace, cx)
            .iter()
            .filter(|line| line.starts_with("asks:") || line.starts_with("Allow"))
            .count()
    };
    let before = cx.update(|cx| cards(cx));
    ask(cx, "run echo no-card");
    settle_slowly(cx, "the bypassed reply", |cx| {
        agent_transcript(&workspace, cx)
            .last()
            .is_some_and(|line| line.contains("no-card\n"))
    });
    assert_eq!(cx.update(|cx| cards(cx)), before, "nothing asked");
    // Without a card, the tool's row shows the output.
    assert_eq!(
        outputs(cx).last().map(String::as_str),
        Some("exit status: 0\nstdout:\nno-card")
    );
    cx.update(|cx| p.update(cx, |p, cx| p.set_mode(termon_agent::Mode::AutoRead, cx)));

    // Stop ends a running turn; ⌘⇧I hides the panel again.
    ask(cx, "wait");
    settle_window(cx, handle, "the stop button", |w| {
        w.try_find(gpui_kit::SharedString::from("agent-stop"))
            .is_some()
    });
    click(cx, handle, "agent-stop");
    settle_slowly(cx, "the stop", |cx| {
        agent_transcript(&workspace, cx)
            .last()
            .is_some_and(|line| line == "note: Stopped.")
    });
    // Esc stops a turn too.
    ask(cx, "wait");
    settle_window(cx, handle, "the stop button", |w| {
        w.try_find(gpui_kit::SharedString::from("agent-stop"))
            .is_some()
    });
    press(cx, "escape");
    settle_slowly(cx, "the second stop", |cx| {
        let transcript = agent_transcript(&workspace, cx);
        transcript
            .iter()
            .filter(|line| *line == "note: Stopped.")
            .count()
            == 2
    });
    // A new thread starts empty.
    cx.update(|cx| p.update(cx, |p, cx| p.set_mode(termon_agent::Mode::Bypass, cx)));
    click(cx, handle, "agent-new");
    assert!(cx.update(|cx| agent_transcript(&workspace, cx)).is_empty());
    assert_eq!(
        cx.update(|cx| p.read(cx).mode()),
        termon_agent::Mode::AutoRead,
        "bypass ends with the thread"
    );
    assert_eq!(cx.update(|cx| agent_header(&workspace, cx)).0, "");
    assert!(shown(cx, handle, "agent-intro"));
    press_for(cx, handle, &crate::agent::ToggleAgent);
    assert!(!shown(cx, handle, "agent-panel"));

    // Ask AI in the bottom bar does the same.
    click(cx, handle, "session-ask-ai");
    assert!(shown(cx, handle, "agent-panel"));
    click(cx, handle, "session-ask-ai");
    assert!(!shown(cx, handle, "agent-panel"));
}

#[gpui_kit::test]
async fn a_question_keeps_the_keyboard_when_its_tab_comes_back(cx: &mut TestAppContext) {
    use termon_ssh::testing::{MethodKind, PASSWORD, TestServer, USER};

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let server = runtime.block_on(TestServer::start(&[MethodKind::Password], None));
    let (handle, workspace) = open_workspace(cx).await;
    let draft = termon_hosts::HostDraft {
        name: "Test box".into(),
        hostname: "127.0.0.1".into(),
        port: server.port.to_string(),
        username: USER.into(),
        ..Default::default()
    };
    cx.update(|cx| {
        HostStore::global(cx).update(cx, |store, cx| {
            store.create(draft, termon_core::PasswordChange::Keep, cx)
        })
    })
    .await
    .unwrap();
    settle(cx, |cx| HostStore::global(cx).read(cx).hosts().len() == 1);
    let press = |cx: &mut TestAppContext, key: &str| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.press(key, cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    let wait_for = |cx: &mut TestAppContext, id: &str| {
        for _ in 0..500 {
            cx.run_until_parked();
            render(cx, handle);
            if exists(cx, handle, id.into()) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("{id} never appeared");
    };

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("host-search", cx);
        window.input("Test", cx);
        window.press("enter", cx);
    })
    .unwrap();
    wait_for(cx, "session-trust");
    press(cx, "tab");
    press(cx, "enter");
    wait_for(cx, "session-secret");

    // Away to the library and back: the password field has the keyboard.
    press_for(cx, handle, &crate::sessions::PreviousTab);
    assert!(exists(cx, handle, "host-search".into()), "in the library");
    press_for(cx, handle, &crate::sessions::NextTab);
    assert!(exists(cx, handle, "session-secret".into()));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.input(PASSWORD, cx);
    })
    .unwrap();
    press(cx, "enter");
    settle_slowly(cx, "greeting", |cx| {
        active_session_text(&workspace, cx).contains("welcome")
    });
}

#[gpui_kit::test]
async fn a_question_in_a_background_tab_leaves_the_keyboard_alone(cx: &mut TestAppContext) {
    use termon_ssh::testing::{MethodKind, PASSWORD, TestServer, USER};

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let server = runtime.block_on(TestServer::start(&[MethodKind::Password], None));
    let (handle, workspace) = open_workspace(cx).await;
    let draft = termon_hosts::HostDraft {
        name: "Test box".into(),
        hostname: "127.0.0.1".into(),
        port: server.port.to_string(),
        username: USER.into(),
        ..Default::default()
    };
    cx.update(|cx| {
        HostStore::global(cx).update(cx, |store, cx| {
            store.create(
                draft,
                termon_core::PasswordChange::Set(termon_core::Secret::new(PASSWORD)),
                cx,
            )
        })
    })
    .await
    .unwrap();
    settle(cx, |cx| HostStore::global(cx).read(cx).hosts().len() == 1);
    let press = |cx: &mut TestAppContext, key: &str| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.press(key, cx);
        })
        .unwrap();
        cx.run_until_parked();
    };

    // Open the host and go straight back to the library, before the
    // server's key arrives.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("host-search", cx);
        window.input("Test", cx);
        window.press("enter", cx);
        window.render_frame(cx);
    })
    .unwrap();
    press_for(cx, handle, &crate::sessions::PreviousTab);
    assert!(exists(cx, handle, "host-search".into()), "in the library");
    // The question comes while the tab is hidden.
    for _ in 0..100 {
        cx.run_until_parked();
        render(cx, handle);
        std::thread::sleep(Duration::from_millis(10));
    }
    // Keys pressed in the library stay there: Enter doesn't answer it.
    press(cx, "escape");
    press(cx, "enter");
    press_for(cx, handle, &crate::sessions::NextTab);
    for _ in 0..500 {
        cx.run_until_parked();
        render(cx, handle);
        if exists(cx, handle, "session-trust".into()) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        exists(cx, handle, "session-trust".into()),
        "the question is still open"
    );
    // And now it has the keyboard: Tab, Enter trusts.
    press(cx, "tab");
    press(cx, "enter");
    settle_slowly(cx, "greeting", |cx| {
        active_session_text(&workspace, cx).contains("welcome")
    });
}

#[gpui_kit::test]
async fn the_agent_thread_scrolls_and_follows_only_at_the_bottom(cx: &mut TestAppContext) {
    let (_runtime, _server, handle, workspace) = live_session(cx).await;
    use_scripted_agent(cx, handle);
    let press = |cx: &mut TestAppContext, key: &str| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.press(key, cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    let replies = |cx: &App| {
        agent_transcript(&workspace, cx)
            .iter()
            .filter(|line| line.starts_with("claude:"))
            .count()
    };
    let ask = |cx: &mut TestAppContext, text: &str| {
        let before = cx.update(|cx| replies(cx));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.input(text, cx);
        })
        .unwrap();
        press(cx, "enter");
        settle_slowly(cx, "the reply", |cx| replies(cx) > before);
        render(cx, handle);
        render(cx, handle);
    };
    let panel = cx.update(|cx| workspace.read(cx).active_session(cx).unwrap().downgrade());
    let scroll = |cx: &mut TestAppContext| {
        render(cx, handle);
        cx.update(|cx| {
            panel
                .upgrade()
                .and_then(|s| s.read(cx).agent_panel())
                .map(|p| p.read(cx).scroll_state())
                .unwrap()
        })
    };

    press_for(cx, handle, &crate::agent::ToggleAgent);
    let long = "a long message that wraps over a few lines in the panel ".repeat(4);
    for i in 0..8 {
        ask(cx, &format!("{i}: {long}"));
    }
    // More than fits: it scrolls, and nothing was squeezed to make it fit.
    let (offset, max) = scroll(cx);
    assert!(max > 100., "the thread overflows: {max}");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        for i in 0..3 {
            let id = gpui_kit::SharedString::from(format!("agent-user-{i}"));
            if let Some(item) = window.try_find(id) {
                assert!(
                    item.bounds().size.height > px(30.),
                    "{i}: {:?}",
                    item.bounds()
                );
            }
        }
    })
    .unwrap();
    // At the bottom, it follows new replies.
    assert!(max - offset < 2., "at the bottom: {offset} of {max}");

    // A card that comes in while the user is scrolled up: ⌘Y shows it
    // first, and only answers it once it's in view.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.input("run echo late", cx);
    })
    .unwrap();
    press(cx, "enter");
    wait_for_card(cx, &workspace);
    render(cx, handle);
    let (offset, _) = scroll(cx);
    let bounds = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window
                .find(gpui_kit::SharedString::from("agent-scroll"))
                .bounds()
        })
        .unwrap();
    let (x, y) = (f32::from(bounds.center().x), f32::from(bounds.center().y));
    scroll_at(cx, handle, x, y, 400.);
    let (up, _) = scroll(cx);
    assert!(up < offset - 100., "scrolled up: {up} from {offset}");
    let before = cx.update(|cx| replies(cx));
    press_for(cx, handle, &crate::agent::AllowAction);
    render(cx, handle);
    let (shown, _) = scroll(cx);
    assert!(
        shown > up + 100.,
        "the card came into view: {shown} from {up}"
    );
    assert!(
        agent_transcript_has_open_card(&workspace, cx),
        "not answered unseen"
    );
    press_for(cx, handle, &crate::agent::AllowAction);
    settle_slowly(cx, "the late reply", |cx| replies(cx) > before);
    render(cx, handle);
    let (after, max) = scroll(cx);
    assert!(max - after < 2., "following again: {after} of {max}");
}

fn agent_transcript_has_open_card(workspace: &Entity<Workspace>, cx: &mut TestAppContext) -> bool {
    cx.update(|cx| {
        agent_transcript(workspace, cx)
            .iter()
            .any(|line| line.starts_with("asks:"))
    })
}

/// Writes `count` small files into a fresh folder.
fn big_folder(name: &str, count: usize) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("termon-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for i in 0..count {
        std::fs::write(dir.join(format!("file-{i:05}.log")), b"x").unwrap();
    }
    dir
}

/// A draw as the app does it. `render_frame` refreshes the window first,
/// which redraws cached views too.
fn draw(cx: &mut TestAppContext, handle: AnyWindowHandle) {
    cx.update_window(handle, |_, window, cx| window.draw(cx).clear(cx))
        .unwrap();
}

#[gpui_kit::test]
async fn a_big_folder_builds_only_the_rows_in_view(cx: &mut TestAppContext) {
    let folder = big_folder("big-folder", 2000);
    let (_runtime, server, handle, _workspace) = live_session(cx).await;
    server.serve_files(&folder);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        press_action(window, &crate::sessions::ToggleFiles, cx);
    })
    .unwrap();
    settle_window(cx, handle, "the listing", |w| {
        row_shown(w, "file-00000.log")
    });
    assert!(
        cx.update_window(handle, |_, w, _| !row_shown(w, "file-01999.log"))
            .unwrap(),
        "rows far below the fold aren't built"
    );
    // Rows span the list, so the size and date columns line up.
    let (row, list) = cx
        .update_window(handle, |_, window, _| {
            (
                window.find("file-row-file-00000.log").bounds().size.width,
                window.find("files-scroll").bounds().size.width,
            )
        })
        .unwrap();
    assert!(row > list * 0.95, "row {row:?} of list {list:?}");
    // Typing a name still reaches them: the list scrolls to it.
    cx.update_window(handle, |_, window, cx| {
        window.click("file-row-file-00000.log", cx);
        for key in "file-01999".chars() {
            window.press(&key.to_string(), cx);
        }
    })
    .unwrap();
    settle_window(cx, handle, "the last row", |w| {
        row_shown(w, "file-01999.log")
    });
    let _ = std::fs::remove_dir_all(&folder);
}

#[gpui_kit::test]
async fn terminal_output_leaves_the_agent_thread_as_drawn(cx: &mut TestAppContext) {
    let (_runtime, _server, handle, workspace) = live_session(cx).await;
    use_scripted_agent(cx, handle);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        press_action(window, &crate::agent::ToggleAgent, cx);
    })
    .unwrap();
    cx.run_until_parked();
    let session = cx
        .update(|cx| workspace.read(cx).active_session(cx))
        .expect("session");
    let panel = cx
        .update(|cx| session.read(cx).agent_panel())
        .expect("agent panel");
    cx.update(|cx| panel.update(cx, |panel, cx| panel.fill_for_timing(100, cx)));
    draw(cx, handle);
    draw(cx, handle);

    // A long thread builds only what's in view: the bottom.
    let found = |cx: &mut TestAppContext, id: &str| {
        cx.update_window(handle, |_, window, _| {
            window
                .try_find(gpui_kit::SharedString::from(id.to_owned()))
                .is_some()
        })
        .unwrap()
    };
    assert!(found(cx, "agent-reply-299"), "the last reply is in view");
    assert!(!found(cx, "agent-user-0"), "the first isn't built");

    // Output in the terminal redraws the terminal, not the thread.
    let before = cx.update(|cx| panel.read(cx).renders());
    for _ in 0..10 {
        cx.update(|cx| session.update(cx, |_, cx| cx.notify()));
        draw(cx, handle);
    }
    assert_eq!(cx.update(|cx| panel.read(cx).renders()), before);

    // A change in the thread does redraw it.
    cx.update(|cx| panel.update(cx, |_, cx| cx.notify()));
    draw(cx, handle);
    assert_eq!(cx.update(|cx| panel.read(cx).renders()), before + 1);
}

/// Frame times with a big folder and a long thread open, for comparing
/// changes (debug builds: compare runs, not against 16 ms).
/// `cargo test -p termon-ui frame_times -- --ignored --nocapture`
#[gpui_kit::test]
#[ignore = "timing harness"]
async fn frame_times(cx: &mut TestAppContext) {
    let folder = big_folder("frame-times", 3000);
    let (_runtime, server, handle, workspace) = live_session(cx).await;
    server.serve_files(&folder);
    let session = cx
        .update(|cx| workspace.read(cx).active_session(cx))
        .expect("session");
    let time = |cx: &mut TestAppContext, label: &str, notify: &dyn Fn(&mut App)| {
        let frames = 30;
        let start = std::time::Instant::now();
        for _ in 0..frames {
            cx.update(|cx| notify(cx));
            draw(cx, handle);
        }
        let ms = start.elapsed().as_secs_f64() * 1e3 / f64::from(frames);
        println!("{label}: {ms:.2} ms/frame");
    };
    let output = {
        let session = session.clone();
        move |cx: &mut App| session.update(cx, |_, cx| cx.notify())
    };
    time(cx, "terminal output", &output);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        press_action(window, &crate::sessions::ToggleFiles, cx);
    })
    .unwrap();
    settle_window(cx, handle, "the listing", |w| {
        row_shown(w, "file-00000.log")
    });
    time(cx, "terminal output, 3000 files open", &output);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        press_action(window, &crate::sessions::ToggleFiles, cx);
        press_action(window, &crate::agent::ToggleAgent, cx);
    })
    .unwrap();
    cx.run_until_parked();
    let panel = cx
        .update(|cx| session.read(cx).agent_panel())
        .expect("agent panel");
    cx.update(|cx| panel.update(cx, |panel, cx| panel.fill_for_timing(100, cx)));
    time(cx, "terminal output, 100-turn thread open", &output);
    let streaming = {
        let panel = panel.clone();
        move |cx: &mut App| panel.update(cx, |_, cx| cx.notify())
    };
    time(cx, "reply streaming, 100-turn thread", &streaming);
    let _ = std::fs::remove_dir_all(&folder);
}

// Settings persistence, store events and per-tab subscriptions.

#[gpui_kit::test]
async fn the_last_settings_edit_is_the_one_saved(cx: &mut TestAppContext) {
    let (handle, _) = open_workspace(cx).await;
    // The first write is slow, so an unserialised second write would finish
    // before it and the older snapshot would end up on disk.
    let written = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let executor = cx.executor();
    cx.update(|cx| {
        let written = written.clone();
        SettingsModel::global(cx).update(cx, |model, _| {
            model.set_save(move |settings| {
                let written = written.clone();
                let delay = if settings.terminal.font_size == Some(20) {
                    200
                } else {
                    10
                };
                let timer = executor.timer(Duration::from_millis(delay));
                Box::pin(async move {
                    timer.await;
                    written.lock().unwrap().push(settings.terminal.font_size);
                    Ok(())
                })
            })
        })
    });
    let mut saves = Vec::new();
    for size in [20, 21] {
        let task = cx
            .update_window(handle, |_, window, cx| {
                SettingsModel::global(cx).update(cx, |model, cx| {
                    model.update(|s| s.terminal.font_size = Some(size), window, cx)
                })
            })
            .unwrap();
        saves.push(task);
    }
    for _ in 0..5 {
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
    }
    for save in saves {
        save.await.expect("saved");
    }
    assert_eq!(*written.lock().unwrap(), [Some(20), Some(21)]);
}

#[gpui_kit::test]
async fn snippet_scopes_follow_deleted_hosts_even_when_the_count_holds(cx: &mut TestAppContext) {
    open_workspace(cx).await;
    let draft = |hostname: &str| termon_hosts::HostDraft {
        hostname: hostname.into(),
        ..Default::default()
    };
    let gone = create_host(cx, draft("gone.example.com"));
    let kept = create_host(cx, draft("kept.example.com"));
    save_snippet(
        cx,
        termon_core::SnippetDraft {
            name: "Uptime".into(),
            body: "uptime".into(),
            hosts: vec![gone.id, kept.id],
            ..Default::default()
        },
    );
    let scoped = |cx: &App| {
        crate::snippets::SnippetStore::global(cx)
            .read(cx)
            .snippets()[0]
            .hosts
            .clone()
    };

    // Another device deleted one host and added one: the count is unchanged.
    let core = cx.update(|cx| crate::core(cx).clone());
    let hosts = core.hosts();
    cx.foreground_executor()
        .block_on(hosts.delete(gone.id))
        .expect("deleted");
    cx.foreground_executor()
        .block_on(hosts.create(draft("new.example.com"), termon_core::PasswordChange::Keep))
        .expect("created");
    cx.update(|cx| HostStore::global(cx).update(cx, |store, cx| store.reload(cx)));
    settle(cx, |cx| scoped(cx) == [kept.id]);

    // Deleting a group drops it from snippet scopes too.
    let group = create_group(cx, "Web");
    save_snippet(
        cx,
        termon_core::SnippetDraft {
            name: "Disk".into(),
            body: "df -h".into(),
            groups: vec![group.id],
            ..Default::default()
        },
    );
    cx.update(|cx| {
        HostStore::global(cx)
            .update(cx, |store, cx| store.delete_group(group.id, cx))
            .detach();
    });
    settle(cx, |cx| {
        crate::snippets::SnippetStore::global(cx)
            .read(cx)
            .snippets()
            .iter()
            .all(|snippet| snippet.groups.is_empty())
    });
}

#[gpui_kit::test]
async fn closed_tabs_release_their_subscriptions(cx: &mut TestAppContext) {
    use termon_core::{Layout, LayoutNode};
    let (handle, workspace) = open_workspace(cx).await;
    let host = create_host(
        cx,
        termon_hosts::HostDraft {
            hostname: "idle.example.com".into(),
            ..Default::default()
        },
    )
    .id;
    let before = cx.update(|cx| workspace.read(cx).subscription_count());
    let pane = || LayoutNode::Pane {
        host,
        files_only: false,
    };
    let layout = Layout {
        tabs: vec![pane(), pane(), pane()],
        active: 1,
    };
    cx.update_window(handle, |_, window, cx| {
        workspace.update(cx, |w, cx| w.restore(layout, window, cx))
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| workspace.read(cx).sessions(cx).len()), 3);
    for _ in 0..8 {
        cx.update_window(handle, |_, window, cx| {
            press_action(window, &crate::sessions::CloseTab, cx)
        })
        .unwrap();
        cx.run_until_parked();
    }
    cx.update(|cx| {
        assert!(workspace.read(cx).sessions(cx).is_empty());
        assert_eq!(workspace.read(cx).subscription_count(), before);
    });
}

// Agent panel and Files panel: work kept out of rendering.

#[gpui_kit::test]
async fn a_write_card_is_diffed_once_and_its_rows_follow_without_a_render(cx: &mut TestAppContext) {
    let (_runtime, _server, handle, workspace) = live_session(cx).await;
    use_scripted_agent(cx, handle);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        press_action(window, &crate::agent::ToggleAgent, cx);
    })
    .unwrap();
    cx.run_until_parked();
    let panel = cx
        .update(|cx| {
            workspace
                .read(cx)
                .active_session(cx)
                .and_then(|session| session.read(cx).agent_panel())
        })
        .expect("agent panel");

    let before = crate::agent::diffs_computed();
    cx.update(|cx| {
        panel.update(cx, |panel, cx| {
            panel.ask_for_test(
                termon_agent::Action::WriteFile {
                    path: "/etc/motd".into(),
                    before: Some("hello\n".into()),
                    after: "hello\nworld\n".into(),
                },
                cx,
            );
            assert!(panel.rows_in_sync(), "the rows follow the thread at once");
        })
    });
    assert_eq!(crate::agent::diffs_computed(), before + 1);
    draw(cx, handle);
    assert!(
        cx.update_window(handle, |_, window, _| window
            .try_find("agent-diff")
            .is_some())
            .unwrap(),
        "the card shows its diff"
    );

    // Each redraw (a streamed chunk, say) draws the diff it has.
    for _ in 0..10 {
        cx.update(|cx| panel.update(cx, |_, cx| cx.notify()));
        draw(cx, handle);
    }
    assert_eq!(
        crate::agent::diffs_computed(),
        before + 1,
        "drawing the card doesn't diff again"
    );
}

// Settings: one page at a time, controls that follow the saved settings.

#[gpui_kit::test]
async fn settings_open_on_a_page_and_follow_changes_made_elsewhere(cx: &mut TestAppContext) {
    use crate::settings::SettingsSection;
    let (handle, workspace) = open_workspace(cx).await;
    let open = |cx: &mut TestAppContext, section: SettingsSection| {
        cx.update_window(handle, |_, window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.open_settings(section, window, cx)
            })
        })
        .unwrap();
        cx.run_until_parked();
    };
    let page = cx.update(|cx| workspace.read(cx).settings_page());

    open(cx, SettingsSection::Data);
    assert_eq!(
        cx.update(|cx| page.read(cx).section(cx)),
        SettingsSection::Data
    );
    assert!(shown(cx, handle, "database-path"));
    assert!(!shown(cx, handle, "font-preview"));

    // The font size buttons save, and the preview is there to judge it.
    open(cx, SettingsSection::Appearance);
    assert!(shown(cx, handle, "font-preview"));
    let theme_size = cx.update(|cx| f32::from(cx.theme().mono_font_size).round() as u16);
    cx.update_window(handle, |_, window, cx| window.click("font-larger", cx))
        .unwrap();
    cx.run_until_parked();
    let font_size = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            SettingsModel::global(cx)
                .read(cx)
                .settings()
                .terminal
                .font_size
        })
    };
    assert_eq!(font_size(cx), Some(theme_size + 1));

    // A change made elsewhere (another window, a reset) shows in the
    // controls that keep their own state.
    cx.update_window(handle, |_, window, cx| {
        SettingsModel::global(cx).update(cx, |model, cx| {
            model
                .update(
                    |s| {
                        s.terminal.scrollback = 50_000;
                        s.terminal.font_family = Some("Fira Code".into());
                    },
                    window,
                    cx,
                )
                .detach()
        })
    })
    .unwrap();
    cx.run_until_parked();
    let (lines, family) = cx.update(|cx| page.read(cx).shown_values(cx));
    assert_eq!(lines.as_deref(), Some("50,000 lines"));
    assert_eq!(family.as_ref(), "Fira Code");
}

#[gpui_kit::test]
async fn a_fleet_panel_tracks_each_hosts_run_until_a_new_thread(cx: &mut TestAppContext) {
    use termon_agent::{AgentEvent, HostRun};
    let (handle, _workspace) = open_workspace(cx).await;
    let panel = cx
        .update_window(handle, |_, window, cx| {
            let scope = cx.new(|cx| gpui_kit::component::input::InputState::new(window, cx));
            cx.new(|cx| crate::agent::AgentPanel::fleet(scope, window, cx))
        })
        .unwrap();
    let fleet = |host: &str, run: HostRun| AgentEvent::Fleet {
        host: host.into(),
        name: format!("{host}-name"),
        run,
    };
    cx.update(|cx| {
        panel.update(cx, |panel, cx| {
            panel.apply_for_test(fleet("a", HostRun::Running), cx);
            panel.apply_for_test(fleet("b", HostRun::Running), cx);
            // A later state for a host replaces its entry, in place.
            panel.apply_for_test(fleet("a", HostRun::Done { ok: true }), cx);
            panel.apply_for_test(fleet("b", HostRun::Failed("needs sign-in".into())), cx);
        })
    });
    let runs = cx.update(|cx| panel.read(cx).host_runs().to_vec());
    assert_eq!(
        runs,
        vec![
            ("a".into(), "a-name".into(), HostRun::Done { ok: true }),
            (
                "b".into(),
                "b-name".into(),
                HostRun::Failed("needs sign-in".into())
            ),
        ]
    );
    assert!(!cx.update(|cx| panel.read(cx).is_busy()));

    cx.update_window(handle, |_, window, cx| {
        panel.update(cx, |panel, cx| panel.new_thread_for_test(window, cx))
    })
    .unwrap();
    assert!(cx.update(|cx| panel.read(cx).host_runs().is_empty()));
}

#[gpui_kit::test]
async fn a_fleet_command_shows_its_output_in_its_card(cx: &mut TestAppContext) {
    use termon_agent::{Action, AgentEvent, AuditEntry, Decision, Outcome};
    let (handle, workspace) = open_workspace(cx).await;
    use_scripted_agent(cx, handle);
    let page = show_fleet(cx, handle, &workspace);
    let panel = cx.update(|cx| page.read(cx).panel().clone());
    let action = Action::RunOn {
        host: "web-1".into(),
        command: "systemctl restart nginx".into(),
    };
    // In the order the adapter sends them: the call, then its question.
    cx.update(|cx| {
        panel.update(cx, |panel, cx| {
            panel.apply_for_test(
                AgentEvent::ToolStarted {
                    id: "t1".into(),
                    title: "mcp__termon__fleet_run".into(),
                },
                cx,
            );
            panel.ask_for_test(action.clone(), cx);
        })
    });
    // The card is drawn, so the keyboard may answer it.
    render(cx, handle);
    cx.update(|cx| {
        panel.update(cx, |panel, cx| {
            panel.answer_first_for_test(Decision::Allow, cx)
        })
    });
    cx.update(|cx| {
        panel.update(cx, |panel, cx| {
            panel.apply_for_test(
                AgentEvent::Audit(AuditEntry {
                    action: action.summary(),
                    tool: "fleet_run",
                    outcome: Outcome::Ran { ok: true },
                    output: Some("exit status 0\n".into()),
                }),
                cx,
            );
            panel.apply_for_test(
                AgentEvent::ToolFinished {
                    id: "t1".into(),
                    ok: true,
                },
                cx,
            );
        })
    });
    // One card, holding the output and its call's check; no row of its own.
    assert_eq!(
        cx.update(|cx| panel.read(cx).outputs()),
        vec!["exit status 0".to_owned()]
    );
    assert_eq!(
        cx.update(|cx| panel.read(cx).shown_rows()),
        vec![
            "Allow: run `systemctl restart nginx` on web-1 (tool done: mcp__termon__fleet_run)"
                .to_owned()
        ]
    );
}

/// The fleet page's thread, as `agent_transcript` lines.
fn fleet_transcript(page: &Entity<crate::fleet::FleetPage>, cx: &App) -> String {
    page.read(cx).panel().read(cx).transcript().join("\n")
}

#[gpui_kit::test]
async fn the_fleet_page_checks_every_host_in_scope_and_stop_all_ends_it(cx: &mut TestAppContext) {
    use termon_agent::HostRun;
    use termon_ssh::testing::{MethodKind, PASSWORD, TestServer, USER};

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let server = runtime.block_on(TestServer::start(&[MethodKind::Password], None));
    let (handle, workspace) = open_workspace(cx).await;
    let seen = use_scripted_agent(cx, handle);
    // Two hosts tagged web and one db host on the same test server; the
    // server's key isn't trusted.
    let mut ids = Vec::new();
    for (name, tags) in [("web-01", "web"), ("web-02", "web"), ("db-01", "db")] {
        let draft = termon_hosts::HostDraft {
            name: name.into(),
            hostname: "127.0.0.1".into(),
            port: server.port.to_string(),
            username: USER.into(),
            tags: tags.into(),
            ..Default::default()
        };
        let host = cx
            .update(|cx| {
                HostStore::global(cx).update(cx, |store, cx| {
                    store.create(
                        draft,
                        termon_core::PasswordChange::Set(termon_core::Secret::new(PASSWORD)),
                        cx,
                    )
                })
            })
            .await
            .unwrap();
        ids.push(host.id);
    }
    settle(cx, |cx| HostStore::global(cx).read(cx).hosts().len() == 3);

    // Open the Fleet page and set the scope: the grid shows the hosts in it.
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_action(Box::new(crate::actions::ShowFleet), cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(
        cx.update(|cx| workspace.read(cx).destination()),
        crate::shell::Destination::Fleet
    );
    let page = cx.update(|cx| workspace.read(cx).fleet_page().clone());
    cx.update_window(handle, |_, window, cx| {
        page.update(cx, |page, cx| page.set_scope("tag:web", window, cx))
    })
    .unwrap();
    render(cx, handle);
    let card = |id: &termon_hosts::HostId| format!("fleet-host-{id}");
    assert!(exists(cx, handle, card(&ids[0])));
    assert!(exists(cx, handle, card(&ids[1])));
    assert!(!exists(cx, handle, card(&ids[2])));
    // A scope that doesn't parse says why.
    cx.update_window(handle, |_, window, cx| {
        page.update(cx, |page, cx| page.set_scope("tag:", window, cx))
    })
    .unwrap();
    render(cx, handle);
    assert!(exists(cx, handle, "fleet-scope-error".into()));
    assert!(!exists(cx, handle, card(&ids[0])));

    // Ask: every host in scope is checked, and fails to sign in quietly.
    cx.update_window(handle, |_, window, cx| {
        page.update(cx, |page, cx| {
            page.set_scope("tag:web", window, cx);
            page.ask("fleet all uptime", window, cx);
        })
    })
    .unwrap();
    settle(cx, |cx| {
        let runs = page.read(cx).host_runs(cx);
        runs.len() == 2 && runs.iter().all(|(_, _, r)| matches!(r, HostRun::Failed(_)))
    });
    let runs = cx.update(|cx| page.read(cx).host_runs(cx));
    assert!(
        runs.iter()
            .all(|(_, _, r)| matches!(r, HostRun::Failed(why) if why.contains("needs sign-in"))),
        "{runs:?}"
    );
    render(cx, handle);

    // The thread was opened with the fleet playbook and the scope.
    let session = seen.sessions().last().cloned().unwrap();
    let prompt = session["_meta"]["systemPrompt"]["append"].as_str().unwrap();
    assert!(prompt.contains("fleet_hosts") && prompt.contains("- Scope: tag:web"));

    // A change on several hosts is refused by Termon, not run.
    settle(cx, |cx| !page.read(cx).busy(cx));
    cx.update_window(handle, |_, window, cx| {
        page.update(cx, |page, cx| {
            page.ask("fleet tag:web systemctl restart nginx", window, cx)
        })
    })
    .unwrap();
    settle(cx, |cx| fleet_transcript(&page, cx).contains("one host"));
    assert!(
        !server.seen().commands.iter().any(|c| c.contains("restart")),
        "{:?}",
        server.seen().commands
    );

    // Stop all, from its keys wherever focus is, ends a waiting turn.
    settle(cx, |cx| !page.read(cx).busy(cx));
    cx.update_window(handle, |_, window, cx| {
        page.update(cx, |page, cx| page.ask("wait", window, cx))
    })
    .unwrap();
    settle(cx, |cx| {
        page.read(cx).busy(cx) && fleet_transcript(&page, cx).contains("Working…")
    });
    cx.update_window(handle, |_, window, cx| {
        press_action(window, &crate::actions::StopAll, cx)
    })
    .unwrap();
    settle(cx, |cx| !page.read(cx).busy(cx));
    drop(runtime);
}

#[gpui_kit::test]
async fn tag_levels_and_autonomous_hosts_are_set_in_settings(cx: &mut TestAppContext) {
    use crate::settings::SettingsSection;
    use gpui_kit::test::TestQueryExt as _;
    let (handle, workspace) = open_workspace(cx).await;
    let draft = termon_hosts::HostDraft {
        hostname: "web1.example.com".into(),
        tags: "Web, db".into(),
        ..Default::default()
    };
    cx.update(|cx| {
        HostStore::global(cx).update(cx, |store, cx| {
            store.create(draft, termon_core::PasswordChange::Keep, cx)
        })
    })
    .detach();
    settle(cx, |cx| HostStore::global(cx).read(cx).hosts().len() == 1);

    set_agent(cx, handle, |s| {
        s.agent
            .set_tag_access("web", termon_settings::HostAccess::Autonomous);
    });
    let levels = cx.update(|cx| {
        termon_core::fleet_levels(&SettingsModel::global(cx).read(cx).settings().agent)
    });
    assert_eq!(
        levels.tags.get("web"),
        Some(&termon_agent::Level::Autonomous)
    );

    cx.update_window(handle, |_, window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.open_settings(SettingsSection::Agent, window, cx)
        })
    })
    .unwrap();
    cx.run_until_parked();
    // The tag table sits below the fold.
    for _ in 0..8 {
        render(cx, handle);
        scroll_at(cx, handle, 700., 200., -600.);
    }
    assert!(shown(cx, handle, "agent-tag-web-level"));
    assert!(shown(cx, handle, "agent-tag-db-level"));

    click(cx, handle, "agent-tag-web-level");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let item = window.find_by_label("Read-only");
        click_point(window, item.bounds().center(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    let agent = |cx: &mut TestAppContext| {
        cx.update(|cx| SettingsModel::global(cx).read(cx).settings().agent.clone())
    };
    assert_eq!(
        agent(cx).tag_access("web"),
        termon_settings::HostAccess::ReadOnly
    );

    // "Never run": one pattern per line, trimmed, saved when the box loses focus.
    // (Test windows are never active, so focus events are sent by hand.)
    assert!(shown(cx, handle, "agent-fleet-forbidden"));
    let page = cx.update(|cx| workspace.read(cx).settings_page());
    let forbidden = cx.update(|cx| page.read(cx).forbidden_input(cx));
    cx.update_window(handle, |_, window, cx| {
        forbidden.update(cx, |input, cx| {
            input.set_value("helm uninstall\n\n  rm -rf /data  ", window, cx);
        });
    })
    .unwrap();
    assert!(
        agent(cx).fleet_forbidden.is_empty(),
        "typing alone doesn't save"
    );
    cx.update(|cx| {
        forbidden.update(cx, |_, cx| {
            cx.emit(gpui_kit::component::input::InputEvent::Blur)
        })
    });
    cx.run_until_parked();
    assert_eq!(
        agent(cx).fleet_forbidden,
        vec!["helm uninstall".to_owned(), "rm -rf /data".to_owned()]
    );
}

/// Opens the Fleet page as the user finds it, and returns it.
fn open_fleet_page(
    cx: &mut TestAppContext,
    handle: AnyWindowHandle,
    workspace: &Entity<Workspace>,
) -> Entity<crate::fleet::FleetPage> {
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_action(Box::new(crate::actions::ShowFleet), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| workspace.read(cx).fleet_page().clone())
}

/// Opens the Fleet page with every host in scope, and returns it.
fn show_fleet(
    cx: &mut TestAppContext,
    handle: AnyWindowHandle,
    workspace: &Entity<Workspace>,
) -> Entity<crate::fleet::FleetPage> {
    let page = open_fleet_page(cx, handle, workspace);
    fleet_do(cx, handle, &page, |page, window, cx| {
        page.set_scope("all", window, cx)
    });
    page
}

fn fleet_do(
    cx: &mut TestAppContext,
    handle: AnyWindowHandle,
    page: &Entity<crate::fleet::FleetPage>,
    f: impl FnOnce(
        &mut crate::fleet::FleetPage,
        &mut gpui_kit::Window,
        &mut gpui_kit::Context<crate::fleet::FleetPage>,
    ),
) {
    cx.update_window(handle, |_, window, cx| {
        page.update(cx, |page, cx| f(page, window, cx))
    })
    .unwrap();
}

/// The scope the last agent session was opened with.
fn last_session_prompt(seen: &termon_agent::testing::Seen) -> String {
    let session = seen.sessions().last().cloned().unwrap();
    session["_meta"]["systemPrompt"]["append"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn press_stop_all(cx: &mut TestAppContext, handle: AnyWindowHandle) {
    cx.update_window(handle, |_, window, cx| {
        press_action(window, &crate::actions::StopAll, cx)
    })
    .unwrap();
}

#[gpui_kit::test]
async fn a_picked_model_and_effort_carry_to_the_next_thread(cx: &mut TestAppContext) {
    use gpui_kit::test::TestQueryExt as _;

    let (handle, workspace) = open_workspace(cx).await;
    let seen = use_scripted_agent(cx, handle);
    let page = show_fleet(cx, handle, &workspace);
    let panel = cx.update(|cx| page.read(cx).panel().clone());
    let currents = |cx: &App| {
        let mut options = panel.read(cx).header_state().1;
        options.sort();
        options
    };
    let want = |model: &str, effort: &str| {
        vec![
            ("effort".to_owned(), effort.to_owned()),
            ("model".to_owned(), model.to_owned()),
        ]
    };
    let pick = |cx: &mut TestAppContext, menu: &str, label: &str| {
        click(cx, handle, menu);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let item = window.find_by_label(label);
            click_point(window, item.bounds().center(), cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    // A warm session shows the adapter's defaults.
    cx.update_window(handle, |_, window, cx| {
        panel.update(cx, |panel, cx| panel.new_thread_for_test(window, cx))
    })
    .unwrap();
    settle(cx, |cx| currents(cx) == want("opus", "high"));

    pick(cx, "agent-option-model", "Sonnet");
    settle(cx, |cx| currents(cx) == want("sonnet", "high"));
    pick(cx, "agent-option-effort", "Low");
    settle(cx, |cx| currents(cx) == want("sonnet", "low"));
    let saved = cx.update(|cx| {
        let agent = SettingsModel::global(cx).read(cx).settings().agent.clone();
        let claude = agent.choices_for(termon_settings::AgentProvider::Claude);
        (claude.model, claude.effort)
    });
    assert_eq!(saved, (Some("sonnet".into()), Some("low".into())));
    // The menus are kept too, to show before the next start's session opens.
    let kept = cx.update(|cx| {
        SettingsModel::global(cx)
            .read(cx)
            .settings()
            .agent
            .choices_for(termon_settings::AgentProvider::Claude)
            .last_options
    });
    assert_eq!(kept.model.map(|m| m.choices.len()), Some(2));
    assert_eq!(kept.effort.map(|e| e.choices.len()), Some(3));

    // A new thread's session starts at the defaults and takes the choice.
    let opened = seen.sessions().len();
    cx.update_window(handle, |_, window, cx| {
        panel.update(cx, |panel, cx| panel.new_thread_for_test(window, cx))
    })
    .unwrap();
    settle(cx, |cx| {
        seen.sessions().len() > opened && currents(cx) == want("sonnet", "low")
    });
    // And it keeps it: nothing changes it back.
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| currents(cx)), want("sonnet", "low"));
}

#[gpui_kit::test]
async fn fleet_bypass_is_for_one_thread(cx: &mut TestAppContext) {
    use gpui_kit::test::TestQueryExt as _;

    let (handle, workspace) = open_workspace(cx).await;
    let seen = use_scripted_agent(cx, handle);
    let page = show_fleet(cx, handle, &workspace);
    let panel = cx.update(|cx| page.read(cx).panel().clone());
    // The fleet has its own switch, not the tab agent's mode menu.
    assert!(exists(cx, handle, "agent-bypass".into()));
    assert!(!exists(cx, handle, "agent-mode".into()));
    let bypass = |cx: &mut TestAppContext| cx.update(|cx| panel.read(cx).fleet_bypass());
    let press = |cx: &mut TestAppContext, label: &str| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let button = window.find_by_label(label);
            click_point(window, button.bounds().center(), cx);
        })
        .unwrap();
        cx.run_until_parked();
    };

    // Turning it on asks first; Cancel leaves it off.
    click(cx, handle, "agent-bypass");
    press(cx, "Cancel");
    assert!(!bypass(cx));
    click(cx, handle, "agent-bypass");
    press(cx, "Turn on");
    assert!(bypass(cx));
    assert!(cx.update(|cx| fleet_transcript(&page, cx)).contains(
        "Bypass permissions is on: hosts at Ask run commands, read files and start \
                 plans without asking, until this session ends."
    ));

    // A session opened while it's on is lifted at once.
    fleet_do(cx, handle, &page, |page, window, cx| {
        page.ask("hello", window, cx)
    });
    settle(cx, |cx| {
        !seen.sessions().is_empty() && !page.read(cx).busy(cx)
    });
    let servers = cx.update(|cx| panel.read(cx).fleet_servers_for_test().expect("a session"));
    assert!(servers.bypass());

    // A scope change ends the session: the next one isn't lifted.
    fleet_do(cx, handle, &page, |page, window, cx| {
        page.set_scope("tag:web", window, cx)
    });
    cx.run_until_parked();
    assert!(!bypass(cx), "a new session starts without Bypass");
    assert!(!servers.bypass());
    assert!(
        cx.update(|cx| fleet_transcript(&page, cx))
            .contains("Bypass permissions is off: the session ended.")
    );
    fleet_do(cx, handle, &page, |page, window, cx| {
        page.set_scope("all", window, cx)
    });
    cx.update(|cx| panel.update(cx, |panel, cx| panel.set_fleet_bypass_for_test(true, cx)));
    fleet_do(cx, handle, &page, |page, window, cx| {
        page.ask("again", window, cx)
    });
    settle(cx, |cx| !page.read(cx).busy(cx));
    let servers = cx.update(|cx| panel.read(cx).fleet_servers_for_test().expect("a session"));
    assert!(servers.bypass());

    // New thread turns it off, and the next session isn't lifted.
    cx.update_window(handle, |_, window, cx| {
        panel.update(cx, |panel, cx| panel.new_thread_for_test(window, cx))
    })
    .unwrap();
    assert!(!bypass(cx));
    assert!(!servers.bypass(), "the old backend is turned off too");
    settle(cx, |cx| panel.read(cx).fleet_servers_for_test().is_some());
    let fresh = cx.update(|cx| panel.read(cx).fleet_servers_for_test().unwrap());
    assert!(!fresh.bypass());

    // Turning it off doesn't ask.
    cx.update(|cx| panel.update(cx, |panel, cx| panel.set_fleet_bypass_for_test(true, cx)));
    assert!(fresh.bypass());
    click(cx, handle, "agent-bypass");
    assert!(!bypass(cx));
    assert!(!fresh.bypass());
    assert!(
        cx.update(|cx| fleet_transcript(&page, cx))
            .contains("Bypass permissions is off")
    );
}

#[gpui_kit::test]
async fn a_fleet_threads_scope_is_fixed_when_it_opens(cx: &mut TestAppContext) {
    let (handle, workspace) = open_workspace(cx).await;
    let seen = use_scripted_agent(cx, handle);
    let page = show_fleet(cx, handle, &workspace);
    let panel = cx.update(|cx| page.read(cx).panel().clone());

    // New thread warms a session with the box's scope.
    fleet_do(cx, handle, &page, |page, window, cx| {
        page.set_scope("tag:web", window, cx)
    });
    cx.update_window(handle, |_, window, cx| {
        panel.update(cx, |panel, cx| panel.new_thread_for_test(window, cx))
    })
    .unwrap();
    settle(cx, |cx| {
        page.read(cx).grid_scope(cx) == "Thread scope: tag:web" && !seen.sessions().is_empty()
    });
    assert!(last_session_prompt(&seen).contains("- Scope: tag:web\n"));

    // Changing the scope of an empty thread drops the warm session quietly;
    // the next message opens one with the new scope.
    let opened = seen.sessions().len();
    fleet_do(cx, handle, &page, |page, window, cx| {
        page.set_scope("tag:db", window, cx)
    });
    cx.run_until_parked();
    assert_eq!(
        cx.update(|cx| page.read(cx).grid_scope(cx)),
        "Scope: tag:db"
    );
    fleet_do(cx, handle, &page, |page, window, cx| {
        page.ask("hello", window, cx)
    });
    settle(cx, |cx| {
        seen.sessions().len() > opened && !page.read(cx).busy(cx)
    });
    assert!(last_session_prompt(&seen).contains("- Scope: tag:db\n"));
    assert!(
        !cx.update(|cx| fleet_transcript(&page, cx))
            .contains("Scope changed")
    );

    // Mid-thread: a notice, and the next message starts a thread with it.
    let opened = seen.sessions().len();
    fleet_do(cx, handle, &page, |page, window, cx| {
        page.set_scope("all", window, cx)
    });
    settle(cx, |cx| {
        fleet_transcript(&page, cx)
            .contains("Scope changed to all: your next message starts a new thread with it.")
    });
    fleet_do(cx, handle, &page, |page, window, cx| {
        page.ask("again", window, cx)
    });
    settle(cx, |cx| {
        seen.sessions().len() > opened && !page.read(cx).busy(cx)
    });
    assert!(last_session_prompt(&seen).contains("- Scope: all\n"));

    // While a turn runs, the thread keeps its scope.
    fleet_do(cx, handle, &page, |page, window, cx| {
        page.ask("wait", window, cx)
    });
    settle(cx, |cx| page.read(cx).busy(cx));
    fleet_do(cx, handle, &page, |page, window, cx| {
        page.set_scope("tag:other", window, cx)
    });
    cx.run_until_parked();
    assert_eq!(
        cx.update(|cx| page.read(cx).grid_scope(cx)),
        "Thread scope: All hosts"
    );
    press_stop_all(cx, handle);
    settle(cx, |cx| !page.read(cx).busy(cx));
}

#[gpui_kit::test]
async fn the_fleet_starts_with_no_hosts_in_scope(cx: &mut TestAppContext) {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let server = runtime.block_on(termon_ssh::testing::TestServer::start(
        &[termon_ssh::testing::MethodKind::Password],
        None,
    ));
    let (handle, workspace) = open_workspace(cx).await;
    let seen = use_scripted_agent(cx, handle);
    let host = add_fleet_host(cx, &server, "web-01").await;
    let page = open_fleet_page(cx, handle, &workspace);
    render(cx, handle);
    assert!(exists(cx, handle, "fleet-scope-empty".into()));
    assert!(!exists(cx, handle, format!("fleet-host-{}", host.id)));
    assert!(exists(cx, handle, "agent-needs-scope".into()));

    // Nothing opens and nothing is sent until hosts are chosen.
    fleet_do(cx, handle, &page, |page, window, cx| {
        page.ask("hi", window, cx)
    });
    cx.run_until_parked();
    assert!(seen.sessions().is_empty());
    assert!(!cx.update(|cx| fleet_transcript(&page, cx)).contains("hi"));
    assert!(!cx.update(|cx| page.read(cx).panel().read(cx).can_check_all(cx)));

    // Choosing hosts lets the message go.
    fleet_do(cx, handle, &page, |page, window, cx| {
        page.set_scope("all", window, cx)
    });
    render(cx, handle);
    assert!(!exists(cx, handle, "agent-needs-scope".into()));
    assert!(exists(cx, handle, format!("fleet-host-{}", host.id)));
    drop(runtime);
}

#[gpui_kit::test]
async fn only_an_empty_scope_blocks_sending(cx: &mut TestAppContext) {
    let (handle, workspace) = open_workspace(cx).await;
    let _seen = use_scripted_agent(cx, handle);
    let page = open_fleet_page(cx, handle, &workspace);
    fleet_do(cx, handle, &page, |page, window, cx| {
        page.set_scope("tag:nothing-here", window, cx)
    });
    render(cx, handle);
    assert!(exists(cx, handle, "fleet-no-hosts".into()));
    assert!(!exists(cx, handle, "fleet-scope-empty".into()));
    assert!(!exists(cx, handle, "agent-needs-scope".into()));
    // A blank scope is no scope, not all.
    fleet_do(cx, handle, &page, |page, window, cx| {
        page.set_scope("  ", window, cx)
    });
    render(cx, handle);
    assert!(exists(cx, handle, "fleet-scope-empty".into()));
    assert!(exists(cx, handle, "agent-needs-scope".into()));
}

/// Hosts a and b in group Prod, c in Staging, d tagged web with no group.
fn scoped_fleet(cx: &mut TestAppContext) -> Vec<termon_hosts::Host> {
    let prod = create_group(cx, "Prod");
    let staging = create_group(cx, "Staging");
    [
        ("a", Some(prod.id), ""),
        ("b", Some(prod.id), ""),
        ("c", Some(staging.id), ""),
        ("d", None, "web"),
    ]
    .into_iter()
    .map(|(name, group, tags)| {
        create_host(
            cx,
            termon_hosts::HostDraft {
                name: name.into(),
                hostname: format!("{name}.example.com"),
                group_id: group,
                tags: tags.into(),
                ..Default::default()
            },
        )
    })
    .collect()
}

fn press_key(cx: &mut TestAppContext, handle: AnyWindowHandle, key: &'static str) {
    cx.dispatch_keystroke(handle, gpui_kit::Keystroke::parse(key).unwrap());
    cx.run_until_parked();
}

fn cards_shown(
    cx: &mut TestAppContext,
    handle: AnyWindowHandle,
    hosts: &[termon_hosts::Host],
) -> Vec<String> {
    hosts
        .iter()
        .filter(|host| exists(cx, handle, format!("fleet-host-{}", host.id)))
        .map(|host| host.name.clone())
        .collect()
}

#[gpui_kit::test]
async fn ticking_a_group_fills_the_grid(cx: &mut TestAppContext) {
    let (handle, workspace) = open_workspace(cx).await;
    let hosts = scoped_fleet(cx);
    let page = open_fleet_page(cx, handle, &workspace);
    assert_eq!(
        cx.update(|cx| page.read(cx).scope_button_label(cx)),
        "Choose hosts"
    );
    click(cx, handle, "fleet-scope-button");
    // Every section lists what there is; empty tags aren't offered.
    assert!(exists(cx, handle, "fleet-scope-item-group:Prod".into()));
    assert!(exists(cx, handle, "fleet-scope-item-tag:web".into()));
    assert!(exists(cx, handle, "fleet-scope-item-host:c".into()));
    assert!(exists(cx, handle, "fleet-scope-all".into()));

    click(cx, handle, "fleet-scope-item-group:Prod");
    assert_eq!(cards_shown(cx, handle, &hosts), ["a", "b"]);
    assert_eq!(
        cx.update(|cx| page.read(cx).scope_button_label(cx)),
        "Scope: Prod · 2 hosts"
    );
    click(cx, handle, "fleet-scope-item-host:d");
    assert_eq!(cards_shown(cx, handle, &hosts), ["a", "b", "d"]);

    // All hosts clears the rest, and ticking anything clears it.
    click(cx, handle, "fleet-scope-all");
    assert_eq!(cards_shown(cx, handle, &hosts), ["a", "b", "c", "d"]);
    assert_eq!(
        cx.update(|cx| page.read(cx).scope_button_label(cx)),
        "Scope: All hosts · 4 hosts"
    );
    click(cx, handle, "fleet-scope-item-tag:web");
    assert_eq!(cards_shown(cx, handle, &hosts), ["d"]);
}

#[gpui_kit::test]
async fn the_scope_menu_works_from_the_keyboard_and_search(cx: &mut TestAppContext) {
    let (handle, workspace) = open_workspace(cx).await;
    let hosts = scoped_fleet(cx);
    let _page = open_fleet_page(cx, handle, &workspace);
    click(cx, handle, "fleet-scope-button");
    // The first row is Prod; Space ticks it, Down then Space ticks Staging.
    press_key(cx, handle, "space");
    press_key(cx, handle, "down");
    press_key(cx, handle, "space");
    assert_eq!(cards_shown(cx, handle, &hosts), ["a", "b", "c"]);
    // Search narrows the rows.
    cx.update_window(handle, |_, window, cx| {
        _page.update(cx, |page, cx| {
            page.search_scope_for_test("stag", window, cx)
        })
    })
    .unwrap();
    render(cx, handle);
    assert!(exists(cx, handle, "fleet-scope-item-group:Staging".into()));
    assert!(!exists(cx, handle, "fleet-scope-item-group:Prod".into()));
    press_key(cx, handle, "escape");
    assert!(!exists(cx, handle, "fleet-scope-all".into()));
}

#[gpui_kit::test]
async fn the_scope_choice_is_saved_as_it_is_ticked(cx: &mut TestAppContext) {
    let (handle, workspace) = open_workspace(cx).await;
    let _hosts = scoped_fleet(cx);
    let _page = open_fleet_page(cx, handle, &workspace);
    click(cx, handle, "fleet-scope-button");
    click(cx, handle, "fleet-scope-item-group:Prod");
    let saved = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            SettingsModel::global(cx)
                .read(cx)
                .settings()
                .agent
                .fleet_scope
                .clone()
        })
    };
    // Saved at once, with the menu still open (quitting then keeps it).
    assert!(exists(cx, handle, "fleet-scope-menu".into()));
    assert_eq!(saved(cx), "group:Prod");
    click(cx, handle, "fleet-scope-item-group:Staging");
    assert_eq!(saved(cx), "group:Prod, group:Staging");
    click(cx, handle, "fleet-scope-item-group:Staging");
    press_key(cx, handle, "escape");
    assert_eq!(saved(cx), "group:Prod");
    // A new Fleet page starts with it.
    let fresh = cx
        .update_window(handle, |_, window, cx| {
            cx.new(|cx| crate::fleet::FleetPage::new(window, cx))
        })
        .unwrap();
    assert_eq!(
        cx.update(|cx| fresh.read(cx).scope_button_label(cx)),
        "Scope: Prod · 2 hosts"
    );
}

#[gpui_kit::test]
async fn the_grid_names_what_the_scope_ticks(cx: &mut TestAppContext) {
    let (handle, workspace) = open_workspace(cx).await;
    let hosts = scoped_fleet(cx);
    let prod = hosts[0].group_id.unwrap();
    let page = open_fleet_page(cx, handle, &workspace);
    fleet_do(cx, handle, &page, |page, window, cx| {
        page.set_scope(&format!("group:{prod}, host:{}", hosts[3].id), window, cx)
    });
    assert_eq!(
        cx.update(|cx| page.read(cx).grid_scope(cx)),
        "Scope: Prod, d"
    );
    fleet_do(cx, handle, &page, |page, window, cx| {
        page.set_scope("all", window, cx)
    });
    assert_eq!(
        cx.update(|cx| page.read(cx).grid_scope(cx)),
        "Scope: All hosts"
    );
}

#[gpui_kit::test]
async fn a_renamed_group_shows_as_missing(cx: &mut TestAppContext) {
    let (handle, workspace) = open_workspace(cx).await;
    let hosts = scoped_fleet(cx);
    let page = open_fleet_page(cx, handle, &workspace);
    fleet_do(cx, handle, &page, |page, window, cx| {
        page.set_scope("group:Old, group:Prod", window, cx)
    });
    click(cx, handle, "fleet-scope-button");
    assert!(exists(cx, handle, "fleet-scope-missing-group:Old".into()));
    assert_eq!(cards_shown(cx, handle, &hosts), ["a", "b"]);
    click(cx, handle, "fleet-scope-item-group:Old");
    assert_eq!(cx.update(|cx| page.read(cx).scope_text(cx)), "group:Prod");
    assert!(!exists(cx, handle, "fleet-scope-missing-group:Old".into()));
}

#[gpui_kit::test]
async fn fleet_levels_apply_to_an_open_thread(cx: &mut TestAppContext) {
    use termon_ssh::testing::{MethodKind, PASSWORD, TestServer, USER};

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let server = runtime.block_on(TestServer::start(&[MethodKind::Password], None));
    let (handle, workspace) = open_workspace(cx).await;
    let seen = use_scripted_agent(cx, handle);
    let draft = termon_hosts::HostDraft {
        name: "web-01".into(),
        hostname: "127.0.0.1".into(),
        port: server.port.to_string(),
        username: USER.into(),
        ..Default::default()
    };
    let host = cx
        .update(|cx| {
            HostStore::global(cx).update(cx, |store, cx| {
                store.create(
                    draft,
                    termon_core::PasswordChange::Set(termon_core::Secret::new(PASSWORD)),
                    cx,
                )
            })
        })
        .await
        .unwrap();
    let page = show_fleet(cx, handle, &workspace);
    fleet_do(cx, handle, &page, |page, window, cx| {
        page.ask("hosts all", window, cx)
    });
    settle(cx, |cx| {
        !page.read(cx).busy(cx) && fleet_transcript(&page, cx).contains("web-01")
    });
    let opened = seen.sessions().len();

    // Off in Settings: the open thread can't reach it any more.
    let id = host.id.to_string();
    set_agent(cx, handle, move |s| {
        s.agent.set_access(&id, termon_settings::HostAccess::Off)
    });
    cx.run_until_parked();
    fleet_do(cx, handle, &page, |page, window, cx| {
        page.ask("fleet web-01 uptime", window, cx)
    });
    settle(cx, |cx| {
        !page.read(cx).busy(cx) && fleet_transcript(&page, cx).contains("agent is off")
    });
    assert_eq!(seen.sessions().len(), opened, "the same thread");
    assert!(cx.update(|cx| page.read(cx).host_runs(cx)).is_empty());
    assert!(
        !server.seen().commands.iter().any(|c| c.contains("uptime")),
        "{:?}",
        server.seen().commands
    );
    drop(runtime);
}

#[gpui_kit::test]
async fn stop_all_kills_a_running_fleet_command(cx: &mut TestAppContext) {
    use termon_agent::HostRun;

    // A host whose key the tab trusted; the agent may act on it alone.
    let (_runtime, server, handle, workspace) = live_session(cx).await;
    use_scripted_agent(cx, handle);
    let id = cx.update(|cx| HostStore::global(cx).read(cx).hosts()[0].id);
    let key = id.to_string();
    set_agent(cx, handle, move |s| {
        s.agent
            .set_access(&key, termon_settings::HostAccess::Autonomous)
    });
    let page = show_fleet(cx, handle, &workspace);
    fleet_do(cx, handle, &page, |page, window, cx| {
        page.ask("fleet Box hang", window, cx)
    });
    settle(cx, |cx| {
        page.read(cx)
            .host_runs(cx)
            .iter()
            .any(|(_, _, run)| *run == HostRun::Running)
            && server.seen().commands.iter().any(|c| c == "hang")
    });

    let pressed = std::time::Instant::now();
    press_stop_all(cx, handle);
    settle(cx, |_| server.seen().closed.iter().any(|c| c == "hang"));
    assert!(
        pressed.elapsed() < Duration::from_secs(2),
        "{:?}",
        pressed.elapsed()
    );
    settle(cx, |cx| {
        page.read(cx)
            .host_runs(cx)
            .iter()
            .any(|(_, _, run)| matches!(run, HostRun::Failed(why) if why.contains("interrupted")))
            && !page.read(cx).busy(cx)
    });
    render(cx, handle);
    assert!(exists(cx, handle, format!("fleet-host-{id}")));
}

#[gpui_kit::test]
async fn fleet_cards_name_the_host_and_offer_no_prompt(cx: &mut TestAppContext) {
    let (handle, workspace) = open_workspace(cx).await;
    use_scripted_agent(cx, handle);
    let page = show_fleet(cx, handle, &workspace);
    let panel = cx.update(|cx| page.read(cx).panel().clone());
    cx.update(|cx| {
        panel.update(cx, |panel, cx| {
            panel.apply_for_test(
                termon_agent::AgentEvent::Suggested {
                    command: "uptime".into(),
                },
                cx,
            );
            panel.ask_for_test(
                termon_agent::Action::RunOn {
                    host: "web-01".into(),
                    command: "systemctl restart nginx".into(),
                },
                cx,
            );
            panel.ask_for_test(
                termon_agent::Action::ReadFile {
                    path: "web-01:/etc/hostname".into(),
                },
                cx,
            );
        })
    });
    render(cx, handle);
    assert_eq!(
        cx.update(|cx| panel.read(cx).open_questions()),
        vec![
            "Run this command on web-01?".to_owned(),
            "Read this file on web-01?".to_owned(),
        ]
    );
    // A suggestion can be saved, but there's no prompt to type it at.
    assert!(exists(cx, handle, "agent-suggestion-save-0".into()));
    assert!(!exists(cx, handle, "agent-suggestion-type-0".into()));
    assert!(exists(cx, handle, "agent-approval-1".into()));
    assert!(exists(cx, handle, "agent-approval-2".into()));
}

async fn add_fleet_host(
    cx: &mut TestAppContext,
    server: &termon_ssh::testing::TestServer,
    name: &str,
) -> termon_hosts::Host {
    use termon_ssh::testing::{PASSWORD, USER};
    let draft = termon_hosts::HostDraft {
        name: name.into(),
        hostname: "127.0.0.1".into(),
        port: server.port.to_string(),
        username: USER.into(),
        ..Default::default()
    };
    let create = cx.update(|cx| {
        HostStore::global(cx).update(cx, |store, cx| {
            store.create(
                draft,
                termon_core::PasswordChange::Set(termon_core::Secret::new(PASSWORD)),
                cx,
            )
        })
    });
    create.await.unwrap()
}

fn focus_fleet_panel(
    cx: &mut TestAppContext,
    handle: AnyWindowHandle,
    page: &Entity<crate::fleet::FleetPage>,
) {
    use gpui_kit::Focusable as _;
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let focus = page.read(cx).panel().read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    })
    .unwrap();
}

#[gpui_kit::test]
async fn escape_in_the_fleet_panel_ends_its_commands_and_it_has_no_mode_menu(
    cx: &mut TestAppContext,
) {
    use termon_agent::HostRun;

    let (_runtime, server, handle, workspace) = live_session(cx).await;
    use_scripted_agent(cx, handle);
    let key = cx.update(|cx| HostStore::global(cx).read(cx).hosts()[0].id.to_string());
    set_agent(cx, handle, move |s| {
        s.agent
            .set_access(&key, termon_settings::HostAccess::Autonomous)
    });
    let page = show_fleet(cx, handle, &workspace);
    // Its tools ask per host level, not per mode.
    assert!(!exists(cx, handle, "agent-mode".into()));
    fleet_do(cx, handle, &page, |page, window, cx| {
        page.ask("fleet Box hang", window, cx)
    });
    settle(cx, |cx| {
        page.read(cx)
            .host_runs(cx)
            .iter()
            .any(|(_, _, run)| *run == HostRun::Running)
            && server.seen().commands.iter().any(|c| c == "hang")
    });
    focus_fleet_panel(cx, handle, &page);
    cx.update_window(handle, |_, window, cx| window.press("escape", cx))
        .unwrap();
    settle(cx, |_| server.seen().closed.iter().any(|c| c == "hang"));
    settle(cx, |cx| {
        page.read(cx)
            .host_runs(cx)
            .iter()
            .any(|(_, _, run)| matches!(run, HostRun::Failed(why) if why.contains("interrupted")))
    });
}

#[gpui_kit::test]
async fn always_on_a_fleet_read_covers_the_host_for_the_thread(cx: &mut TestAppContext) {
    use termon_ssh::testing::{MethodKind, TestServer};

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let server = runtime.block_on(TestServer::start(&[MethodKind::Password], None));
    let (handle, workspace) = open_workspace(cx).await;
    use_scripted_agent(cx, handle);
    add_fleet_host(cx, &server, "web-01").await;
    let page = show_fleet(cx, handle, &workspace);
    let panel = cx.update(|cx| page.read(cx).panel().clone());
    fleet_do(cx, handle, &page, |page, window, cx| {
        page.ask("fread web-01 /etc/hostname", window, cx)
    });
    settle(cx, |cx| {
        panel.read(cx).open_questions() == ["Read this file on web-01?"]
    });
    focus_fleet_panel(cx, handle, &page);
    cx.update_window(handle, |_, window, cx| {
        press_action(window, &crate::agent::AllowAlways, cx)
    })
    .unwrap();
    settle(cx, |cx| !page.read(cx).busy(cx));

    // Another read there asks nothing.
    fleet_do(cx, handle, &page, |page, window, cx| {
        page.ask("fread web-01 /etc/motd", window, cx)
    });
    settle(cx, |cx| !page.read(cx).busy(cx));
    let transcript = cx.update(|cx| panel.read(cx).transcript());
    let cards: Vec<_> = transcript
        .iter()
        .filter(|line| line.contains("/etc/"))
        .filter(|line| !line.starts_with("you:") && !line.starts_with("tool"))
        .collect();
    assert!(
        cards.len() == 1 && cards[0].starts_with("AllowForSession:"),
        "{transcript:#?}"
    );
    drop(runtime);
}

#[gpui_kit::test]
async fn stop_while_the_fleet_thread_opens_drops_the_message(cx: &mut TestAppContext) {
    let (handle, workspace) = open_workspace(cx).await;
    use_scripted_agent(cx, handle);
    let page = show_fleet(cx, handle, &workspace);
    fleet_do(cx, handle, &page, |page, window, cx| {
        page.ask("hello", window, cx);
        assert!(page.busy(cx), "opening, with the message queued");
        page.stop_all(cx);
    });
    cx.run_until_parked();
    let transcript = cx.update(|cx| fleet_transcript(&page, cx));
    assert!(transcript.contains("note: Stopped."), "{transcript}");
    assert!(!transcript.contains("claude:"), "{transcript}");
    assert!(!cx.update(|cx| page.read(cx).busy(cx)));
    assert_eq!(
        cx.update(|cx| page.read(cx).grid_scope(cx)),
        "Scope: All hosts"
    );
}

/// The accessible labels inside the element `id`, in order.
fn labels_within(cx: &mut TestAppContext, handle: AnyWindowHandle, id: &str) -> Vec<String> {
    use gpui_kit::test::TestQueryExt as _;
    let id = gpui_kit::SharedString::from(id.to_owned());
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let scope = window.find(id).path().to_vec();
        window
            .elements()
            .into_iter()
            .filter(|e| e.path().starts_with(&scope))
            .filter_map(|e| e.label().map(str::to_owned))
            .collect()
    })
    .unwrap()
}

fn label_of(cx: &mut TestAppContext, handle: AnyWindowHandle, id: String) -> Option<String> {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window
            .try_find(gpui_kit::SharedString::from(id))
            .and_then(|e| e.label().map(str::to_owned))
    })
    .unwrap()
}

#[gpui_kit::test]
async fn a_plan_card_shows_every_command_and_the_batches(cx: &mut TestAppContext) {
    use termon_agent::{Action, AgentEvent, Progress};
    let (handle, workspace) = open_workspace(cx).await;
    use_scripted_agent(cx, handle);
    let page = show_fleet(cx, handle, &workspace);
    let panel = cx.update(|cx| page.read(cx).panel().clone());
    let review = crate::agent::reviewed_for_test(&["a", "b", "c"], 60);
    cx.update(|cx| {
        panel.update(cx, |panel, cx| {
            panel.ask_for_test(
                Action::RunPlan {
                    review: Box::new(review.clone()),
                    starts_in: None,
                },
                cx,
            )
        })
    });
    render(cx, handle);
    assert_eq!(
        cx.update(|cx| panel.read(cx).open_questions()),
        ["Run this plan on 3 hosts?"]
    );
    let shown = labels_within(cx, handle, "agent-approval-0");
    for text in [
        "systemctl reload nginx",
        "systemctl is-active nginx",
        "systemctl restart nginx",
        "curl -fsS http://localhost/health",
        "Canary a · wait 60 s · then b, c",
    ] {
        assert!(shown.iter().any(|l| l == text), "{text} in {shown:?}");
    }
    assert_eq!(
        label_of(cx, handle, "agent-deny-0".into()).as_deref(),
        Some("Reject")
    );
    assert_eq!(
        label_of(cx, handle, "agent-allow-0".into()).as_deref(),
        Some("Approve & run")
    );
    assert!(!exists(cx, handle, "agent-always-0".into()));

    // On Autonomous hosts it counts down: Cancel or Run now.
    cx.update(|cx| {
        panel.update(cx, |panel, cx| {
            panel.ask_for_test(
                Action::RunPlan {
                    review: Box::new(review),
                    starts_in: Some(10),
                },
                cx,
            )
        })
    });
    render(cx, handle);
    assert_eq!(
        label_of(cx, handle, "agent-deny-1".into()).as_deref(),
        Some("Cancel")
    );
    assert_eq!(
        label_of(cx, handle, "agent-allow-1".into()).as_deref(),
        Some("Run now")
    );
    assert!(!exists(cx, handle, "agent-always-1".into()));

    // While it rolls out, the grid says so.
    cx.update(|cx| {
        panel.update(cx, |panel, cx| {
            panel.apply_for_test(
                AgentEvent::Rollout(Progress::Started {
                    title: "Reload nginx".into(),
                    batches: vec![vec![("a".into(), "a".into())]],
                }),
                cx,
            )
        })
    });
    render(cx, handle);
    assert!(exists(cx, handle, "fleet-grid-rollout".into()));
    assert_eq!(
        cx.update(|cx| page.read(cx).grid_rollout(cx)).as_deref(),
        Some("Reload nginx")
    );
    assert!(exists(cx, handle, "agent-rollout-2".into()));
    assert!(exists(cx, handle, "agent-rollout-host-a".into()));
    cx.update(|cx| {
        panel.update(cx, |panel, cx| {
            panel.apply_for_test(
                AgentEvent::Rollout(Progress::Finished {
                    ok: true,
                    ending: termon_agent::Ending::Completed,
                }),
                cx,
            )
        })
    });
    render(cx, handle);
    assert!(!exists(cx, handle, "fleet-grid-rollout".into()));
}

/// A plan over `target` whose one step runs `command`; every check reads
/// a file the test server serves.
fn plan_message(target: &str, command: &str) -> String {
    let plan = serde_json::json!({
        "title": "Reload nginx", "why": "The config changed.", "target": target,
        "steps": [{"name": "reload", "command": command,
                   "check": {"command": "cat /etc/os-release"},
                   "rollback": "echo undo"}],
        "verify": {"command": "cat /etc/os-release"},
        "strategy": {"wait_after_canary_secs": 0}
    });
    format!("plan {plan}")
}

/// The index of the fleet thread's open card, once one is open.
fn open_card(page: &Entity<crate::fleet::FleetPage>, cx: &App) -> Option<usize> {
    page.read(cx)
        .panel()
        .read(cx)
        .transcript()
        .iter()
        .position(|line| line.starts_with("asks: "))
}

#[gpui_kit::test]
async fn the_fleet_page_runs_an_approved_plan_and_shows_the_rollout(cx: &mut TestAppContext) {
    use termon_agent::HostRun;
    // Two hosts on the test server, whose key the tab trusted.
    let (_runtime, server, handle, workspace) = live_session(cx).await;
    use_scripted_agent(cx, handle);
    add_fleet_host(cx, &server, "web-02").await;
    // No wait after the canary, so the test doesn't wait a minute.
    set_agent(cx, handle, |s| s.agent.fleet_canary_wait_secs = 0);
    let page = show_fleet(cx, handle, &workspace);
    let panel = cx.update(|cx| page.read(cx).panel().clone());
    let message = plan_message("Box, web-02", "echo reload");
    fleet_do(cx, handle, &page, |page, window, cx| {
        page.ask(&message, window, cx)
    });
    settle_slowly(cx, "the plan card", |cx| open_card(&page, cx).is_some());
    assert_eq!(
        cx.update(|cx| panel.read(cx).open_questions()),
        ["Run this plan on 2 hosts?"]
    );
    let card = cx.update(|cx| open_card(&page, cx)).unwrap();
    assert!(
        server.seen().commands.iter().all(|c| c != "echo reload"),
        "nothing runs before it's approved"
    );
    click(cx, handle, &format!("agent-allow-{card}"));
    settle_slowly(cx, "the plan's report", |cx| {
        fleet_transcript(&page, cx).contains("done on all 2 hosts")
    });
    assert_eq!(
        cx.update(|cx| panel.read(cx).rollout_hosts()),
        [
            ("Box".to_owned(), "done".to_owned()),
            ("web-02".to_owned(), "done".to_owned()),
        ]
    );
    let transcript = cx.update(|cx| fleet_transcript(&page, cx));
    assert!(
        transcript.contains("rollout: Reload nginx (Done)"),
        "{transcript}"
    );
    let rollout = transcript
        .lines()
        .position(|l| l.starts_with("rollout: "))
        .unwrap();
    assert!(exists(cx, handle, format!("agent-rollout-{rollout}")));
    // The grid shows each host done, and no rollout running.
    let runs = cx.update(|cx| page.read(cx).host_runs(cx));
    assert!(
        runs.len() == 2
            && runs
                .iter()
                .all(|(_, _, run)| *run == HostRun::Done { ok: true }),
        "{runs:?}"
    );
    assert_eq!(cx.update(|cx| page.read(cx).grid_rollout(cx)), None);
    let ran = server.seen().commands.clone();
    assert_eq!(
        ran.iter().filter(|c| *c == "echo reload").count(),
        2,
        "{ran:?}"
    );
}

#[gpui_kit::test]
async fn stop_all_during_a_plan_marks_hosts_interrupted(cx: &mut TestAppContext) {
    let (_runtime, server, handle, workspace) = live_session(cx).await;
    use_scripted_agent(cx, handle);
    let page = show_fleet(cx, handle, &workspace);
    let panel = cx.update(|cx| page.read(cx).panel().clone());
    let message = plan_message("Box", "hang");
    fleet_do(cx, handle, &page, |page, window, cx| {
        page.ask(&message, window, cx)
    });
    settle_slowly(cx, "the plan card", |cx| open_card(&page, cx).is_some());
    let card = cx.update(|cx| open_card(&page, cx)).unwrap();
    click(cx, handle, &format!("agent-allow-{card}"));
    settle_slowly(cx, "the step running", |cx| {
        server.seen().commands.iter().any(|c| c == "hang")
            && panel.read(cx).rollout_hosts() == [("Box".to_owned(), "step 1/1 reload…".to_owned())]
    });

    press_stop_all(cx, handle);
    settle_slowly(cx, "the plan stopped", |cx| {
        let panel = panel.read(cx);
        panel.rollout_hosts() == [("Box".to_owned(), "interrupted (state unknown)".to_owned())]
            && (panel.transcript().join("\n") + &panel.outputs().join("\n"))
                .contains("stopped by the user")
    });
    settle(cx, |cx| !page.read(cx).busy(cx));
}

#[gpui_kit::test]
async fn rejecting_a_plan_runs_nothing(cx: &mut TestAppContext) {
    let (_runtime, server, handle, workspace) = live_session(cx).await;
    use_scripted_agent(cx, handle);
    let page = show_fleet(cx, handle, &workspace);
    let message = plan_message("Box", "echo reload");
    fleet_do(cx, handle, &page, |page, window, cx| {
        page.ask(&message, window, cx)
    });
    settle_slowly(cx, "the plan card", |cx| open_card(&page, cx).is_some());
    let card = cx.update(|cx| open_card(&page, cx)).unwrap();
    click(cx, handle, &format!("agent-deny-{card}"));
    settle_slowly(cx, "the turn's end", |cx| !page.read(cx).busy(cx));
    let transcript = cx.update(|cx| fleet_transcript(&page, cx));
    assert!(transcript.contains("Deny: "), "{transcript}");
    assert!(!transcript.contains("rollout: "), "{transcript}");
    assert!(
        server.seen().commands.iter().all(|c| c != "echo reload"),
        "{:?}",
        server.seen().commands
    );
    assert!(cx.update(|cx| page.read(cx).host_runs(cx)).is_empty());
}

#[gpui_kit::test]
async fn fleet_plan_limits_are_set_in_settings(cx: &mut TestAppContext) {
    use crate::settings::SettingsSection;
    let (handle, workspace) = open_workspace(cx).await;
    cx.update_window(handle, |_, window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.open_settings(SettingsSection::Agent, window, cx)
        })
    })
    .unwrap();
    cx.run_until_parked();
    // The plan limits sit below the fold.
    for _ in 0..8 {
        render(cx, handle);
        if shown(cx, handle, "agent-fleet-batch") {
            break;
        }
        scroll_at(cx, handle, 700., 200., -600.);
    }
    assert!(shown(cx, handle, "agent-fleet-batch"));
    assert!(shown(cx, handle, "agent-fleet-wait"));

    // Picking a choice, as the select's list does.
    let page = cx.update(|cx| workspace.read(cx).settings_page());
    let (batch, wait) = cx.update(|cx| page.read(cx).plan_selects(cx));
    let pick = |cx: &mut TestAppContext, select: &Entity<_>, label: &str| {
        let label = gpui_kit::SharedString::from(label.to_owned());
        cx.update_window(handle, |_, window, cx| {
            select.update(
                cx,
                |state: &mut gpui_kit::component::select::SelectState<
                    Vec<gpui_kit::SharedString>,
                >,
                 cx| {
                    state.set_selected_value(&label, window, cx);
                    cx.emit(gpui_kit::component::select::SelectEvent::Confirm(Some(
                        label.clone(),
                    )));
                },
            )
        })
        .unwrap();
        cx.run_until_parked();
    };
    let agent = |cx: &mut TestAppContext| {
        cx.update(|cx| SettingsModel::global(cx).read(cx).settings().agent.clone())
    };
    pick(cx, &batch, "10");
    assert_eq!(agent(cx).fleet_max_batch, 10);
    pick(cx, &wait, "30 s");
    assert_eq!(agent(cx).fleet_canary_wait_secs, 30);

    // A change made elsewhere shows in the select.
    set_agent(cx, handle, |s| s.agent.fleet_canary_wait_secs = 300);
    assert_eq!(
        cx.update(|cx| wait.read(cx).selected_value().cloned())
            .as_deref(),
        Some("5 min")
    );
}

/// Whether the element `id`, which must be shown, is disabled.
fn disabled_of(cx: &mut TestAppContext, handle: AnyWindowHandle, id: &str) -> bool {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window
            .find(gpui_kit::SharedString::from(id.to_owned()))
            .disabled()
            == Some(true)
    })
    .unwrap()
}

fn rollout_event(progress: termon_agent::Progress) -> termon_agent::AgentEvent {
    termon_agent::AgentEvent::Rollout(progress)
}

fn reload_started() -> termon_agent::AgentEvent {
    rollout_event(termon_agent::Progress::Started {
        title: "Reload nginx".into(),
        batches: vec![vec![("a".into(), "a".into())]],
    })
}

fn reload_finished() -> termon_agent::AgentEvent {
    rollout_event(termon_agent::Progress::Finished {
        ok: true,
        ending: termon_agent::Ending::Completed,
    })
}

#[gpui_kit::test]
async fn a_new_thread_waits_for_the_running_plan(cx: &mut TestAppContext) {
    use termon_agent::{AgentEvent, StopReason};
    let (handle, workspace) = open_workspace(cx).await;
    use_scripted_agent(cx, handle);
    let page = show_fleet(cx, handle, &workspace);
    let panel = cx.update(|cx| page.read(cx).panel().clone());
    assert!(!disabled_of(cx, handle, "agent-new"));
    let apply = |cx: &mut TestAppContext, event: AgentEvent| {
        cx.update(|cx| panel.update(cx, |panel, cx| panel.apply_for_test(event, cx)))
    };
    apply(cx, reload_started());
    // The turn ends; the plan rolls on.
    apply(cx, AgentEvent::TurnEnded(Ok(StopReason::Done)));
    assert!(disabled_of(cx, handle, "agent-new"));
    click(cx, handle, "agent-new");
    cx.update_window(handle, |_, window, cx| {
        panel.update(cx, |panel, cx| panel.new_thread_for_test(window, cx))
    })
    .unwrap();
    let transcript = cx.update(|cx| fleet_transcript(&page, cx));
    assert!(
        transcript.contains("rollout: Reload nginx"),
        "the thread stays while its plan runs: {transcript}"
    );
    // Once it's done, a new thread starts.
    apply(cx, reload_finished());
    assert!(!disabled_of(cx, handle, "agent-new"));
    click(cx, handle, "agent-new");
    assert_eq!(cx.update(|cx| fleet_transcript(&page, cx)), "");
}

#[gpui_kit::test]
async fn stop_all_stays_on_while_a_plan_winds_down_after_its_turn(cx: &mut TestAppContext) {
    use termon_agent::{AgentEvent, StopReason};
    let (handle, workspace) = open_workspace(cx).await;
    use_scripted_agent(cx, handle);
    let page = show_fleet(cx, handle, &workspace);
    let panel = cx.update(|cx| page.read(cx).panel().clone());
    let apply = |cx: &mut TestAppContext, event: AgentEvent| {
        cx.update(|cx| panel.update(cx, |panel, cx| panel.apply_for_test(event, cx)))
    };
    // Nothing runs: nothing to stop.
    assert!(disabled_of(cx, handle, "fleet-stop-all"));
    apply(cx, reload_started());
    apply(cx, AgentEvent::TurnEnded(Ok(StopReason::Done)));
    assert!(!cx.update(|cx| page.read(cx).busy(cx)), "the turn ended");
    assert!(!disabled_of(cx, handle, "fleet-stop-all"));
    assert!(exists(cx, handle, "fleet-grid-rollout".into()));
    apply(cx, reload_finished());
    assert!(disabled_of(cx, handle, "fleet-stop-all"));
    assert!(!exists(cx, handle, "fleet-grid-rollout".into()));
}

#[gpui_kit::test]
async fn a_countdown_card_says_started_only_once_its_plan_starts(cx: &mut TestAppContext) {
    use termon_agent::{Action, AgentEvent, AuditEntry, Outcome, StopReason};
    let (handle, workspace) = open_workspace(cx).await;
    use_scripted_agent(cx, handle);
    let page = show_fleet(cx, handle, &workspace);
    let panel = cx.update(|cx| page.read(cx).panel().clone());
    let review = crate::agent::reviewed_for_test(&["a", "b"], 0);
    let countdown = Action::RunPlan {
        review: Box::new(review),
        starts_in: Some(10),
    };
    let apply = |cx: &mut TestAppContext, event: AgentEvent| {
        cx.update(|cx| panel.update(cx, |panel, cx| panel.apply_for_test(event, cx)))
    };
    cx.update(|cx| panel.update(cx, |panel, cx| panel.ask_for_test(countdown.clone(), cx)));
    let shown = labels_within(cx, handle, "agent-approval-0");
    let hint = if cfg!(target_os = "macos") {
        "Starts in 10 s · ⌘Y run now · ⌘⌥Z cancel"
    } else {
        "Starts in 10 s · Ctrl+Y run now · Ctrl+Alt+Z cancel"
    };
    assert!(shown.iter().any(|l| l == hint), "{shown:?}");

    // Settings changed while it counted down: the tool stopped asking and
    // refused; nothing started.
    cx.update(|cx| panel.update(cx, |panel, _| panel.withdraw_for_test()));
    apply(
        cx,
        AgentEvent::Audit(AuditEntry {
            action: countdown.summary(),
            tool: "submit_plan",
            outcome: Outcome::Denied,
            output: None,
        }),
    );
    apply(cx, AgentEvent::TurnEnded(Ok(StopReason::Done)));
    let transcript = cx.update(|cx| fleet_transcript(&page, cx));
    assert!(transcript.starts_with("not started: "), "{transcript}");
    assert!(!transcript.contains("Started"), "{transcript}");
    assert!(!transcript.contains("rollout: "), "{transcript}");
    let shown = labels_within(cx, handle, "agent-approval-0");
    assert!(shown.iter().any(|l| l == "Not started"), "{shown:?}");

    // A countdown that runs out and starts its plan reads started.
    cx.update(|cx| panel.update(cx, |panel, cx| panel.ask_for_test(countdown.clone(), cx)));
    let card = cx.update(|cx| panel.read(cx).transcript().len() - 1);
    cx.update(|cx| panel.update(cx, |panel, _| panel.withdraw_for_test()));
    apply(cx, reload_started());
    let transcript = cx.update(|cx| panel.read(cx).transcript());
    assert!(transcript[card].starts_with("Started: "), "{transcript:?}");
    let shown = labels_within(cx, handle, &format!("agent-approval-{card}"));
    assert!(shown.iter().any(|l| l == "Started"), "{shown:?}");
}

#[gpui_kit::test]
async fn turning_the_agent_off_or_closing_the_page_stops_a_running_plan(cx: &mut TestAppContext) {
    let (handle, workspace) = open_workspace(cx).await;
    use_scripted_agent(cx, handle);
    let page = show_fleet(cx, handle, &workspace);
    let panel = cx.update(|cx| page.read(cx).panel().clone());
    let stop = cx.update(|cx| panel.read(cx).fleet_stop_for_test());
    cx.update(|cx| panel.update(cx, |panel, cx| panel.apply_for_test(reload_started(), cx)));
    let before = stop.times();
    set_agent(cx, handle, |s| s.agent.enabled = false);
    assert_eq!(stop.times(), before + 1, "the plan was hard-stopped");
    let transcript = cx.update(|cx| fleet_transcript(&page, cx));
    assert!(
        transcript.contains("rollout: Reload nginx (Stopped)"),
        "{transcript}"
    );
    assert!(!cx.update(|cx| panel.read(cx).plan_running()));

    // A fleet panel that goes away stops what it started.
    let panel = cx
        .update_window(handle, |_, window, cx| {
            let scope = cx.new(|cx| gpui_kit::component::input::InputState::new(window, cx));
            cx.new(|cx| crate::agent::AgentPanel::fleet(scope, window, cx))
        })
        .unwrap();
    let stop = cx.update(|cx| panel.read(cx).fleet_stop_for_test());
    cx.update(|cx| panel.update(cx, |panel, cx| panel.apply_for_test(reload_started(), cx)));
    let weak = panel.downgrade();
    drop(panel);
    cx.update(|_| {});
    cx.run_until_parked();
    assert!(weak.upgrade().is_none(), "released");
    assert_eq!(stop.times(), 1);
}

// Fleet jobs

/// Every fleet job, newest first.
fn fleet_jobs(cx: &App) -> Vec<termon_core::Job> {
    futures_lite_block_on(crate::core(cx).fleet_jobs().list()).unwrap()
}

/// One fleet job, with its report and audit.
fn fleet_job(cx: &App, id: termon_core::JobId) -> (termon_core::Job, Vec<termon_core::AuditRow>) {
    futures_lite_block_on(crate::core(cx).fleet_jobs().load(id)).unwrap()
}

/// The fleet page's open thread's job.
fn current_job(page: &Entity<crate::fleet::FleetPage>, cx: &App) -> Option<termon_core::JobId> {
    page.read(cx).panel().read(cx).job()
}

/// A job that ran and ended, titled `title`, with `records` in its audit
/// and `report` saved.
fn past_job(
    cx: &mut TestAppContext,
    title: &str,
    report: Option<&str>,
    records: Vec<termon_agent::FleetRecord>,
) -> termon_core::JobId {
    use termon_agent::FleetBackend as _;
    let servers = cx.update(|cx| {
        let settings = SettingsModel::global(cx).read(cx).settings().agent.clone();
        crate::core(cx).agent().fleet_servers(
            termon_core::fleet_rules(&settings),
            termon_agent::Target::All,
            termon_core::JobKind::Chat,
        )
    });
    let id = futures_lite_block_on(servers.job_id()).expect("a stored job");
    let jobs = cx.update(|cx| crate::core(cx).fleet_jobs());
    futures_lite_block_on(jobs.set_title(id, title)).unwrap();
    if let Some(report) = report {
        futures_lite_block_on(jobs.save_report(id, report)).unwrap();
    }
    for record in records {
        servers.record(record);
    }
    drop(servers);
    settle(cx, |cx| {
        fleet_job(cx, id).0.status == termon_core::JobStatus::Ended
    });
    id
}

fn record(host: &str, command: &str, output: &str) -> termon_agent::FleetRecord {
    termon_agent::FleetRecord {
        host: Some((host.to_owned(), host.to_owned())),
        kind: termon_agent::RecordKind::Run,
        command: command.to_owned(),
        exit_status: Some(0),
        output: Some(output.to_owned()),
        outcome: termon_agent::RecordOutcome::Ok,
    }
}

/// Asks `text` on the fleet page and waits for the turn to end with the
/// thread's job known.
fn fleet_turn(
    cx: &mut TestAppContext,
    handle: AnyWindowHandle,
    page: &Entity<crate::fleet::FleetPage>,
    text: &str,
) -> termon_core::JobId {
    let text = text.to_owned();
    fleet_do(cx, handle, page, move |page, window, cx| {
        page.ask(&text, window, cx)
    });
    settle_slowly(cx, "the turn's end", |cx| {
        !page.read(cx).busy(cx) && current_job(page, cx).is_some()
    });
    cx.update(|cx| current_job(page, cx)).unwrap()
}

#[gpui_kit::test]
async fn a_fleet_thread_is_stored_as_a_job(cx: &mut TestAppContext) {
    let (_runtime, _server, handle, workspace) = live_session(cx).await;
    use_scripted_agent(cx, handle);
    let key = cx.update(|cx| HostStore::global(cx).read(cx).hosts()[0].id.to_string());
    set_agent(cx, handle, move |s| {
        s.agent
            .set_access(&key, termon_settings::HostAccess::Autonomous)
    });
    let page = show_fleet(cx, handle, &workspace);
    let id = fleet_turn(cx, handle, &page, "fleet all uptime");
    // The scripted agent titles the session with its first prompt.
    settle_slowly(cx, "the job's audit and title", |cx| {
        let (job, rows) = fleet_job(cx, id);
        job.title == "fleet all uptime" && rows.len() == 1
    });
    let jobs = cx.update(|cx| fleet_jobs(cx));
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    let job = &jobs[0];
    assert_eq!(job.id, id);
    assert_eq!(job.status, termon_core::JobStatus::Running);
    assert_eq!(job.kind, termon_core::JobKind::Chat);
    assert_eq!(job.scope, "all");
    let (_, rows) = cx.update(|cx| fleet_job(cx, id));
    assert_eq!(rows[0].kind, termon_core::AuditKind::Run);
    assert_eq!(rows[0].host_name.as_deref(), Some("Box"));
    assert_eq!(rows[0].command, "uptime");
}

#[gpui_kit::test]
async fn write_report_saves_the_reply(cx: &mut TestAppContext) {
    let (handle, workspace) = open_workspace(cx).await;
    use_scripted_agent(cx, handle);
    let page = show_fleet(cx, handle, &workspace);
    // No thread, no job: nothing to report on.
    assert!(disabled_of(cx, handle, "fleet-report"));
    let id = fleet_turn(cx, handle, &page, "hello");
    assert!(!disabled_of(cx, handle, "fleet-report"));
    // Busy: not now.
    fleet_do(cx, handle, &page, |page, window, cx| {
        page.ask("wait", window, cx)
    });
    settle(cx, |cx| page.read(cx).busy(cx));
    assert!(disabled_of(cx, handle, "fleet-report"));
    press_stop_all(cx, handle);
    settle(cx, |cx| !page.read(cx).busy(cx));

    click(cx, handle, "fleet-report");
    settle_slowly(cx, "the saved report", |cx| {
        fleet_job(cx, id).0.report_md.is_some()
    });
    let (job, _) = cx.update(|cx| fleet_job(cx, id));
    assert_eq!(
        job.report_md.as_deref(),
        Some(format!("You said: {}", termon_agent::REPORT_PROMPT).as_str())
    );
    // The thread shows a short line, not the whole prompt.
    let transcript = cx.update(|cx| fleet_transcript(&page, cx));
    assert!(
        transcript.contains("you: Write the report\n"),
        "{transcript}"
    );
    assert!(
        !transcript.contains("you: Write the report for"),
        "{transcript}"
    );
}

#[gpui_kit::test]
async fn a_job_view_says_bypass_was_on(cx: &mut TestAppContext) {
    let (handle, workspace) = open_workspace(cx).await;
    use_scripted_agent(cx, handle);
    let plain = past_job(cx, "Plain", Some("Fine."), vec![]);
    let servers = cx.update(|cx| {
        let settings = SettingsModel::global(cx).read(cx).settings().agent.clone();
        crate::core(cx).agent().fleet_servers(
            termon_core::fleet_rules(&settings),
            termon_agent::Target::All,
            termon_core::JobKind::Chat,
        )
    });
    let id = futures_lite_block_on(servers.job_id()).expect("a stored job");
    servers.set_bypass(true);
    let jobs = cx.update(|cx| crate::core(cx).fleet_jobs());
    futures_lite_block_on(jobs.save_report(id, "Done.")).unwrap();
    drop(servers);
    settle(cx, |cx| fleet_job(cx, id).0.bypass);
    let page = show_fleet(cx, handle, &workspace);
    cx.update(|cx| page.update(cx, |page, cx| page.reload_jobs(cx)));
    settle(cx, |cx| page.read(cx).listed_jobs(cx).len() == 2);

    click(cx, handle, &format!("fleet-job-{id}"));
    settle(cx, |cx| page.read(cx).viewing_job(cx) == Some(id));
    assert!(exists(cx, handle, "fleet-job-bypass".into()));
    click(cx, handle, &format!("fleet-job-{plain}"));
    settle(cx, |cx| page.read(cx).viewing_job(cx) == Some(plain));
    assert!(!exists(cx, handle, "fleet-job-bypass".into()));
}

#[gpui_kit::test]
async fn write_report_from_a_past_job_shows_the_thread(cx: &mut TestAppContext) {
    let (handle, workspace) = open_workspace(cx).await;
    use_scripted_agent(cx, handle);
    let past = past_job(cx, "Disk full on web-2", Some("Old."), vec![]);
    let page = show_fleet(cx, handle, &workspace);
    let id = fleet_turn(cx, handle, &page, "hello");
    settle(cx, |cx| page.read(cx).listed_jobs(cx).len() == 2);
    click(cx, handle, &format!("fleet-job-{past}"));
    settle(cx, |cx| page.read(cx).viewing_job(cx) == Some(past));

    // The report is written in the thread, so the thread is what shows.
    click(cx, handle, "fleet-report");
    assert!(!exists(cx, handle, "fleet-job-view".into()));
    assert!(exists(cx, handle, "fleet-grid-scope".into()));
    settle_slowly(cx, "the saved report", |cx| {
        fleet_job(cx, id).0.report_md.is_some()
    });
    assert_eq!(
        cx.update(|cx| fleet_job(cx, past)).0.report_md.as_deref(),
        Some("Old.")
    );
}

#[gpui_kit::test]
async fn a_failed_or_lost_session_never_takes_its_job_late(cx: &mut TestAppContext) {
    let (handle, workspace) = open_workspace(cx).await;
    use_scripted_agent(cx, handle);
    let page = show_fleet(cx, handle, &workspace);
    let panel = cx.update(|cx| page.read(cx).panel().clone());
    for lost in [false, true] {
        let servers =
            cx.update(|cx| panel.update(cx, |panel, cx| panel.start_then_fail_for_test(lost, cx)));
        // The job is stored after the session went: the panel ignores it.
        assert!(futures_lite_block_on(servers.job_id()).is_some());
        for _ in 0..20 {
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(cx.update(|cx| panel.read(cx).job()), None, "lost: {lost}");
        drop(servers);
    }
}

#[gpui_kit::test]
async fn a_report_turn_that_does_not_finish_saves_nothing(cx: &mut TestAppContext) {
    use termon_agent::{AgentEvent, StopReason};
    let (handle, workspace) = open_workspace(cx).await;
    use_scripted_agent(cx, handle);
    let page = show_fleet(cx, handle, &workspace);
    let id = fleet_turn(cx, handle, &page, "hello");
    let panel = cx.update(|cx| page.read(cx).panel().clone());
    cx.update(|cx| {
        panel.update(cx, |panel, cx| {
            panel.write_report(cx);
            panel.apply_for_test(AgentEvent::TurnEnded(Ok(StopReason::Cancelled)), cx);
        })
    });
    let transcript = cx.update(|cx| fleet_transcript(&page, cx));
    assert!(
        transcript.contains("note: No report saved: the turn didn't finish."),
        "{transcript}"
    );
    settle_slowly(cx, "the report turn's real end", |cx| {
        !page.read(cx).busy(cx)
    });
    assert_eq!(cx.update(|cx| fleet_job(cx, id)).0.report_md, None);
}

#[gpui_kit::test]
async fn check_all_servers_starts_a_health_job_and_saves_its_report(cx: &mut TestAppContext) {
    use termon_agent::{AgentEvent, StopReason};
    let (handle, workspace) = open_workspace(cx).await;
    use_scripted_agent(cx, handle);
    let page = show_fleet(cx, handle, &workspace);
    let old = fleet_turn(cx, handle, &page, "hello");

    click(cx, handle, "fleet-health");
    settle_slowly(cx, "the health job's report", |cx| {
        current_job(&page, cx).is_some_and(|id| id != old && fleet_job(cx, id).0.has_report)
    });
    let id = cx.update(|cx| current_job(&page, cx)).unwrap();
    let (job, _) = cx.update(|cx| fleet_job(cx, id));
    assert_eq!(job.kind, termon_core::JobKind::Health);
    assert_eq!(
        job.report_md.as_deref(),
        Some(format!("You said: {}", termon_agent::HEALTH_CHECK_PROMPT).as_str())
    );
    // A new thread: the old one's job ended (and, holding nothing, went).
    settle(cx, |cx| {
        fleet_jobs(cx)
            .iter()
            .all(|job| job.id == id || job.status != termon_core::JobStatus::Running)
    });
    let transcript = cx.update(|cx| fleet_transcript(&page, cx));
    assert!(
        transcript.starts_with("you: Check all servers\n"),
        "{transcript}"
    );
    assert!(!transcript.contains("hello"), "{transcript}");

    // Not while a plan runs.
    assert!(!disabled_of(cx, handle, "fleet-health"));
    let panel = cx.update(|cx| page.read(cx).panel().clone());
    cx.update(|cx| {
        panel.update(cx, |panel, cx| {
            panel.apply_for_test(reload_started(), cx);
            panel.apply_for_test(AgentEvent::TurnEnded(Ok(StopReason::Done)), cx);
        })
    });
    assert!(disabled_of(cx, handle, "fleet-health"));
}

/// The top of element `id`, as shown.
fn job_top(cx: &mut TestAppContext, handle: AnyWindowHandle, id: termon_core::JobId) -> f32 {
    f32::from(top_of(cx, handle, &format!("fleet-job-{id}")))
}

#[gpui_kit::test]
async fn the_jobs_column_lists_jobs_newest_first_with_status(cx: &mut TestAppContext) {
    let (handle, workspace) = open_workspace(cx).await;
    use_scripted_agent(cx, handle);
    let older = past_job(cx, "Disk full on web-2", Some("## Summary\nFixed."), vec![]);
    let newer = past_job(cx, "Reload nginx", Some("## Summary\nDone."), vec![]);
    let page = show_fleet(cx, handle, &workspace);
    let current = fleet_turn(cx, handle, &page, "hello");
    settle(cx, |cx| page.read(cx).listed_jobs(cx).len() == 3);
    assert!(job_top(cx, handle, current) < job_top(cx, handle, newer));
    assert!(job_top(cx, handle, newer) < job_top(cx, handle, older));
    let shown = labels_within(cx, handle, &format!("fleet-job-{current}"));
    assert!(shown.iter().any(|l| l == "Current thread"), "{shown:?}");
    let shown = labels_within(cx, handle, &format!("fleet-job-{older}"));
    assert!(shown.iter().any(|l| l == "Disk full on web-2"), "{shown:?}");
    assert!(shown.iter().any(|l| l.starts_with("ended · ")), "{shown:?}");
}

#[gpui_kit::test]
async fn a_past_job_shows_its_report_and_audit(cx: &mut TestAppContext) {
    let (handle, workspace) = open_workspace(cx).await;
    use_scripted_agent(cx, handle);
    let id = past_job(
        cx,
        "Disk full on web-2",
        Some("## Summary\nCleared old logs."),
        vec![
            record("web-2", "df -h", "/dev/sda1 98%"),
            record("web-2", "journalctl --vacuum-size=200M", "Vacuumed"),
        ],
    );
    let page = show_fleet(cx, handle, &workspace);
    fleet_do(cx, handle, &page, |page, _, cx| page.reload_jobs(cx));
    settle(cx, |cx| !page.read(cx).listed_jobs(cx).is_empty());
    click(cx, handle, &format!("fleet-job-{id}"));
    settle(cx, |cx| page.read(cx).viewing_job(cx) == Some(id));
    assert!(exists(cx, handle, "fleet-job-view".into()));
    assert!(!exists(cx, handle, "fleet-grid-scope".into()));
    assert_eq!(
        label_of(cx, handle, "fleet-job-report".into()).as_deref(),
        Some("## Summary\nCleared old logs.")
    );
    assert!(exists(cx, handle, "fleet-audit-row-0".into()));
    assert!(exists(cx, handle, "fleet-audit-row-1".into()));
    assert!(!exists(cx, handle, "fleet-audit-output-1".into()));
    click(cx, handle, "fleet-audit-row-1");
    let shown = labels_within(cx, handle, "fleet-audit-output-1");
    assert!(shown.iter().any(|l| l.contains("Vacuumed")), "{shown:?}");
    click(cx, handle, "fleet-audit-row-1");
    assert!(!exists(cx, handle, "fleet-audit-output-1".into()));

    click(cx, handle, "fleet-job-back");
    assert!(!exists(cx, handle, "fleet-job-view".into()));
    assert!(exists(cx, handle, "fleet-grid-scope".into()));
}

#[gpui_kit::test]
async fn running_jobs_are_listed_and_shown_again_until_they_end(cx: &mut TestAppContext) {
    use termon_agent::FleetBackend as _;
    let (handle, workspace) = open_workspace(cx).await;
    use_scripted_agent(cx, handle);
    // A job still running outside the page's thread, as one whose plan
    // finishes after its thread ended.
    let servers = cx.update(|cx| {
        let settings = SettingsModel::global(cx).read(cx).settings().agent.clone();
        crate::core(cx).agent().fleet_servers(
            termon_core::fleet_rules(&settings),
            termon_agent::Target::All,
            termon_core::JobKind::Chat,
        )
    });
    let id = futures_lite_block_on(servers.job_id()).unwrap();
    servers.record(record("web-1", "uptime", "up"));
    settle(cx, |cx| fleet_job(cx, id).1.len() == 1);
    let page = show_fleet(cx, handle, &workspace);
    fleet_do(cx, handle, &page, |page, _, cx| page.reload_jobs(cx));
    settle(cx, |cx| page.read(cx).listed_jobs(cx).contains(&id));
    let status = format!("fleet-job-{id}");
    assert!(
        labels_within(cx, handle, &status)
            .iter()
            .any(|l| l.starts_with("running · ")),
    );
    click(cx, handle, &status);
    settle(cx, |cx| page.read(cx).viewing_job(cx) == Some(id));
    assert!(!exists(cx, handle, "fleet-audit-row-1".into()));

    // It records more, then ends; nothing tells the page.
    servers.record(record("web-1", "df -h", "ok"));
    drop(servers);
    settle(cx, |cx| {
        fleet_job(cx, id).0.status == termon_core::JobStatus::Ended
    });
    let mut ended = false;
    for _ in 0..20 {
        cx.executor().advance_clock(Duration::from_secs(3));
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(20));
        cx.run_until_parked();
        ended = labels_within(cx, handle, &status)
            .iter()
            .any(|l| l.starts_with("ended · "))
            && exists(cx, handle, "fleet-audit-row-1".into());
        if ended {
            break;
        }
    }
    assert!(ended, "the list and the view caught up");
}

#[gpui_kit::test]
async fn a_job_without_a_report_says_so(cx: &mut TestAppContext) {
    let (handle, workspace) = open_workspace(cx).await;
    use_scripted_agent(cx, handle);
    let id = past_job(cx, "Look around", None, vec![record("a", "uptime", "up")]);
    let page = show_fleet(cx, handle, &workspace);
    fleet_do(cx, handle, &page, |page, _, cx| page.reload_jobs(cx));
    settle(cx, |cx| !page.read(cx).listed_jobs(cx).is_empty());
    click(cx, handle, &format!("fleet-job-{id}"));
    settle(cx, |cx| page.read(cx).viewing_job(cx) == Some(id));
    let shown = labels_within(cx, handle, "fleet-job-view");
    assert!(shown.iter().any(|l| l == "No report."), "{shown:?}");
}

#[gpui_kit::test]
async fn copy_as_markdown_copies_the_job(cx: &mut TestAppContext) {
    let (handle, workspace) = open_workspace(cx).await;
    use_scripted_agent(cx, handle);
    let id = past_job(
        cx,
        "Disk full on web-2",
        Some("## Summary\nCleared old logs."),
        vec![record("web-2", "df -h", "/dev/sda1 98%")],
    );
    let page = show_fleet(cx, handle, &workspace);
    fleet_do(cx, handle, &page, |page, _, cx| page.reload_jobs(cx));
    settle(cx, |cx| !page.read(cx).listed_jobs(cx).is_empty());
    click(cx, handle, &format!("fleet-job-{id}"));
    settle(cx, |cx| page.read(cx).viewing_job(cx) == Some(id));
    click(cx, handle, "fleet-job-copy");
    let (job, rows) = cx.update(|cx| fleet_job(cx, id));
    let expected = termon_core::job_markdown(&job, &rows);
    settle(cx, |cx| {
        cx.read_from_clipboard().and_then(|item| item.text()) == Some(expected.clone())
    });
}

#[gpui_kit::test]
async fn delete_and_clear_history(cx: &mut TestAppContext) {
    use gpui_kit::test::TestQueryExt as _;
    let (handle, workspace) = open_workspace(cx).await;
    use_scripted_agent(cx, handle);
    let first = past_job(cx, "First", Some("One."), vec![]);
    let second = past_job(cx, "Second", Some("Two."), vec![]);
    let page = show_fleet(cx, handle, &workspace);
    let current = fleet_turn(cx, handle, &page, "hello");
    settle(cx, |cx| page.read(cx).listed_jobs(cx).len() == 3);

    // Delete asks first.
    click(cx, handle, &format!("fleet-job-{first}"));
    settle(cx, |cx| page.read(cx).viewing_job(cx) == Some(first));
    click(cx, handle, "fleet-job-delete");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let delete = window.find_by_label("Delete job");
        click_point(window, delete.bounds().center(), cx);
    })
    .unwrap();
    settle(cx, |cx| {
        page.read(cx).viewing_job(cx).is_none() && page.read(cx).listed_jobs(cx).len() == 2
    });
    assert!(
        cx.update(|cx| fleet_jobs(cx))
            .iter()
            .all(|job| job.id != first)
    );
    assert!(!exists(cx, handle, format!("fleet-job-{first}")));

    // Clear history asks, then keeps the running job.
    click(cx, handle, "fleet-jobs-clear");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let clear = window.find_by_label("Clear");
        click_point(window, clear.bounds().center(), cx);
    })
    .unwrap();
    settle(cx, |cx| page.read(cx).listed_jobs(cx) == vec![current]);
    let left: Vec<_> = cx
        .update(|cx| fleet_jobs(cx))
        .iter()
        .map(|job| job.id)
        .collect();
    assert_eq!(left, vec![current]);
    assert!(!exists(cx, handle, format!("fleet-job-{second}")));
    assert!(exists(cx, handle, format!("fleet-job-{current}")));
}

#[gpui_kit::test]
async fn an_interrupted_job_says_so(cx: &mut TestAppContext) {
    let (handle, workspace) = open_workspace(cx).await;
    use_scripted_agent(cx, handle);
    // A job Termon left running when it quit, as the next start finds it.
    let servers = cx.update(|cx| {
        let settings = SettingsModel::global(cx).read(cx).settings().agent.clone();
        crate::core(cx).agent().fleet_servers(
            termon_core::fleet_rules(&settings),
            termon_agent::Target::All,
            termon_core::JobKind::Health,
        )
    });
    let id = futures_lite_block_on(servers.job_id()).unwrap();
    let jobs = cx.update(|cx| crate::core(cx).fleet_jobs());
    futures_lite_block_on(jobs.save_report(id, "Partial.")).unwrap();
    assert_eq!(futures_lite_block_on(jobs.interrupt_running()).unwrap(), 1);
    drop(servers);
    let page = show_fleet(cx, handle, &workspace);
    fleet_do(cx, handle, &page, |page, _, cx| page.reload_jobs(cx));
    settle(cx, |cx| !page.read(cx).listed_jobs(cx).is_empty());
    let shown = labels_within(cx, handle, &format!("fleet-job-{id}"));
    assert!(
        shown
            .iter()
            .any(|l| l == "Interrupted: Termon quit while it ran"),
        "{shown:?}"
    );
}

/// Brings back `count` terminal tabs for one host behind the library, as a
/// launch does: idle, so nothing connects.
fn idle_tabs(
    cx: &mut TestAppContext,
    handle: AnyWindowHandle,
    workspace: &Entity<Workspace>,
    count: usize,
) {
    use termon_core::{Layout, LayoutNode};
    let host = create_host(
        cx,
        termon_hosts::HostDraft {
            hostname: "idle.invalid".into(),
            ..Default::default()
        },
    );
    let layout = Layout {
        tabs: (0..count)
            .map(|_| LayoutNode::Pane {
                host: host.id,
                files_only: false,
            })
            .collect(),
        active: 0,
    };
    cx.update_window(handle, |_, window, cx| {
        workspace.update(cx, |w, cx| w.restore(layout, window, cx))
    })
    .unwrap();
    cx.run_until_parked();
    // The first frame measures the strip; the next shares it out.
    render(cx, handle);
    cx.run_until_parked();
    render(cx, handle);
}

fn width_of(cx: &mut TestAppContext, handle: AnyWindowHandle, id: gpui_kit::ElementId) -> f32 {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.find(id).bounds().size.width.as_f32()
    })
    .unwrap()
}

#[gpui_kit::test]
async fn a_middle_click_closes_a_tab(cx: &mut TestAppContext) {
    use gpui_kit::test::ClickOptions;
    let (handle, workspace) = open_workspace(cx).await;
    idle_tabs(cx, handle, &workspace, 3);
    let sessions = cx.update(|cx| workspace.read(cx).sessions(cx));
    assert_eq!(sessions.len(), 3);
    let middle = ClickOptions::new().with_button(gpui_kit::MouseButton::Middle);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click_with_options(("tab-session", 1usize), middle, cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let left = workspace.read(cx).sessions(cx);
        assert_eq!(left, vec![sessions[0].clone(), sessions[2].clone()]);
        assert!(
            left.iter().all(|s| s.read(cx).is_idle()),
            "nothing connects"
        );
    });
    // The library tab has no close.
    cx.update_window(handle, |_, window, cx| {
        window.click_with_options("tab-library", middle, cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(exists(cx, handle, "tab-library".into()));
}

#[gpui_kit::test]
async fn tabs_share_the_width_between_44_and_200_px_and_scroll_past_that(cx: &mut TestAppContext) {
    use crate::theme::components::tab_width;
    assert_eq!(tab_width(px(1000.), 2, px(4.)), px(200.));
    assert_eq!(tab_width(px(400.), 4, px(4.)), px(97.));
    assert_eq!(tab_width(px(400.), 40, px(4.)), px(44.));

    let (handle, workspace) = open_workspace(cx).await;
    idle_tabs(cx, handle, &workspace, 2);
    // Few tabs: an equal share each, at most 200px and wide enough for the
    // title and status. The share depends on the title bar's free width,
    // which differs by platform (Linux draws its own window buttons there).
    let widths: Vec<f32> = [
        gpui_kit::ElementId::from("tab-library"),
        ("tab-session", 0usize).into(),
        ("tab-session", 1usize).into(),
    ]
    .into_iter()
    .map(|id| width_of(cx, handle, id))
    .collect();
    assert!(widths.iter().all(|w| *w == widths[0]), "{widths:?}");
    let max = crate::theme::tokens::TAB_MAX_WIDTH.as_f32();
    let icon_only = crate::theme::tokens::TAB_ICON_ONLY_BELOW.as_f32();
    assert!(widths[0] > icon_only && widths[0] <= max, "{widths:?}");
    let status = |cx: &mut TestAppContext| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window
                .try_find(gpui_kit::ElementId::from(("tab-status", 0usize)))
                .is_some()
        })
        .unwrap()
    };
    assert!(status(cx));

    // Many: each at the narrowest, icon only, and the strip scrolls while
    // "+" stays in the window.
    idle_tabs(cx, handle, &workspace, 40);
    assert_eq!(width_of(cx, handle, ("tab-session", 0usize).into()), 44.);
    assert_eq!(width_of(cx, handle, "tab-library".into()), 44.);
    assert!(!status(cx), "a narrow tab shows only its icon");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let strip = window.find("session-tabs").bounds();
        let plus = window.find("new-tab").bounds();
        let viewport = window.viewport_size().width;
        let region = window.find("tab-region").bounds();
        assert!(
            strip.size.width < px(44. * 41.),
            "the strip scrolls: {strip:?} in {region:?}, + at {plus:?}"
        );
        assert!(plus.left() >= strip.right() && plus.right() <= viewport);
    })
    .unwrap();
}

#[gpui_kit::test]
async fn the_sidebar_edge_drags_its_width_within_range_and_saves_it(cx: &mut TestAppContext) {
    let (handle, workspace) = open_workspace_sized(cx, 1300.).await;
    render(cx, handle);
    assert_eq!(width_of(cx, handle, "sidebar".into()), 220.);
    // The title bar's start above it is the same width.
    assert_eq!(width_of(cx, handle, "title-sidebar".into()), 220.);

    let drag_edge_to = |cx: &mut TestAppContext, x: f32| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let edge = window.find("sidebar-edge").bounds().center();
            window.drag(edge, gpui_kit::point(px(x), edge.y), cx);
        })
        .unwrap();
        cx.run_until_parked();
        render(cx, handle);
    };
    drag_edge_to(cx, 1000.);
    assert_eq!(workspace.read_with(cx, |w, _| w.sidebar_width()), px(480.));
    assert_eq!(width_of(cx, handle, "sidebar".into()), 480.);
    assert_eq!(width_of(cx, handle, "title-sidebar".into()), 480.);
    settle(cx, |cx| saved_sidebar_width(cx) == Some(480));

    drag_edge_to(cx, 40.);
    assert_eq!(width_of(cx, handle, "sidebar".into()), 180.);
    settle(cx, |cx| saved_sidebar_width(cx) == Some(180));
    drag_edge_to(cx, 300.);
    settle(cx, |cx| saved_sidebar_width(cx) == Some(300));
    // What's saved loads back the same.
    let stored = cx.update(|cx| crate::core(cx).settings().load_blocking().unwrap());
    let reloaded = termon_settings::Settings::from_json(&stored.to_json().unwrap()).unwrap();
    assert_eq!(reloaded.layout.sidebar_width(), 300);
}

fn saved_sidebar_width(cx: &App) -> Option<u16> {
    crate::core(cx)
        .settings()
        .load_blocking()
        .unwrap()
        .layout
        .sidebar_width
}

#[gpui_kit::test]
async fn the_collapsed_sidebar_is_a_44_px_rail_without_a_resize_edge(cx: &mut TestAppContext) {
    let (handle, workspace) = open_workspace(cx).await;
    cx.update_window(handle, |_, window, cx| window.click("collapse", cx))
        .unwrap();
    cx.run_until_parked();
    finish_animations(cx, handle);
    assert!(workspace.read_with(cx, |w, _| w.sidebar_compact()));
    assert_eq!(width_of(cx, handle, "sidebar".into()), 44.);
    assert_eq!(width_of(cx, handle, "nav-keys".into()), 34.);
    assert!(!exists(cx, handle, "sidebar-edge".into()));
}
