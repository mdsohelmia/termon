//! The ⌘K command palette: every host and every app command in one search.
//!
//! Hosts always come first (favorites on top), then a typed destination such
//! as `deploy@web.example.com:2222` as a row that opens the new host sheet
//! filled in, then the focused terminal's snippets, then commands.
//!
//! Items carry no GPUI action. The palette lives in a dialog layer outside the
//! workspace's element tree, so a dispatched action would not reach the
//! workspace's handlers; instead each render records which choice sits at
//! which index path, and the confirmed path is mapped back and run directly
//! after the dialog closes.

use std::{cell::RefCell, rc::Rc};

use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, IndexPath, Sizable as _, StyledExt as _, WindowExt as _,
    command::{CommandGroup, CommandItem},
    h_flex,
    kbd::Kbd,
    v_flex,
};
use gpui_kit::{
    Action, App, IntoElement, ParentElement as _, SharedString, Styled as _, WeakEntity, Window,
    div, prelude::FluentBuilder as _, px,
};
use termon_hosts::{Host, HostId, SshTarget};

use super::{Destination, Workspace};
use crate::actions::{NewGroup, NewHost, ToggleTheme, WORKSPACE_CONTEXT};
use crate::hosts::HostStore;
use crate::picker::open_command_picker;

/// An app command offered by the palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PaletteCommand {
    NewHost,
    NewGroup,
    /// Open a sidebar destination.
    Go(Destination),
    ToggleTheme,
    ShowCards,
    ShowList,
    ImportKey,
    GenerateKey,
    NewSnippet,
    RunSnippet,
    ImportOpenSsh,
    CopyKeyToServer,
}

/// How the palette offers a command.
struct CommandSpec {
    label: &'static str,
    /// Extra words that should find the command.
    keywords: &'static [&'static str],
    icon: Icon,
    /// The action whose key binding is shown as the row's hint.
    shortcut: Option<Box<dyn Action>>,
}

impl CommandSpec {
    fn new(
        label: &'static str,
        keywords: &'static [&'static str],
        icon: Icon,
        shortcut: Option<Box<dyn Action>>,
    ) -> Self {
        Self {
            label,
            keywords,
            icon,
            shortcut,
        }
    }
}

impl PaletteCommand {
    const ALL: [PaletteCommand; 18] = [
        PaletteCommand::NewHost,
        PaletteCommand::NewGroup,
        PaletteCommand::RunSnippet,
        PaletteCommand::NewSnippet,
        PaletteCommand::ImportKey,
        PaletteCommand::GenerateKey,
        PaletteCommand::CopyKeyToServer,
        PaletteCommand::ImportOpenSsh,
        PaletteCommand::Go(Destination::Hosts),
        PaletteCommand::Go(Destination::Favorites),
        PaletteCommand::Go(Destination::Keys),
        PaletteCommand::Go(Destination::Files),
        PaletteCommand::Go(Destination::Snippets),
        PaletteCommand::Go(Destination::Fleet),
        PaletteCommand::Go(Destination::Settings),
        PaletteCommand::ToggleTheme,
        PaletteCommand::ShowCards,
        PaletteCommand::ShowList,
    ];

    fn spec(self) -> CommandSpec {
        let spec = CommandSpec::new;
        let key_round = || Icon::new(gpui_kit::assets::IconName::KeyRound);
        let terminal = || Icon::new(gpui_kit::assets::IconName::SquareTerminal);
        match self {
            PaletteCommand::NewHost => spec(
                "New host…",
                &["add", "create", "server"],
                Icon::new(IconName::Plus),
                Some(Box::new(NewHost)),
            ),
            PaletteCommand::NewGroup => spec(
                "New group…",
                &["add", "create", "folder"],
                Icon::new(gpui_kit::assets::IconName::FolderPlus),
                Some(Box::new(NewGroup)),
            ),
            PaletteCommand::Go(destination) => {
                let (label, keywords): (_, &[_]) = match destination {
                    Destination::Hosts => ("Go to hosts", &["servers", "library"]),
                    Destination::Favorites => ("Go to favorites", &["starred"]),
                    Destination::Keys => ("Go to keys", &["ssh", "identities", "credentials"]),
                    Destination::Files => (
                        "Go to SFTP",
                        &["files", "transfer", "upload", "download", "scp"],
                    ),
                    Destination::Snippets => ("Go to snippets", &["commands", "saved", "scripts"]),
                    Destination::Fleet => (
                        "Go to fleet agent",
                        &["ai", "claude", "servers", "many", "investigate"],
                    ),
                    Destination::Settings => ("Open settings", &["preferences", "config"]),
                };
                spec(
                    label,
                    keywords,
                    destination.icon(),
                    Some(destination.action()),
                )
            }
            PaletteCommand::ToggleTheme => spec(
                "Switch light / dark theme",
                &["dark", "light", "appearance", "mode"],
                Icon::new(IconName::Moon),
                Some(Box::new(ToggleTheme)),
            ),
            PaletteCommand::ShowCards => spec(
                "Show hosts as cards",
                &["grid", "layout", "view"],
                Icon::new(IconName::LayoutDashboard),
                None,
            ),
            PaletteCommand::ShowList => spec(
                "Show hosts as list",
                &["rows", "layout", "view"],
                Icon::new(IconName::Menu),
                None,
            ),
            PaletteCommand::ImportKey => spec(
                "Import SSH key…",
                &["add", "private", "id_ed25519", "id_rsa"],
                Icon::new(IconName::FolderOpen),
                None,
            ),
            PaletteCommand::GenerateKey => spec(
                "Generate SSH key…",
                &["create", "new", "ed25519", "keygen"],
                key_round(),
                None,
            ),
            PaletteCommand::NewSnippet => spec(
                "New snippet…",
                &["add", "create", "command", "save"],
                Icon::new(IconName::Plus),
                None,
            ),
            PaletteCommand::RunSnippet => spec(
                "Run snippet…",
                &["command", "paste", "type", "execute"],
                terminal(),
                Some(Box::new(crate::snippets::RunSnippet)),
            ),
            PaletteCommand::ImportOpenSsh => spec(
                "Import hosts from OpenSSH…",
                &["ssh_config", "~/.ssh/config", "known_hosts", "migrate"],
                Icon::new(IconName::FolderOpen),
                None,
            ),
            PaletteCommand::CopyKeyToServer => spec(
                "Copy public key to server…",
                &["ssh-copy-id", "authorized_keys", "install", "authorize"],
                key_round(),
                None,
            ),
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
    let CommandSpec {
        label, keywords, ..
    } = command.spec();
    CommandItem::new()
        .label(label)
        .keywords(keywords.iter().copied())
        .child(move |window, cx| {
            let CommandSpec { icon, shortcut, .. } = command.spec();
            let hint = shortcut.and_then(|action| {
                Kbd::binding_for_action(&*action, Some(WORKSPACE_CONTEXT), window)
            });
            h_flex()
                .w_full()
                .gap_2()
                .child(muted_icon(icon, cx))
                .child(div().flex_1().text_sm().child(label))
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

/// A small keycap for the footer hints: a veil fill, no border.
fn keycap(key: &'static str, cx: &App) -> impl IntoElement {
    div()
        .px_1()
        .min_w(px(18.))
        .flex()
        .justify_center()
        .rounded(crate::theme::tokens::RADIUS_XS)
        .bg(crate::theme::colors::colors(cx).veil)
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
    open_command_picker(
        "Search hosts and commands, or type user@host to add one",
        "Command palette",
        window,
        cx,
        move |mut command, state, _, cx| {
            let query = state.read(cx).query(cx);
            let target = SshTarget::parse(query.trim());

            // Rebuilt each render so the typed-destination row can come and go.
            // Hosts always lead: an existing host beats adding one or a snippet.
            let mut layout: Sections = Vec::new();
            if !host_items.is_empty() {
                layout.push(host_ids.iter().copied().map(PaletteChoice::Host).collect());
                command =
                    command.group(CommandGroup::new().label("Hosts").items(host_items.clone()));
            }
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
                        .border_color(crate::theme::colors::colors(cx).divider)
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
                })
        },
    );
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
