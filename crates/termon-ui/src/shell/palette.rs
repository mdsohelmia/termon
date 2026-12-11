//! The ⌘K command palette: every host and every app command in one search.
//!
//! Hosts come first (favorites on top), then commands. Typing a destination
//! such as `deploy@web.example.com:2222` adds a first row that opens the new
//! host sheet filled in.
//!
//! Items carry no GPUI action. The palette lives in a dialog layer outside the
//! workspace's element tree, so a dispatched action would not reach the
//! workspace's handlers; instead each render records which choice sits at
//! which index path, and the confirmed path is mapped back and run directly
//! after the dialog closes.

use std::{cell::RefCell, rc::Rc};

use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, IndexPath, Sizable as _, StyledExt as _, WindowExt as _,
    command::{Command, CommandGroup, CommandItem, CommandState},
    h_flex,
    kbd::Kbd,
    v_flex,
};
use gpui_kit::{
    Action, App, AppContext as _, Focusable as _, IntoElement, ParentElement as _, SharedString,
    Styled as _, WeakEntity, Window, div, prelude::FluentBuilder as _, px,
};
use termon_hosts::{Host, HostId, SshTarget};

use super::Workspace;
use crate::actions::{
    NewGroup, NewHost, OpenSettings, ShowFavorites, ShowHosts, ShowKeys, ToggleTheme,
    WORKSPACE_CONTEXT,
};
use crate::hosts::HostStore;

/// An app command offered by the palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PaletteCommand {
    NewHost,
    NewGroup,
    ShowHosts,
    ShowFavorites,
    OpenSettings,
    ToggleTheme,
    ShowCards,
    ShowList,
    ShowKeys,
    ShowFiles,
    ImportKey,
    GenerateKey,
    ShowSnippets,
    NewSnippet,
    RunSnippet,
    ImportOpenSsh,
    CopyKeyToServer,
}

impl PaletteCommand {
    const ALL: [PaletteCommand; 17] = [
        PaletteCommand::NewHost,
        PaletteCommand::NewGroup,
        PaletteCommand::RunSnippet,
        PaletteCommand::NewSnippet,
        PaletteCommand::ImportKey,
        PaletteCommand::GenerateKey,
        PaletteCommand::CopyKeyToServer,
        PaletteCommand::ImportOpenSsh,
        PaletteCommand::ShowHosts,
        PaletteCommand::ShowFavorites,
        PaletteCommand::ShowKeys,
        PaletteCommand::ShowFiles,
        PaletteCommand::ShowSnippets,
        PaletteCommand::OpenSettings,
        PaletteCommand::ToggleTheme,
        PaletteCommand::ShowCards,
        PaletteCommand::ShowList,
    ];

    fn label(self) -> &'static str {
        match self {
            PaletteCommand::NewHost => "New host…",
            PaletteCommand::NewGroup => "New group…",
            PaletteCommand::ShowHosts => "Go to hosts",
            PaletteCommand::ShowFavorites => "Go to favorites",
            PaletteCommand::OpenSettings => "Open settings",
            PaletteCommand::ToggleTheme => "Switch light / dark theme",
            PaletteCommand::ShowCards => "Show hosts as cards",
            PaletteCommand::ShowList => "Show hosts as list",
            PaletteCommand::ShowKeys => "Go to keys",
            PaletteCommand::ShowFiles => "Go to SFTP",
            PaletteCommand::ImportKey => "Import SSH key…",
            PaletteCommand::GenerateKey => "Generate SSH key…",
            PaletteCommand::ShowSnippets => "Go to snippets",
            PaletteCommand::NewSnippet => "New snippet…",
            PaletteCommand::RunSnippet => "Run snippet…",
            PaletteCommand::ImportOpenSsh => "Import hosts from OpenSSH…",
            PaletteCommand::CopyKeyToServer => "Copy public key to server…",
        }
    }

    /// Extra words that should find the command.
    fn keywords(self) -> &'static [&'static str] {
        match self {
            PaletteCommand::NewHost => &["add", "create", "server"],
            PaletteCommand::NewGroup => &["add", "create", "folder"],
            PaletteCommand::ShowHosts => &["servers", "library"],
            PaletteCommand::ShowFavorites => &["starred"],
            PaletteCommand::OpenSettings => &["preferences", "config"],
            PaletteCommand::ToggleTheme => &["dark", "light", "appearance", "mode"],
            PaletteCommand::ShowCards => &["grid", "layout", "view"],
            PaletteCommand::ShowList => &["rows", "layout", "view"],
            PaletteCommand::ShowKeys => &["ssh", "identities", "credentials"],
            PaletteCommand::ShowFiles => &["files", "transfer", "upload", "download", "scp"],
            PaletteCommand::ImportKey => &["add", "private", "id_ed25519", "id_rsa"],
            PaletteCommand::GenerateKey => &["create", "new", "ed25519", "keygen"],
            PaletteCommand::ShowSnippets => &["commands", "saved", "scripts"],
            PaletteCommand::NewSnippet => &["add", "create", "command", "save"],
            PaletteCommand::RunSnippet => &["command", "paste", "type", "execute"],
            PaletteCommand::ImportOpenSsh => {
                &["ssh_config", "~/.ssh/config", "known_hosts", "migrate"]
            }
            PaletteCommand::CopyKeyToServer => {
                &["ssh-copy-id", "authorized_keys", "install", "authorize"]
            }
        }
    }

    fn icon(self) -> Icon {
        match self {
            PaletteCommand::NewHost => Icon::new(IconName::Plus),
            PaletteCommand::NewGroup => Icon::new(gpui_kit::assets::IconName::FolderPlus),
            PaletteCommand::ShowHosts => Icon::new(gpui_kit::assets::IconName::Server),
            PaletteCommand::ShowFavorites => Icon::new(IconName::Star),
            PaletteCommand::OpenSettings => Icon::new(IconName::Settings),
            PaletteCommand::ToggleTheme => Icon::new(IconName::Moon),
            PaletteCommand::ShowCards => Icon::new(IconName::LayoutDashboard),
            PaletteCommand::ShowList => Icon::new(IconName::Menu),
            PaletteCommand::ShowFiles => Icon::new(gpui_kit::assets::IconName::FolderOpen),
            PaletteCommand::ShowKeys
            | PaletteCommand::GenerateKey
            | PaletteCommand::CopyKeyToServer => Icon::new(gpui_kit::assets::IconName::KeyRound),
            PaletteCommand::ImportKey => Icon::new(IconName::FolderOpen),
            PaletteCommand::ShowSnippets | PaletteCommand::RunSnippet => {
                Icon::new(gpui_kit::assets::IconName::SquareTerminal)
            }
            PaletteCommand::NewSnippet => Icon::new(IconName::Plus),
            PaletteCommand::ImportOpenSsh => Icon::new(IconName::FolderOpen),
        }
    }

    /// The action whose key binding is shown as the row's hint.
    fn shortcut_action(self) -> Option<Box<dyn Action>> {
        match self {
            PaletteCommand::NewHost => Some(Box::new(NewHost)),
            PaletteCommand::NewGroup => Some(Box::new(NewGroup)),
            PaletteCommand::ShowHosts => Some(Box::new(ShowHosts)),
            PaletteCommand::ShowFavorites => Some(Box::new(ShowFavorites)),
            PaletteCommand::OpenSettings => Some(Box::new(OpenSettings)),
            PaletteCommand::ToggleTheme => Some(Box::new(ToggleTheme)),
            PaletteCommand::ShowKeys => Some(Box::new(ShowKeys)),
            PaletteCommand::ShowFiles => Some(Box::new(crate::actions::ShowFiles)),
            PaletteCommand::ShowSnippets => Some(Box::new(crate::actions::ShowSnippets)),
            PaletteCommand::RunSnippet => Some(Box::new(crate::snippets::RunSnippet)),
            PaletteCommand::CopyKeyToServer => None,
            PaletteCommand::ShowCards
            | PaletteCommand::ShowList
            | PaletteCommand::ImportKey
            | PaletteCommand::GenerateKey
            | PaletteCommand::NewSnippet
            | PaletteCommand::ImportOpenSsh => None,
        }
    }
}

/// What a confirmed palette row refers to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PaletteChoice {
    Command(PaletteCommand),
    Host(HostId),
    /// Type a snippet into the focused pane.
    Snippet(termon_core::SnippetId),
    /// Open the new host sheet filled in from a typed destination.
    AddHost(SshTarget),
}

/// The choices of one render, by section, in display order. Filtering never
/// changes index paths, so this maps a confirmed path back to its choice.
type Sections = Vec<Vec<PaletteChoice>>;

fn choice_at(index: IndexPath, sections: &Sections) -> Option<PaletteChoice> {
    sections.get(index.section)?.get(index.row).cloned()
}

/// `user@host[:port]`, as typed.
fn target_label(target: &SshTarget) -> String {
    let mut label = String::new();
    if let Some(user) = &target.username {
        label.push_str(user);
        label.push('@');
    }
    if target.hostname.contains(':') {
        label.push_str(&format!("[{}]", target.hostname));
    } else {
        label.push_str(&target.hostname);
    }
    if let Some(port) = target.port.filter(|port| *port != 22) {
        label.push_str(&format!(":{port}"));
    }
    label
}

/// Hosts in palette order: favorites first, then by name.
fn ordered_hosts(hosts: &[Host]) -> Vec<Host> {
    let mut hosts = hosts.to_vec();
    hosts.sort_by(|a, b| {
        b.favorite
            .cmp(&a.favorite)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    hosts
}

fn muted_icon(icon: Icon, cx: &App) -> impl IntoElement {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size_7()
        .text_color(cx.theme().muted_foreground)
        .child(icon.small())
}

fn command_row(command: PaletteCommand) -> CommandItem {
    CommandItem::new()
        .label(command.label())
        .keywords(command.keywords().iter().copied())
        .child(move |window, cx| {
            let hint = command.shortcut_action().and_then(|action| {
                Kbd::binding_for_action(&*action, Some(WORKSPACE_CONTEXT), window)
            });
            h_flex()
                .w_full()
                .gap_2()
                .child(muted_icon(command.icon(), cx))
                .child(div().flex_1().text_sm().child(command.label()))
                .children(hint)
        })
}

fn host_row(host: &Host, group: Option<String>) -> CommandItem {
    let mut keywords = vec![host.hostname.clone(), host.address()];
    if !host.username.is_empty() {
        keywords.push(host.username.clone());
    }
    keywords.extend(host.tags.iter().cloned());
    keywords.extend(group.iter().cloned());
    if host.os != termon_hosts::HostOs::Unknown {
        keywords.push(host.os.label().to_string());
    }
    let name = SharedString::from(host.name.clone());
    let address = SharedString::from(host.address());
    let group = group.map(SharedString::from);
    let (os, favorite) = (host.os, host.favorite);
    CommandItem::new()
        .label(name.clone())
        .keywords(keywords)
        .child(move |_, cx| {
            let muted = cx.theme().muted_foreground;
            h_flex()
                .w_full()
                .gap_2()
                .child(crate::os::host_tile(os, false, false, cx))
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1p5()
                        .child(div().text_sm().font_medium().truncate().child(name.clone()))
                        .when(favorite, |this| {
                            this.child(Icon::new(IconName::StarFill).xsmall().text_color(muted))
                        })
                        .when_some(group.clone(), |this, group| {
                            this.child(div().text_xs().text_color(muted).truncate().child(group))
                        }),
                )
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(muted)
                        .font_family(cx.theme().mono_font_family.clone())
                        .child(address.clone()),
                )
        })
}

fn add_host_row(target: &SshTarget) -> CommandItem {
    let label = SharedString::from(target_label(target));
    CommandItem::new()
        // The label must contain the query so filtering keeps the row.
        .label(SharedString::from(format!("Add host {label}")))
        .keywords([label.to_string()])
        .child(move |_, cx| {
            let muted = cx.theme().muted_foreground;
            h_flex()
                .w_full()
                .gap_2()
                .child(muted_icon(Icon::new(IconName::Plus), cx))
                .child(div().text_sm().child("Add host"))
                .child(
                    div()
                        .flex_1()
                        .text_sm()
                        .font_medium()
                        .font_family(cx.theme().mono_font_family.clone())
                        .truncate()
                        .child(label.clone()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child("opens the host sheet"),
                )
        })
}

/// A small keycap for the footer hints.
fn keycap(key: &'static str, cx: &App) -> impl IntoElement {
    div()
        .px_1()
        .min_w(px(18.))
        .flex()
        .justify_center()
        .rounded(cx.theme().radius)
        .border_1()
        .border_color(cx.theme().border)
        .text_color(cx.theme().foreground)
        .child(key)
}

fn hint(keys: &'static str, label: &'static str, cx: &App) -> impl IntoElement {
    h_flex().gap_1().child(keycap(keys, cx)).child(label)
}

/// The focused pane's snippets, as palette rows.
fn snippet_rows(
    session: Option<gpui_kit::Entity<crate::sessions::SessionView>>,
    cx: &App,
) -> (Vec<termon_core::SnippetId>, Vec<CommandItem>) {
    let Some(session) = session.filter(|s| s.read(cx).is_connected()) else {
        return Default::default();
    };
    let host = session.read(cx).host_id();
    let group = HostStore::global(cx)
        .read(cx)
        .host(host)
        .and_then(|h| h.group_id);
    let store = crate::snippets::SnippetStore::global(cx);
    termon_core::for_host(store.read(cx).snippets(), Some(host), group)
        .into_iter()
        .map(|s| {
            (
                s.id,
                crate::snippets::snippet_row(s, s.relevance(Some(host), group)),
            )
        })
        .unzip()
}

/// Opens the palette over `workspace`.
/// `session` is the focused pane, whose host's snippets are offered.
pub(crate) fn open(
    workspace: WeakEntity<Workspace>,
    session: Option<gpui_kit::Entity<crate::sessions::SessionView>>,
    window: &mut Window,
    cx: &mut App,
) {
    let state = cx.new(|cx| CommandState::new(window, cx));

    // A snapshot of the catalog; the palette is short-lived.
    let store = HostStore::global(cx);
    let hosts = ordered_hosts(store.read(cx).hosts());
    let host_ids: Vec<HostId> = hosts.iter().map(|host| host.id).collect();
    let host_items: Vec<CommandItem> = hosts
        .iter()
        .map(|host| {
            let group = host
                .group_id
                .and_then(|id| store.read(cx).group(id))
                .map(|group| group.name.clone());
            host_row(host, group)
        })
        .collect();
    let command_items: Vec<CommandItem> =
        PaletteCommand::ALL.into_iter().map(command_row).collect();

    // With a terminal focused, its host's snippets (own first).
    let (snippet_ids, snippet_items) = snippet_rows(session, cx);

    let sections: Rc<RefCell<Sections>> = Rc::default();
    let focused = Rc::new(std::cell::Cell::new(false));
    window.open_dialog(cx, move |dialog, _, _| {
        let state = state.clone();
        let (host_ids, host_items, command_items) =
            (host_ids.clone(), host_items.clone(), command_items.clone());
        let (snippet_ids, snippet_items) = (snippet_ids.clone(), snippet_items.clone());
        let (sections, focused, workspace) = (sections.clone(), focused.clone(), workspace.clone());
        dialog
            .close_button(false)
            .p_0()
            .width(px(620.))
            // Near the top like Spotlight and Warp, so results grow downward.
            .margin_top(px(72.))
            .content(move |content, window, cx| {
                if !focused.replace(true) {
                    let state = state.clone();
                    window.defer(cx, move |window, cx| {
                        state.read(cx).focus_handle(cx).focus(window, cx);
                    });
                }

                let query = state.read(cx).query(cx);
                let target = SshTarget::parse(query.trim());

                // Rebuilt each render so the typed-destination row can come and go.
                let mut layout: Sections = Vec::new();
                let mut command = Command::new(&state)
                    .bordered(false)
                    .rounded(crate::theme::tokens::RADIUS_LG)
                    .placeholder("Search hosts and commands, or type user@host to add one")
                    .aria_label("Command palette")
                    .max_h(gpui_kit::rems(28.));
                if let Some(target) = &target {
                    layout.push(vec![PaletteChoice::AddHost(target.clone())]);
                    command =
                        command.group(CommandGroup::new().label("New").item(add_host_row(target)));
                }
                if !snippet_items.is_empty() {
                    layout.push(
                        snippet_ids
                            .iter()
                            .copied()
                            .map(PaletteChoice::Snippet)
                            .collect(),
                    );
                    command = command.group(
                        CommandGroup::new()
                            .label("Snippets")
                            .items(snippet_items.clone()),
                    );
                }
                if !host_items.is_empty() {
                    layout.push(host_ids.iter().copied().map(PaletteChoice::Host).collect());
                    command =
                        command.group(CommandGroup::new().label("Hosts").items(host_items.clone()));
                }
                layout.push(
                    PaletteCommand::ALL
                        .into_iter()
                        .map(PaletteChoice::Command)
                        .collect(),
                );
                command = command.group(
                    CommandGroup::new()
                        .label("Commands")
                        .items(command_items.clone()),
                );
                *sections.borrow_mut() = layout;

                let sections = sections.clone();
                let workspace = workspace.clone();
                content.child(
                    command
                        .empty(|state, _, cx| {
                            let muted = cx.theme().muted_foreground;
                            v_flex()
                                .py_8()
                                .gap_1()
                                .items_center()
                                .text_sm()
                                .child(format!("Nothing matches “{}”", state.query(cx).trim()))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(muted)
                                        .child("Type user@host to add it as a new host."),
                                )
                        })
                        .footer(|state, _, cx| {
                            let theme = cx.theme();
                            let count = state.matched_count();
                            h_flex()
                                .px_3()
                                .py_2()
                                .gap_4()
                                .border_t_1()
                                .border_color(theme.border)
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(hint("↑↓", "Navigate", cx))
                                .child(hint("↵", "Open", cx))
                                .child(hint("esc", "Close", cx))
                                .child(div().flex_1())
                                .child(match count {
                                    1 => "1 result".to_string(),
                                    n => format!("{n} results"),
                                })
                        })
                        .on_confirm(move |index, window, cx| {
                            let Some(choice) = choice_at(index, &sections.borrow()) else {
                                return;
                            };
                            window.close_dialog(cx);
                            workspace
                                .update(cx, |workspace, cx| workspace.run(choice, window, cx))
                                .ok();
                        }),
                )
            })
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_paths_map_to_the_rendered_sections() {
        let host = HostId::new();
        let target = SshTarget::parse("deploy@web.example.com").unwrap();
        let sections: Sections = vec![
            vec![PaletteChoice::AddHost(target.clone())],
            vec![PaletteChoice::Host(host)],
            PaletteCommand::ALL
                .into_iter()
                .map(PaletteChoice::Command)
                .collect(),
        ];
        assert_eq!(
            choice_at(IndexPath::default().section(0).row(0), &sections),
            Some(PaletteChoice::AddHost(target))
        );
        assert_eq!(
            choice_at(IndexPath::default().section(1).row(0), &sections),
            Some(PaletteChoice::Host(host))
        );
        assert_eq!(
            choice_at(IndexPath::default().section(2).row(0), &sections),
            Some(PaletteChoice::Command(PaletteCommand::NewHost))
        );
        assert_eq!(
            choice_at(IndexPath::default().section(1).row(1), &sections),
            None
        );
        assert_eq!(
            choice_at(IndexPath::default().section(3).row(0), &sections),
            None
        );
    }

    #[test]
    fn typed_targets_read_back_as_typed() {
        let label = |s: &str| target_label(&SshTarget::parse(s).unwrap());
        assert_eq!(label("deploy@web.example.com"), "deploy@web.example.com");
        assert_eq!(label("ssh -p 2222 root@10.0.0.1"), "root@10.0.0.1:2222");
        assert_eq!(label("ssh web.example.com:22"), "web.example.com");
    }
}
