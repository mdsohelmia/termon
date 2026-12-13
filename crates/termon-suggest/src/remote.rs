//! What completion needs from the server, and how it's fetched.
//!
//! Two kinds of data, both read-only: a folder's entries, listed over SFTP,
//! and the output of a fixed [`RemoteQuery`]. Queries are an allow-list:
//! each is a constant command line, and the only thing that varies is the
//! folder it runs in, which is single-quoted. Nothing typed at the prompt
//! ever reaches a command line, and nothing runs locally.

/// Data completion can use, fetched by the caller and handed back through
/// [`crate::Data`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Source {
    /// The entries of a folder on the server (an absolute path ending in
    /// `/`), listed over SFTP.
    Folder(String),
    /// A fixed query, run in `cwd` when the query depends on the folder.
    Query {
        query: RemoteQuery,
        cwd: Option<String>,
    },
}

impl Source {
    /// How long fetched data stays fresh, in seconds.
    pub fn fresh_for(&self) -> u64 {
        match self {
            Self::Folder(_) => 10,
            Self::Query { query, .. } => query.fresh_for(),
        }
    }

    /// Changes when commands run (files, branches, containers): dropped
    /// from a cache after each command.
    pub fn volatile(&self) -> bool {
        match self {
            Self::Folder(_) => true,
            Self::Query { query, .. } => query.fresh_for() <= 60,
        }
    }
}

/// One thing fetched: a file, a branch, a container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub value: String,
    pub description: Option<String>,
    pub kind: EntryKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EntryKind {
    #[default]
    Plain,
    Folder,
    File,
}

impl Entry {
    pub fn plain(value: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            description: None,
            kind: EntryKind::Plain,
        }
    }

    fn described(value: &str, description: &str) -> Self {
        let description = description.trim();
        Self {
            value: value.to_owned(),
            description: (!description.is_empty()).then(|| clip(description, 80)),
            kind: EntryKind::Plain,
        }
    }
}

/// Longest value kept from a listing or query.
pub const MAX_VALUE: usize = 256;
/// Most entries kept from one listing or query.
pub const MAX_ENTRIES: usize = 5000;
/// Most output read from one query.
pub const QUERY_LIMIT: usize = 256 * 1024;
/// How long a query may run, in seconds.
pub const QUERY_TIMEOUT: u64 = 3;

/// Whether `value` is fit to offer: not empty, not huge, no control
/// characters (which could drive the terminal when typed back).
pub fn usable(value: &str) -> bool {
    !value.is_empty() && value.len() <= MAX_VALUE && !value.chars().any(char::is_control)
}

/// The allow-listed queries. Each has a name for completion specs
/// (`"generator": "git-branches"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RemoteQuery {
    /// Programs on `PATH`.
    Commands,
    GitBranches,
    GitTags,
    GitRemotes,
    /// Files with changes, for `git add` and `git restore`.
    GitChanged,
    DockerContainers,
    DockerImages,
    DockerNetworks,
    DockerVolumes,
    ComposeServices,
    SystemdUnits,
    /// Host aliases from the server's SSH config.
    SshHosts,
    Users,
    Groups,
    /// Process ids, described by their command.
    Pids,
    ProcessNames,
}

impl RemoteQuery {
    pub const ALL: [Self; 16] = [
        Self::Commands,
        Self::GitBranches,
        Self::GitTags,
        Self::GitRemotes,
        Self::GitChanged,
        Self::DockerContainers,
        Self::DockerImages,
        Self::DockerNetworks,
        Self::DockerVolumes,
        Self::ComposeServices,
        Self::SystemdUnits,
        Self::SshHosts,
        Self::Users,
        Self::Groups,
        Self::Pids,
        Self::ProcessNames,
    ];

    /// Runs in the shell's folder (and isn't asked without one).
    pub fn uses_cwd(self) -> bool {
        matches!(
            self,
            Self::GitBranches
                | Self::GitTags
                | Self::GitRemotes
                | Self::GitChanged
                | Self::ComposeServices
        )
    }

    fn fresh_for(self) -> u64 {
        match self {
            Self::Pids | Self::ProcessNames => 5,
            Self::GitChanged | Self::DockerContainers => 10,
            Self::GitBranches | Self::GitTags | Self::GitRemotes => 30,
            Self::DockerImages
            | Self::DockerNetworks
            | Self::DockerVolumes
            | Self::ComposeServices
            | Self::SystemdUnits => 60,
            Self::SshHosts => 300,
            Self::Commands | Self::Users | Self::Groups => 600,
        }
    }

    /// The fixed script; `sh` runs it.
    fn script(self) -> &'static str {
        match self {
            Self::Commands => {
                "IFS=:; for d in $PATH; do [ -d \"$d\" ] && ls -1 \"$d\"; done | sort -u | head -n 5000"
            }
            Self::GitBranches => {
                "git for-each-ref --sort=-committerdate --format='%(refname:short)' refs/heads refs/remotes | head -n 2000"
            }
            Self::GitTags => "git tag --sort=-creatordate | head -n 2000",
            Self::GitRemotes => "git remote",
            Self::GitChanged => {
                "git --no-optional-locks -c core.quotePath=false status --porcelain | head -n 2000"
            }
            Self::DockerContainers => {
                "docker ps -a --format '{{.Names}}\t{{.Image}} · {{.Status}}' | head -n 1000"
            }
            Self::DockerImages => {
                "docker images --format '{{.Repository}}:{{.Tag}}\t{{.Size}}' | head -n 1000"
            }
            Self::DockerNetworks => "docker network ls --format '{{.Name}}\t{{.Driver}}'",
            Self::DockerVolumes => "docker volume ls --format '{{.Name}}\t{{.Driver}}'",
            Self::ComposeServices => "docker compose config --services",
            Self::SystemdUnits => {
                "{ systemctl list-units --all --no-legend --no-pager --plain; systemctl list-unit-files --no-legend --no-pager; } | head -n 6000"
            }
            Self::SshHosts => "cat ~/.ssh/config /etc/ssh/ssh_config | head -c 262144",
            Self::Users => "{ getent passwd || cat /etc/passwd; } | head -n 5000",
            Self::Groups => "{ getent group || cat /etc/group; } | head -n 5000",
            Self::Pids | Self::ProcessNames => "ps -eo pid=,comm= | head -n 3000",
        }
    }

    /// The command line for the server: the script under `sh` with the C
    /// locale and errors discarded, in `cwd` when the query uses one.
    pub fn command_line(self, cwd: Option<&str>) -> String {
        let script = match cwd.filter(|_| self.uses_cwd()) {
            Some(cwd) => format!("cd -- {} && {}", quote(cwd), self.script()),
            None => self.script().to_owned(),
        };
        format!("LC_ALL=C sh -c {} 2>/dev/null", quote(&script))
    }

    /// The entries in the query's output.
    pub fn parse(self, output: &str) -> Vec<Entry> {
        let lines = output.lines().map(str::trim_end);
        let mut entries: Vec<Entry> = match self {
            Self::Commands | Self::GitBranches | Self::GitTags | Self::GitRemotes => lines
                .map(str::trim)
                .filter(|l| !l.ends_with("/HEAD"))
                .map(Entry::plain)
                .collect(),
            Self::ComposeServices => lines.map(str::trim).map(Entry::plain).collect(),
            Self::GitChanged => lines
                .filter_map(|l| {
                    let (state, path) = (l.get(..2)?, l.get(3..)?);
                    // A rename shows `old -> new`.
                    let path = path.rsplit(" -> ").next()?;
                    Some(Entry::described(path.trim_matches('"'), git_state(state)))
                })
                .collect(),
            Self::DockerContainers
            | Self::DockerImages
            | Self::DockerNetworks
            | Self::DockerVolumes => lines
                .filter_map(|l| {
                    let (name, about) = l.split_once('\t').unwrap_or((l, ""));
                    (!name.contains("<none>")).then(|| Entry::described(name, about))
                })
                .collect(),
            Self::SystemdUnits => lines
                .filter_map(|l| {
                    let fields: Vec<&str> = l.split_whitespace().collect();
                    let name = *fields.first()?;
                    // list-units: UNIT LOAD ACTIVE SUB DESCRIPTION…;
                    // list-unit-files: UNIT STATE [PRESET].
                    let about = if fields.len() >= 5 {
                        fields[4..].join(" ")
                    } else {
                        fields.get(1).copied().unwrap_or_default().to_owned()
                    };
                    name.contains('.').then(|| Entry::described(name, &about))
                })
                .collect(),
            Self::SshHosts => lines
                .filter_map(|l| {
                    let l = l.trim();
                    let (key, rest) = l.split_once(|c: char| c.is_whitespace() || c == '=')?;
                    key.eq_ignore_ascii_case("host").then_some(rest)
                })
                .flat_map(str::split_whitespace)
                .filter(|h| !h.contains(['*', '?', '!']))
                .map(Entry::plain)
                .collect(),
            Self::Users | Self::Groups => lines
                .filter_map(|l| {
                    let fields: Vec<&str> = l.split(':').collect();
                    let name = *fields.first()?;
                    let about = match self {
                        Self::Users => fields
                            .get(4)
                            .and_then(|g| g.split(',').next())
                            .filter(|g| !g.is_empty())
                            .or(fields.get(5).copied())
                            .unwrap_or_default(),
                        _ => fields.get(3).copied().unwrap_or_default(),
                    };
                    Some(Entry::described(name, about))
                })
                .collect(),
            Self::Pids => lines
                .filter_map(|l| {
                    let (pid, name) = l.trim().split_once(char::is_whitespace)?;
                    Some(Entry::described(pid, name))
                })
                .collect(),
            Self::ProcessNames => lines
                .filter_map(|l| l.trim().split_once(char::is_whitespace))
                .map(|(_, name)| Entry::plain(name.trim()))
                .collect(),
        };
        let mut seen = std::collections::HashSet::new();
        entries.retain(|e| usable(&e.value) && seen.insert(e.value.clone()));
        entries.truncate(MAX_ENTRIES);
        entries
    }
}

fn git_state(state: &str) -> &'static str {
    match state.trim() {
        "??" => "untracked",
        s if s.starts_with('A') => "added",
        s if s.contains('D') => "deleted",
        s if s.starts_with('R') => "renamed",
        s if s.contains('U') => "conflict",
        _ => "modified",
    }
}

/// `text` as one single-quoted word for a POSIX shell.
pub fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

fn clip(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folder_is_the_only_thing_that_varies_and_it_is_quoted() {
        let cwd = "/srv/it's here; rm -rf /";
        let line = RemoteQuery::GitBranches.command_line(Some(cwd));
        // Read as the server's shell reads it: `sh -c SCRIPT`.
        let outer = crate::shell::parse(&line);
        assert_eq!(outer.words[..3], ["LC_ALL=C", "sh", "-c"]);
        let script = &outer.words[3];
        // And the script sees the folder as one word.
        let cd = crate::shell::parse(&format!("{} ", script.split(" && git").next().unwrap()));
        assert_eq!(cd.words, ["cd", "--", cwd]);
        // Queries that don't use the folder ignore it.
        assert_eq!(
            RemoteQuery::Users.command_line(Some("/x")),
            RemoteQuery::Users.command_line(None)
        );
        assert!(!RemoteQuery::Users.command_line(Some("/x")).contains("/x"));
    }

    #[test]
    fn every_query_has_a_fixed_script() {
        for query in RemoteQuery::ALL {
            let line = query.command_line(None);
            assert!(line.ends_with("2>/dev/null"), "{query:?}");
            // No query writes, deletes or changes anything.
            for word in [" rm ", ">", "kill", "restart", "stop", "install"] {
                assert!(!query.script().contains(word), "{query:?} has {word}");
            }
        }
    }

    #[test]
    fn parses_outputs() {
        let branches =
            RemoteQuery::GitBranches.parse("main\nfeature/x\norigin/HEAD\norigin/main\n");
        let values: Vec<_> = branches.iter().map(|e| e.value.as_str()).collect();
        assert_eq!(values, ["main", "feature/x", "origin/main"]);

        let changed = RemoteQuery::GitChanged.parse(" M src/a.rs\n?? new.txt\nR  old -> moved\n");
        assert_eq!(changed[0].description.as_deref(), Some("modified"));
        assert_eq!(changed[1].value, "new.txt");
        assert_eq!(changed[2].value, "moved");

        let units = RemoteQuery::SystemdUnits.parse(
            "nginx.service loaded active running A high performance web server\nnginx.service enabled enabled\nssh.socket disabled enabled\n",
        );
        assert_eq!(units.len(), 2);
        assert_eq!(
            units[0].description.as_deref(),
            Some("A high performance web server")
        );

        let hosts = RemoteQuery::SshHosts
            .parse("Host web-01 db\n  HostName 10.0.0.1\nHost *\nhost=bastion\n");
        let values: Vec<_> = hosts.iter().map(|e| e.value.as_str()).collect();
        assert_eq!(values, ["web-01", "db", "bastion"]);

        let users = RemoteQuery::Users
            .parse("root:x:0:0:root:/root:/bin/bash\ndeploy:x:1000:1000::/home/deploy:/bin/sh\n");
        assert_eq!(users[1].description.as_deref(), Some("/home/deploy"));

        let pids = RemoteQuery::Pids.parse("    1 systemd\n  812 nginx\n");
        assert_eq!(
            (pids[1].value.as_str(), pids[1].description.as_deref()),
            ("812", Some("nginx"))
        );

        let images = RemoteQuery::DockerImages.parse("nginx:latest\t180MB\n<none>:<none>\t1MB\n");
        assert_eq!(images.len(), 1);
    }

    #[test]
    fn drops_values_that_could_drive_the_terminal() {
        let entries = RemoteQuery::Commands.parse("ls\nev\x1bil\n\n");
        assert_eq!(entries, [Entry::plain("ls")]);
    }
}
