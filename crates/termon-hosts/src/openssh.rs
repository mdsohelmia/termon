//! Reading OpenSSH's own files, to import from them: hosts from
//! `~/.ssh/config` and trusted keys from `~/.ssh/known_hosts`. Read-only;
//! nothing here writes or changes those files.

use termon_keys::{PublicKeyInfo, normalize_host, parse_public_key};

use crate::{AuthMethod, HostDraft};

/// Most entries read from either file.
const MAX_ENTRIES: usize = 2000;

/// A host from `~/.ssh/config`, with the options Termon understands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigHost {
    /// The name after `Host`, as typed to `ssh`.
    pub alias: String,
    pub hostname: String,
    pub port: u16,
    pub user: Option<String>,
    /// The first `IdentityFile`, as written.
    pub identity_file: Option<String>,
    pub forward_agent: bool,
    /// `ProxyJump` or `ProxyCommand`, which Termon can't follow yet.
    pub proxy: Option<String>,
}

impl ConfigHost {
    /// A new-host form filled in from this entry.
    pub fn draft(&self) -> HostDraft {
        let mut notes = vec!["Imported from ~/.ssh/config.".to_owned()];
        if let Some(file) = &self.identity_file {
            notes.push(format!(
                "OpenSSH uses the key {file} here: import it on the Keys page, or load it into \
                 your SSH agent."
            ));
        }
        if let Some(proxy) = &self.proxy {
            notes.push(format!(
                "OpenSSH reaches this host through “{proxy}”, which Termon doesn’t do yet."
            ));
        }
        HostDraft {
            name: self.alias.clone(),
            hostname: self.hostname.clone(),
            port: self.port.to_string(),
            username: self.user.clone().unwrap_or_default(),
            auth_method: if self.identity_file.is_some() {
                AuthMethod::Agent
            } else {
                AuthMethod::default()
            },
            notes: notes.join("\n"),
            forward_agent: self.forward_agent,
            ..HostDraft::default()
        }
    }
}

/// `keyword args…` or `keyword=args…`, with quotes removed.
fn split_line(line: &str) -> Option<(String, Vec<String>)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let (keyword, rest) = match line.find(|c: char| c.is_whitespace() || c == '=') {
        Some(at) => (&line[..at], &line[at..]),
        None => (line, ""),
    };
    let rest = rest.trim_start();
    let rest = rest.strip_prefix('=').unwrap_or(rest);
    let mut args = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut started = false;
    for c in rest.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                started = true;
            }
            c if c.is_whitespace() && !quoted => {
                if started {
                    args.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            c => {
                current.push(c);
                started = true;
            }
        }
    }
    if started {
        args.push(current);
    }
    Some((keyword.to_ascii_lowercase(), args))
}

/// OpenSSH's `*` and `?` patterns, case-insensitively.
fn glob(pattern: &str, text: &str) -> bool {
    fn go(p: &[char], t: &[char]) -> bool {
        match (p.first(), t.first()) {
            (None, None) => true,
            (Some('*'), _) => go(&p[1..], t) || (!t.is_empty() && go(p, &t[1..])),
            (Some('?'), Some(_)) => go(&p[1..], &t[1..]),
            (Some(a), Some(b)) => a == b && go(&p[1..], &t[1..]),
            _ => false,
        }
    }
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let t: Vec<char> = text.to_lowercase().chars().collect();
    go(&p, &t)
}

/// A `Host` line matches when a pattern does and no `!pattern` does.
fn host_matches(patterns: &[String], alias: &str) -> bool {
    let mut matched = false;
    for pattern in patterns {
        if let Some(negated) = pattern.strip_prefix('!') {
            if glob(negated, alias) {
                return false;
            }
        } else if glob(pattern, alias) {
            matched = true;
        }
    }
    matched
}

enum Block {
    /// Options before the first `Host`, which apply to every host.
    Global,
    Host(Vec<String>),
    /// `Match` blocks depend on things only `ssh` knows; they're skipped.
    Match,
}

/// A block's options: each keyword with its arguments, in order.
type Options = Vec<(String, Vec<String>)>;

/// The hosts named in `text` (an `ssh_config`), each resolved the way
/// `ssh` would: the first value found for an option wins. Wildcard
/// patterns aren't hosts; `Include` files aren't read.
pub fn parse_ssh_config(text: &str) -> Vec<ConfigHost> {
    let mut blocks: Vec<(Block, Options)> = vec![(Block::Global, Vec::new())];
    let mut aliases: Vec<String> = Vec::new();
    for (keyword, args) in text.lines().filter_map(split_line) {
        match keyword.as_str() {
            "host" => {
                for pattern in &args {
                    let literal = !pattern.contains(['*', '?', '!']);
                    if literal
                        && aliases.len() < MAX_ENTRIES
                        && !aliases.iter().any(|a| a.eq_ignore_ascii_case(pattern))
                    {
                        aliases.push(pattern.clone());
                    }
                }
                blocks.push((Block::Host(args), Vec::new()));
            }
            "match" => blocks.push((Block::Match, Vec::new())),
            _ => {
                if let Some((_, options)) = blocks.last_mut() {
                    options.push((keyword, args));
                }
            }
        }
    }
    aliases
        .into_iter()
        .map(|alias| {
            // Every value given for `name`, in the order ssh reads them.
            let values = |name: &str| -> Vec<String> {
                blocks
                    .iter()
                    .filter(|(block, _)| match block {
                        Block::Global => true,
                        Block::Host(patterns) => host_matches(patterns, &alias),
                        Block::Match => false,
                    })
                    .flat_map(|(_, options)| options.iter())
                    .filter(|(keyword, args)| keyword == name && !args.is_empty())
                    .map(|(_, args)| args.join(" "))
                    .collect()
            };
            let value = |name: &str| values(name).into_iter().next();
            let hostname = value("hostname")
                .map(|h| h.replace("%h", &alias))
                .unwrap_or_else(|| alias.clone());
            ConfigHost {
                port: values("port")
                    .iter()
                    .find_map(|p| p.parse().ok())
                    .unwrap_or(22),
                user: value("user"),
                identity_file: value("identityfile"),
                forward_agent: value("forwardagent")
                    .is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "yes" | "true")),
                proxy: value("proxyjump")
                    .filter(|v| !v.eq_ignore_ascii_case("none"))
                    .or_else(|| value("proxycommand").filter(|v| !v.eq_ignore_ascii_case("none"))),
                hostname,
                alias,
            }
        })
        .collect()
}

/// A trusted key from `known_hosts`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownHostEntry {
    /// Lowercased, as Termon saves it.
    pub host: String,
    pub port: u16,
    pub key: PublicKeyInfo,
}

/// What `known_hosts` held.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KnownHostsScan {
    pub entries: Vec<KnownHostEntry>,
    /// Lines with hashed host names (`HashKnownHosts yes`): the name can't
    /// be read back, so they can't be imported.
    pub hashed: usize,
    /// Certificate authorities, revoked keys, wildcard patterns and lines
    /// that couldn't be read.
    pub skipped: usize,
}

/// Reads a `known_hosts` file.
pub fn parse_known_hosts(text: &str) -> KnownHostsScan {
    let mut scan = KnownHostsScan::default();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if scan.entries.len() >= MAX_ENTRIES {
            scan.skipped += 1;
            continue;
        }
        if line.starts_with('@') {
            scan.skipped += 1;
            continue;
        }
        let Some((hosts, key)) = line.split_once(char::is_whitespace) else {
            scan.skipped += 1;
            continue;
        };
        if hosts.starts_with("|1|") {
            scan.hashed += 1;
            continue;
        }
        let Some(key) = parse_public_key(key) else {
            scan.skipped += 1;
            continue;
        };
        let mut any = false;
        for host in hosts.split(',') {
            if host.contains(['*', '?', '!']) || host.starts_with("|1|") {
                continue;
            }
            let (name, port) = match host.strip_prefix('[').and_then(|h| h.split_once("]:")) {
                Some((name, port)) => match port.parse::<u16>() {
                    Ok(port) => (name, port),
                    Err(_) => continue,
                },
                None => (host, 22),
            };
            if name.is_empty() {
                continue;
            }
            any = true;
            scan.entries.push(KnownHostEntry {
                host: normalize_host(name),
                port,
                key: key.clone(),
            });
        }
        if !any {
            scan.skipped += 1;
        }
    }
    scan
}

/// How much Termon prefers to keep a key of this kind: it asks servers for
/// Ed25519 first, then ECDSA, then RSA. Lower is better.
pub fn key_rank(algorithm: &str) -> u8 {
    match algorithm {
        "ssh-ed25519" => 0,
        "ecdsa-sha2-nistp256" => 1,
        "ecdsa-sha2-nistp384" => 2,
        "ecdsa-sha2-nistp521" => 3,
        "ssh-rsa" => 4,
        _ => 9,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: &str = r#"
# Personal servers
User fallback

Host web web-alias
    HostName web.example.com
    Port 2222
    IdentityFile ~/.ssh/id_web
    ForwardAgent yes

Host db
  HostName=%h.internal
  User "db admin"
  ProxyJump bastion

Host *.example.com !secret.example.com
  User wildcard

Host secret.example.com
  Port nope

Match host web
  User ignored

Host *
  User everyone
  Port 2200
"#;

    #[test]
    fn hosts_resolve_like_ssh_first_value_wins() {
        let hosts = parse_ssh_config(CONFIG);
        let aliases: Vec<&str> = hosts.iter().map(|h| h.alias.as_str()).collect();
        assert_eq!(aliases, ["web", "web-alias", "db", "secret.example.com"]);

        let web = &hosts[0];
        assert_eq!(web.hostname, "web.example.com");
        assert_eq!(web.port, 2222);
        // Options before any Host apply first, as in ssh.
        assert_eq!(web.user.as_deref(), Some("fallback"));
        assert_eq!(web.identity_file.as_deref(), Some("~/.ssh/id_web"));
        assert!(web.forward_agent);

        let db = &hosts[2];
        assert_eq!(db.hostname, "db.internal");
        assert_eq!(db.port, 2200, "from Host *");
        assert_eq!(db.proxy.as_deref(), Some("bastion"));

        let secret = &hosts[3];
        assert_eq!(secret.port, 2200, "an unreadable port falls through");
        assert!(!secret.forward_agent);

        let draft = web.draft();
        assert_eq!(draft.name, "web");
        assert_eq!(draft.port, "2222");
        assert_eq!(draft.auth_method, AuthMethod::Agent);
        assert!(draft.forward_agent);
        assert!(draft.notes.contains("~/.ssh/id_web"));
        assert!(draft.validate().is_ok());
        assert!(db.draft().notes.contains("bastion"));
    }

    #[test]
    fn wildcards_are_patterns_not_hosts() {
        assert!(glob("*.example.com", "WEB.example.com"));
        assert!(glob("web?", "web1"));
        assert!(!glob("web?", "web"));
        assert!(host_matches(&["*".into(), "!db".into()], "web"));
        assert!(!host_matches(&["*".into(), "!db".into()], "db"));
        assert!(parse_ssh_config("Host *\n  User x\n").is_empty());
    }

    const ED: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl";

    #[test]
    fn known_hosts_are_read_and_hashed_names_skipped() {
        let text = format!(
            "# comment\n\
             web.example.com,10.0.0.5 {ED} comment\n\
             [Git.Example.com]:2222 {ED}\n\
             |1|abc=|def= {ED}\n\
             *.wild {ED}\n\
             @cert-authority *.example.com {ED}\n\
             broken ssh-ed25519 notbase64\n"
        );
        let scan = parse_known_hosts(&text);
        let hosts: Vec<(&str, u16)> = scan
            .entries
            .iter()
            .map(|e| (e.host.as_str(), e.port))
            .collect();
        assert_eq!(
            hosts,
            [
                ("web.example.com", 22),
                ("10.0.0.5", 22),
                ("git.example.com", 2222)
            ]
        );
        assert_eq!(scan.hashed, 1);
        assert_eq!(scan.skipped, 3);
        let key = &scan.entries[0].key;
        assert_eq!(key.algorithm, "ssh-ed25519");
        assert!(key.fingerprint.starts_with("SHA256:"));
        assert!(!key.public_key.contains("comment"));
        assert!(key_rank("ssh-ed25519") < key_rank("ssh-rsa"));
    }
}
