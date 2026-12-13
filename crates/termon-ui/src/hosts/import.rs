//! "Import from OpenSSH": pick hosts from `~/.ssh/config` and trust the
//! server keys in `~/.ssh/known_hosts`. Both files are only read.

use std::collections::BTreeSet;
use std::path::PathBuf;

use gpui_kit::TestSupportExt as _;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, WindowExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    notification::Notification,
    scroll::ScrollableElement as _,
    spinner::Spinner,
    tag::Tag,
    v_flex,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, DefiniteLength, Entity, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, Styled as _, Window, div,
    prelude::FluentBuilder as _, rems,
};
use termon_core::{ImportPreview, ImportResult};

use super::HostStore;

enum State {
    Loading,
    Ready(ImportPreview),
    Failed(SharedString),
}

pub(crate) struct ImportSheet {
    state: State,
    /// Indexes of the config hosts to import.
    chosen: BTreeSet<usize>,
    trust_keys: bool,
    importing: bool,
    error: Option<SharedString>,
}

impl ImportSheet {
    fn new(ssh_dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let preview = crate::core(cx).openssh_import().preview(ssh_dir);
        cx.spawn_in(window, async move |this, cx| {
            let result = preview.await;
            this.update(cx, |sheet, cx| {
                match result {
                    Ok(preview) => {
                        // Everything not saved yet starts ticked.
                        sheet.chosen = preview
                            .hosts
                            .iter()
                            .flatten()
                            .enumerate()
                            .filter(|(_, c)| !c.saved)
                            .map(|(i, _)| i)
                            .collect();
                        sheet.state = State::Ready(preview);
                    }
                    Err(error) => sheet.state = State::Failed(error.to_string().into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        Self {
            state: State::Loading,
            chosen: BTreeSet::new(),
            trust_keys: true,
            importing: false,
            error: None,
        }
    }

    fn key_count(&self) -> usize {
        match &self.state {
            State::Ready(preview) => preview.known_hosts.as_ref().map_or(0, |s| s.entries.len()),
            _ => 0,
        }
    }

    fn can_import(&self) -> bool {
        !self.importing
            && matches!(self.state, State::Ready(_))
            && (!self.chosen.is_empty() || (self.trust_keys && self.key_count() > 0))
    }

    pub(crate) fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let State::Ready(preview) = &self.state else {
            return;
        };
        if !self.can_import() {
            return;
        }
        let hosts = preview
            .hosts
            .iter()
            .flatten()
            .enumerate()
            .filter(|(i, c)| self.chosen.contains(i) && !c.saved)
            .map(|(_, c)| c.host.draft())
            .collect();
        let keys = match (&preview.known_hosts, self.trust_keys) {
            (Some(scan), true) => scan.entries.clone(),
            _ => Vec::new(),
        };
        self.importing = true;
        self.error = None;
        cx.notify();
        let task = crate::core(cx).openssh_import().import(hosts, keys);
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |sheet, window, cx| {
                sheet.importing = false;
                match result {
                    Ok(result) => {
                        HostStore::global(cx).update(cx, |store, cx| store.reload(cx));
                        window.close_sheet(cx);
                        window.push_notification(Notification::success(summary(&result)), cx);
                    }
                    Err(error) => sheet.error = Some(error.to_string().into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn render_hosts(&self, preview: &ImportPreview, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let Some(hosts) = &preview.hosts else {
            return div()
                .text_xs()
                .text_color(muted)
                .child("There’s no ~/.ssh/config file.")
                .into_any_element();
        };
        if hosts.is_empty() {
            return div()
                .text_xs()
                .text_color(muted)
                .child("~/.ssh/config names no hosts (only patterns like Host *).")
                .into_any_element();
        }
        v_flex()
            .id("import-hosts")
            .max_h(rems(18.))
            .overflow_y_scrollbar()
            .gap_1p5()
            .children(hosts.iter().enumerate().map(|(i, candidate)| {
                let host = &candidate.host;
                let mut address = String::new();
                if let Some(user) = &host.user {
                    address.push_str(user);
                    address.push('@');
                }
                address.push_str(&host.hostname);
                if host.port != 22 {
                    address.push_str(&format!(":{}", host.port));
                }
                v_flex()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Checkbox::new(SharedString::from(format!("import-host-{i}")))
                                    .label(host.alias.clone())
                                    .checked(self.chosen.contains(&i) && !candidate.saved)
                                    .disabled(candidate.saved)
                                    .on_change(cx.listener(move |this, checked: &bool, _, cx| {
                                        if *checked {
                                            this.chosen.insert(i);
                                        } else {
                                            this.chosen.remove(&i);
                                        }
                                        cx.notify();
                                    })),
                            )
                            .when(candidate.saved, |this| {
                                this.child(Tag::secondary().small().child("Already saved"))
                            }),
                    )
                    .child(
                        div()
                            .pl_6()
                            .text_xs()
                            .text_color(muted)
                            .font_family(cx.theme().mono_font_family.clone())
                            .child(address),
                    )
                    .when_some(host.proxy.clone(), |this, proxy| {
                        this.child(div().pl_6().text_xs().text_color(cx.theme().warning).child(
                            format!("Goes through “{proxy}”, which Termon can’t do yet."),
                        ))
                    })
            }))
            .into_any_element()
    }

    fn render_keys(&self, preview: &ImportPreview, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let Some(scan) = &preview.known_hosts else {
            return div()
                .text_xs()
                .text_color(muted)
                .child("There’s no ~/.ssh/known_hosts file.")
                .into_any_element();
        };
        let count = scan.entries.len();
        let mut notes = vec!["A key Termon already has for a server is never replaced.".to_owned()];
        if scan.hashed > 0 {
            notes.push(format!(
                "{} hashed {} can’t be read back, so {} skipped.",
                scan.hashed,
                if scan.hashed == 1 { "entry" } else { "entries" },
                if scan.hashed == 1 {
                    "it’s"
                } else {
                    "they’re"
                },
            ));
        }
        v_flex()
            .gap_1()
            .child(
                Checkbox::new("import-trust-keys")
                    .label(match count {
                        1 => "Trust the 1 server key in ~/.ssh/known_hosts".to_string(),
                        n => format!("Trust the {n} server keys in ~/.ssh/known_hosts"),
                    })
                    .checked(self.trust_keys && count > 0)
                    .disabled(count == 0)
                    .on_change(cx.listener(|this, checked: &bool, _, cx| {
                        this.trust_keys = *checked;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .id("import-keys-note")
                    .test_support()
                    .pl_6()
                    .text_xs()
                    .text_color(muted)
                    .child(notes.join(" ")),
            )
            .into_any_element()
    }
}

/// "Imported 2 hosts and 5 server keys." and anything kept.
fn summary(result: &ImportResult) -> String {
    let plural = |n: usize, one: &str, many: &str| {
        if n == 1 {
            format!("1 {one}")
        } else {
            format!("{n} {many}")
        }
    };
    let mut parts = Vec::new();
    if result.hosts_added > 0 {
        parts.push(plural(result.hosts_added, "host", "hosts"));
    }
    if result.keys_added > 0 {
        parts.push(plural(result.keys_added, "server key", "server keys"));
    }
    let mut text = if parts.is_empty() {
        "Nothing new to import.".to_owned()
    } else {
        format!("Imported {}.", parts.join(" and "))
    };
    if result.keys_kept > 0 {
        text.push_str(&format!(
            " {} already had a different key in Termon; it was kept.",
            plural(result.keys_kept, "server", "servers")
        ));
    }
    text
}

impl Render for ImportSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let sections = match &self.state {
            State::Ready(preview) => {
                let preview = preview.clone();
                Some((
                    self.render_hosts(&preview, cx),
                    self.render_keys(&preview, cx),
                ))
            }
            _ => None,
        };
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let fill = crate::theme::colors::colors(cx).veil;
        let card = || {
            v_flex()
                .gap_2()
                .p_3()
                .rounded(crate::theme::tokens::RADIUS_CARD)
                // Inside a sheet, a fill step groups the fields; a border
                // would box them in twice.
                .bg(fill)
        };
        let heading = |title: &'static str| {
            div()
                .text_xs()
                .font_medium()
                .text_color(muted)
                .child(title.to_uppercase())
        };
        let body: AnyElement = match &self.state {
            State::Loading => h_flex()
                .p_6()
                .justify_center()
                .child(Spinner::new())
                .into_any_element(),
            State::Failed(error) => Alert::error("import-failed", error.clone())
                .title("Couldn’t read your OpenSSH files")
                .into_any_element(),
            State::Ready(_) => {
                let (hosts, keys) = sections.expect("built above when ready");
                v_flex()
                    .gap_3()
                    .child(
                        card()
                            .child(heading("Hosts from ~/.ssh/config"))
                            .child(hosts),
                    )
                    .child(card().child(heading("Server keys")).child(keys))
                    .into_any_element()
            }
        };
        v_flex()
            .gap_3()
            .pb_4()
            .when_some(self.error.clone(), |this, error| {
                this.child(Alert::error("import-error", error).title("Couldn’t import"))
            })
            .child(body)
            .child(div().text_xs().text_color(muted).child(
                "Your OpenSSH files are only read, never changed. Keys named by IdentityFile \
                 aren’t copied: import them on the Keys page.",
            ))
    }
}

/// Opens the import sheet for `~/.ssh`.
pub(crate) fn open_openssh_import(window: &mut Window, cx: &mut App) {
    let Some(home) = std::env::home_dir() else {
        window.push_notification(Notification::error("Couldn’t find your home folder."), cx);
        return;
    };
    open_openssh_import_from(home.join(".ssh"), window, cx);
}

/// Opens the import sheet for the OpenSSH files in `ssh_dir`.
pub(crate) fn open_openssh_import_from(
    ssh_dir: PathBuf,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ImportSheet> {
    let sheet = cx.new(|cx| ImportSheet::new(ssh_dir, window, cx));
    window.open_sheet(cx, {
        let sheet = sheet.clone();
        move |s, _, cx| {
            let (importing, ready) = {
                let sheet = sheet.read(cx);
                (sheet.importing, sheet.can_import())
            };
            s.title(h_flex().font_medium().child("Import from OpenSSH"))
                .size(DefiniteLength::Absolute(rems(30.).into()))
                .overlay_closable(false)
                .child(sheet.clone())
                .footer(
                    h_flex().w_full().child(
                        Button::new("import-save")
                            .primary()
                            .rounded_full()
                            .flex_1()
                            .label("Import")
                            .loading(importing)
                            .disabled(!ready)
                            .on_click({
                                let sheet = sheet.clone();
                                move |_, window, cx| {
                                    sheet.update(cx, |sheet, cx| sheet.submit(window, cx))
                                }
                            }),
                    ),
                )
        }
    });
    sheet
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_summary_says_what_happened() {
        let result = ImportResult {
            hosts_added: 2,
            keys_added: 1,
            keys_already_saved: 3,
            keys_kept: 1,
        };
        assert_eq!(
            summary(&result),
            "Imported 2 hosts and 1 server key. 1 server already had a different key in \
             Termon; it was kept."
        );
        assert_eq!(summary(&ImportResult::default()), "Nothing new to import.");
    }
}
