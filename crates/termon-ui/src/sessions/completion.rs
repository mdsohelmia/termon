//! What completion fetches from the server, in the background: folder
//! listings over an SFTP session of its own, and allow-listed read-only
//! queries on channels of their own (never in the user's shell). Also
//! types the shell-integration hook when that's turned on.

use std::time::Duration;

use gpui_kit::{AsyncApp, Context, WeakEntity};
use termon_core::{EntryKind as FileKind, RemoteFiles, RemotePath, SessionInput};
use termon_suggest::remote::{MAX_ENTRIES, QUERY_LIMIT, QUERY_TIMEOUT};
use termon_suggest::{Dialect, Entry, EntryKind, Source};

use super::SessionView;

/// Completion's own SFTP session.
#[derive(Default)]
enum Files {
    #[default]
    Closed,
    /// Opening; these folders wait for it.
    Opening(Vec<String>),
    Open(RemoteFiles),
    /// The server refused SFTP: folders aren't listed on this connection.
    Failed,
}

/// Fetching state for one terminal.
#[derive(Default)]
pub(super) struct Fetcher {
    files: Files,
    /// The shell to type the integration hook for, once its name is known.
    hook: Option<Dialect>,
    /// Counts connections; answers for an older one are dropped.
    generation: u64,
}

impl SessionView {
    /// A new shell: start over, and find out which shell it is if the hook
    /// is wanted.
    pub(super) fn completion_connected(&mut self, cx: &mut Context<Self>) {
        let fetcher = &mut self.fetcher;
        fetcher.generation += 1;
        fetcher.files = Files::Closed;
        fetcher.hook = None;
        let settings = crate::settings::SettingsModel::global(cx)
            .read(cx)
            .settings()
            .terminal
            .clone();
        let Some(input) = self.input.clone() else {
            return;
        };
        // The login shell's name, to type the right hook (nothing for
        // shells it doesn't know, such as fish).
        let generation = fetcher.generation;
        let task = input.run_command(
            Dialect::LOGIN_SHELL_QUERY.to_owned(),
            64,
            Duration::from_secs(QUERY_TIMEOUT),
        );
        cx.spawn(async move |this, cx| {
            let Ok(output) = task.await else { return };
            let name = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            let Some(dialect) = Dialect::from_name(&name) else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if this.fetcher.generation != generation {
                    return;
                }
                this.prompt.set_dialect(dialect);
                if settings.suggestions && settings.shell_integration {
                    this.fetcher.hook = Some(dialect);
                    this.type_hook(cx);
                }
            });
        })
        .detach();
    }

    /// Types the integration hook once the shell is at an empty prompt.
    pub(super) fn type_hook(&mut self, cx: &mut Context<Self>) {
        let Some(dialect) = self.fetcher.hook else {
            return;
        };
        if !self.prompt.ready_for_hook(&self.terminal) {
            return;
        }
        let hook = dialect.integration_hook();
        if let (Some(input), Some(shell)) = (&self.input, self.shell)
            && input.write(shell, hook.as_bytes().to_vec())
        {
            self.fetcher.hook = None;
            self.prompt
                .hook_typed(&self.terminal, hook.trim_end().chars().count());
            cx.notify();
        }
    }

    /// Fetches `sources` in the background; each result goes into the
    /// prompt's cache and refreshes the menu.
    pub(super) fn fetch(&mut self, sources: Vec<Source>, cx: &mut Context<Self>) {
        let Some(input) = self.input.clone() else {
            return;
        };
        for source in sources {
            match source {
                Source::Folder(path) => self.list(path, &input, cx),
                Source::Query { query, cwd } => {
                    let task = input.run_command(
                        query.command_line(cwd.as_deref()),
                        QUERY_LIMIT,
                        Duration::from_secs(QUERY_TIMEOUT),
                    );
                    let generation = self.fetcher.generation;
                    cx.spawn(async move |this, cx| {
                        // A failure (no git here, no docker) is an empty
                        // answer, kept until it goes stale.
                        let entries = match task.await {
                            Ok(output) => query.parse(&String::from_utf8_lossy(&output.stdout)),
                            Err(error) => {
                                tracing::debug!(?query, %error, "completion query failed");
                                Vec::new()
                            }
                        };
                        deliver(&this, cx, generation, Source::Query { query, cwd }, entries);
                    })
                    .detach();
                }
            }
        }
    }

    /// Lists a folder, opening the SFTP session first if needed.
    fn list(&mut self, path: String, input: &SessionInput, cx: &mut Context<Self>) {
        let generation = self.fetcher.generation;
        match &mut self.fetcher.files {
            Files::Open(files) => {
                let files = files.clone();
                cx.spawn(async move |this, cx| {
                    let entries = list(&files, &path).await;
                    deliver(&this, cx, generation, Source::Folder(path), entries);
                })
                .detach();
            }
            Files::Opening(waiting) => waiting.push(path),
            Files::Failed => {
                self.prompt.fill(Source::Folder(path), Vec::new());
            }
            Files::Closed => {
                self.fetcher.files = Files::Opening(vec![path]);
                let open = input.open_files();
                cx.spawn(async move |this, cx| {
                    let opened = open.await;
                    let home = match &opened {
                        Ok(files) => files.home().await.ok(),
                        Err(_) => None,
                    };
                    let _ = this.update(cx, |this, cx| {
                        if this.fetcher.generation != generation {
                            return;
                        }
                        let waiting = match std::mem::take(&mut this.fetcher.files) {
                            Files::Opening(waiting) => waiting,
                            _ => Vec::new(),
                        };
                        match opened {
                            Ok(files) => {
                                if let Some(home) = home {
                                    this.prompt.set_home(home.as_str().to_owned());
                                }
                                this.fetcher.files = Files::Open(files);
                                let input = this.input.clone();
                                if let Some(input) = input {
                                    for path in waiting {
                                        this.list(path, &input, cx);
                                    }
                                }
                            }
                            Err(error) => {
                                tracing::debug!(%error, "completion can't list folders");
                                this.fetcher.files = Files::Failed;
                                for path in waiting {
                                    this.prompt.fill(Source::Folder(path), Vec::new());
                                }
                            }
                        }
                        this.refresh_completion(cx);
                    });
                })
                .detach();
            }
        }
    }
}

/// A folder's entries for completion; none if it can't be listed.
async fn list(files: &RemoteFiles, path: &str) -> Vec<Entry> {
    let Some(dir) = RemotePath::parse(path) else {
        return Vec::new();
    };
    match files.list(dir).await {
        Ok(listing) => listing
            .into_iter()
            .filter(|e| termon_suggest::remote::usable(&e.name))
            .take(MAX_ENTRIES)
            .map(|e| Entry {
                value: e.name,
                description: None,
                kind: match e.kind {
                    FileKind::Folder => EntryKind::Folder,
                    FileKind::File | FileKind::Other => EntryKind::File,
                },
            })
            .collect(),
        Err(_) => Vec::new(),
    }
}

/// Hands fetched data to the view, unless it's for an older connection.
fn deliver(
    this: &WeakEntity<SessionView>,
    cx: &mut AsyncApp,
    generation: u64,
    source: Source,
    entries: Vec<Entry>,
) {
    let _ = this.update(cx, |this, cx| {
        if this.fetcher.generation == generation {
            this.prompt.fill(source, entries);
            this.refresh_completion(cx);
        }
    });
}
