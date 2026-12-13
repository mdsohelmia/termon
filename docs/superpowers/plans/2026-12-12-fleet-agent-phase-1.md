# Fleet agent, phase 1 (Investigate): implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A Fleet agent page where Claude investigates many servers at once with
read-only checks run in parallel, under per-host and per-tag autonomy levels,
a forbidden-commands list and a Stop-all switch, all enforced in Termon's code.

**Architecture:** A new pure crate `termon-fleet` holds target resolution,
autonomy levels and the two command checks (read-only, forbidden). A second
`termon` tool server, `FleetTools` in `termon-agent`, enforces them over a
`FleetBackend` trait. `termon-core` implements that backend with headless SSH
connections (no prompts: a host that would need one is reported as "needs
sign-in"). The UI adds a Fleet agent page reusing `AgentPanel` with a fleet
target, beside a live host grid.

**Tech stack:** Rust 2024, tokio, rmcp tools over ACP (`agent-client-protocol`),
russh via `termon-ssh`, GPUI Kit 0.13.

**Spec:** `docs/superpowers/specs/2026-12-12-fleet-agent-design.md` (phase 1).

**Deviations from the spec, on purpose:**
- Connections live in `termon-core/src/fleet.rs`, not in `termon-fleet`: they
  need `SessionService`'s connect path. `termon-fleet` stays pure and fast to
  test.
- The Fleet page reuses the whole `AgentPanel` (with a `Target::Fleet`)
  instead of extracting its components into a shared module: same result,
  far less churn in a 2,000-line file.
- `suggest_command` isn't offered to the fleet session (there's no single
  prompt to type into). Claude writes commands in its reply; plans arrive in
  phase 2.
- `fleet_run` read-only checks run without asking on any non-`Off` host.
  That's the point of the read-only list. The per-tab agent is unchanged.

**Rules for every task:** run `rtk proxy cargo fmt --all`,
`rtk proxy cargo clippy --workspace --all-targets -- -D warnings`, and the
named tests. Never edit applied SQL migrations (none are needed here). Don't
commit unless the user asks; commits have no co-author lines.

---

## File map

| File | Responsibility |
|---|---|
| `crates/termon-fleet/Cargo.toml` (new) | Crate manifest, no runtime deps. |
| `crates/termon-fleet/src/lib.rs` (new) | Re-exports. |
| `crates/termon-fleet/src/target.rs` (new) | `Target`, `Level`, `Levels`, `HostInfo`, `resolve`. |
| `crates/termon-fleet/src/words.rs` (new) | Shell-ish splitting into segments and words. |
| `crates/termon-fleet/src/check.rs` (new) | `read_only(cmd)`, `forbidden(cmd, extra)`. |
| `crates/termon-agent/src/fleet.rs` (new) | `FleetBackend`, `FleetHost`, `FleetStop`, `FleetTools`. |
| `crates/termon-agent/src/{lib,policy,client,playbook,testing}.rs` | `Action::RunOn`, `AgentEvent::Fleet`, `SessionTools`, fleet instructions, scripted words. |
| `crates/termon-settings/src/lib.rs` | `HostAccess::Autonomous`, tag levels, own forbidden patterns. |
| `crates/termon-core/src/sessions/connect.rs` | `connect_quietly`. |
| `crates/termon-core/src/fleet.rs` (new) | `FleetServers` (the backend), `fleet_levels`. |
| `crates/termon-core/src/agent.rs` | `SessionTools` in `open`, `open_fleet_session`, `fleet_servers`. |
| `crates/termon-core/tests/fleet.rs` (new) | Backend against `TestServer`. |
| `crates/termon-ui/src/agent/panel.rs` | `Target` (host or fleet), `RunOn` cards, host runs, `stop_all`. |
| `crates/termon-ui/src/fleet/mod.rs` (new) | Fleet page: scope, grid, panel, Stop all. |
| `crates/termon-ui/src/shell/{mod,sidebar}.rs`, `actions.rs` | `Destination::Fleet`, `ShowFleet`, `StopAll` (⌘⇧.). |
| `crates/termon-ui/src/settings/agent.rs` | Autonomous option, tag levels table. |
| `crates/termon-ui/src/tests.rs` | Fleet page test. |
| `docs/AI_AGENT.md`, `SECURITY.md`, `README.md` | Docs. |

---

### Task 1: `termon-fleet` crate: targets and levels

**Files:**
- Create: `crates/termon-fleet/Cargo.toml`, `crates/termon-fleet/src/lib.rs`, `crates/termon-fleet/src/target.rs`
- Modify: workspace `Cargo.toml` (members are a glob? check `[workspace] members`; add `crates/termon-fleet` if listed by hand, and `termon-fleet = { path = "crates/termon-fleet" }` under `[workspace.dependencies]`)

- [ ] **Step 1: Manifest and lib**

```toml
# crates/termon-fleet/Cargo.toml
[package]
name = "termon-fleet"
description = "Termon's fleet rules: which hosts a target means, how much the agent may do on each, and which commands it may never run."
version.workspace = true
edition.workspace = true
rust-version.workspace = true
license.workspace = true
publish.workspace = true

[dependencies]

[lints]
workspace = true
```

```rust
// crates/termon-fleet/src/lib.rs
//! Rules for the fleet agent, kept free of I/O so they're easy to trust:
//! which hosts a target names ([`resolve`]), how much the agent may do on
//! each ([`Level`]), and which commands are read-only checks
//! ([`read_only`]) or never allowed ([`forbidden`]).

mod check;
mod target;
mod words;

pub use check::{forbidden, read_only};
pub use target::{HostInfo, Level, Levels, Target, resolve};
```

- [ ] **Step 2: Write failing tests** at the end of `target.rs`:

```rust
#[cfg(test)]
mod tests {
    use super::*;

    fn host(id: &str, name: &str, tags: &[&str]) -> HostInfo {
        HostInfo {
            id: id.into(),
            name: name.into(),
            tags: tags.iter().map(|t| t.to_string()).collect(),
        }
    }

    fn fleet() -> Vec<HostInfo> {
        vec![
            host("1", "web-01", &["web", "prod"]),
            host("2", "web-02", &["web"]),
            host("3", "db-01", &["db", "prod"]),
        ]
    }

    #[test]
    fn targets_parse() {
        assert_eq!(Target::parse("all"), Ok(Target::All));
        assert_eq!(Target::parse(" tag:Web "), Ok(Target::Tag("web".into())));
        assert_eq!(Target::parse("host:web-01"), Ok(Target::Host("web-01".into())));
        assert_eq!(Target::parse("web-01"), Ok(Target::Host("web-01".into())));
        assert_eq!(
            Target::parse("tag:db, web-02"),
            Ok(Target::Any(vec![Target::Tag("db".into()), Target::Host("web-02".into())]))
        );
        assert!(Target::parse("").is_err());
        assert!(Target::parse("tag:").is_err());
    }

    #[test]
    fn a_hosts_own_level_beats_its_tags_and_the_strictest_tag_wins() {
        let mut levels = Levels::default();
        levels.tags.insert("web".into(), Level::Autonomous);
        levels.tags.insert("prod".into(), Level::ReadOnly);
        let hosts = fleet();
        assert_eq!(levels.level(&hosts[0]), Level::ReadOnly, "web + prod");
        assert_eq!(levels.level(&hosts[1]), Level::Autonomous);
        levels.hosts.insert("1".into(), Level::Ask);
        assert_eq!(levels.level(&hosts[0]), Level::Ask, "host entry wins");
        assert_eq!(Levels::default().level(&hosts[2]), Level::Ask, "default");
    }

    #[test]
    fn resolving_keeps_order_drops_duplicates_and_off_hosts() {
        let hosts = fleet();
        let mut levels = Levels::default();
        levels.hosts.insert("3".into(), Level::Off);
        let names = |t: &str| -> Vec<String> {
            resolve(&Target::parse(t).unwrap(), &hosts, &levels)
                .into_iter()
                .map(|(h, _)| h.name.clone())
                .collect()
        };
        assert_eq!(names("all"), ["web-01", "web-02"]);
        assert_eq!(names("tag:prod"), ["web-01"]);
        assert_eq!(names("WEB-02, tag:web"), ["web-01", "web-02"]);
        assert_eq!(names("db-01"), Vec::<String>::new());
        assert_eq!(names("nope"), Vec::<String>::new());
    }
}
```

- [ ] **Step 3: Run, expect a compile failure** (`resolve` etc. missing):
`rtk proxy cargo test -p termon-fleet`

- [ ] **Step 4: Implement `target.rs`**

```rust
//! Which hosts a target names, and what the agent may do on each.

use std::collections::BTreeMap;

/// How much the agent may do on a host, from least to most.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    /// Not in any fleet scope.
    Off,
    /// Read-only checks and file reads only.
    ReadOnly,
    /// Anything else asks the user first.
    Ask,
    /// Runs without asking, inside the fleet's limits.
    Autonomous,
}

/// What a fleet tool is pointed at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    All,
    /// A tag, lower-cased.
    Tag(String),
    /// A host's name (any case) or id.
    Host(String),
    Any(Vec<Target>),
}

impl Target {
    /// `all`, `tag:NAME`, `host:NAME`, a bare host name, or several of these
    /// separated by commas.
    pub fn parse(text: &str) -> Result<Target, String> {
        let parts: Vec<&str> = text.split(',').map(str::trim).collect();
        if parts.iter().any(|p| p.is_empty()) {
            return Err(format!(
                "“{}” isn’t a target: use all, tag:NAME, or a host name.",
                text.trim()
            ));
        }
        let mut targets = parts
            .into_iter()
            .map(|part| {
                let lower = part.to_lowercase();
                if lower == "all" {
                    Ok(Target::All)
                } else if let Some(tag) = lower.strip_prefix("tag:") {
                    match tag.trim() {
                        "" => Err(format!("“{part}” names no tag.")),
                        tag => Ok(Target::Tag(tag.to_owned())),
                    }
                } else if let Some(name) = part.strip_prefix("host:") {
                    match name.trim() {
                        "" => Err(format!("“{part}” names no host.")),
                        name => Ok(Target::Host(name.to_owned())),
                    }
                } else {
                    Ok(Target::Host(part.to_owned()))
                }
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(match targets.len() {
            1 => targets.remove(0),
            _ => Target::Any(targets),
        })
    }

    fn matches(&self, host: &HostInfo) -> bool {
        match self {
            Target::All => true,
            Target::Tag(tag) => host.tags.iter().any(|t| t.to_lowercase() == *tag),
            Target::Host(name) => host.id == *name || host.name.eq_ignore_ascii_case(name),
            Target::Any(targets) => targets.iter().any(|t| t.matches(host)),
        }
    }
}

/// What resolving needs to know about a saved host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostInfo {
    pub id: String,
    pub name: String,
    pub tags: Vec<String>,
}

/// The user's autonomy settings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Levels {
    /// By host id.
    pub hosts: BTreeMap<String, Level>,
    /// By lower-cased tag.
    pub tags: BTreeMap<String, Level>,
}

impl Levels {
    /// The host's own level; else the strictest of its tags'; else `Ask`.
    pub fn level(&self, host: &HostInfo) -> Level {
        if let Some(level) = self.hosts.get(&host.id) {
            return *level;
        }
        host.tags
            .iter()
            .filter_map(|tag| self.tags.get(&tag.to_lowercase()))
            .min()
            .copied()
            .unwrap_or(Level::Ask)
    }
}

/// The hosts `target` names, in `hosts` order, each once, with its level.
/// Hosts at [`Level::Off`] are left out.
pub fn resolve<'a>(
    target: &Target,
    hosts: &'a [HostInfo],
    levels: &Levels,
) -> Vec<(&'a HostInfo, Level)> {
    hosts
        .iter()
        .filter(|host| target.matches(host))
        .map(|host| (host, levels.level(host)))
        .filter(|(_, level)| *level != Level::Off)
        .collect()
}
```

Create empty `words.rs` and `check.rs` for now, each with one `pub fn` stub so the crate builds:

```rust
// check.rs (stub; Task 2 replaces it)
pub fn read_only(_command: &str) -> Result<(), String> {
    Err("not yet".into())
}
pub fn forbidden(_command: &str, _extra: &[String]) -> Option<String> {
    None
}
```

```rust
// words.rs (stub; Task 2 replaces it)
```

- [ ] **Step 5: Run** `rtk proxy cargo test -p termon-fleet`: expect 3 passed.

---

### Task 2: read-only and forbidden checks

**Files:**
- Modify: `crates/termon-fleet/src/words.rs`, `crates/termon-fleet/src/check.rs`

- [ ] **Step 1: Failing tests** at the end of `check.rs`:

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_only_checks_pass() {
        for ok in [
            "uptime",
            "free -m",
            "df -h -x tmpfs",
            "ps -eo pid,user,%cpu,comm --sort=-%cpu | head -15",
            "journalctl -u nginx -n 100 --no-pager",
            "journalctl -p err --since '-2 days' --no-pager 2>/dev/null | tail -20",
            "systemctl status nginx --no-pager",
            "systemctl --failed --no-pager",
            "docker ps --format '{{.Names}}'",
            "docker stats --no-stream",
            "ss -tulpn",
            "ip addr",
            "cat /var/log/nginx/error.log | grep -i timeout | wc -l",
            "find /var/log -name '*.log' -size +100M",
            "curl -sS -o /dev/null -w '%{http_code}' http://localhost/health",
            "tail -n 50 /var/log/syslog 2>&1",
            "nginx -t",
            "hostname -I",
        ] {
            // curl -o /dev/null is the one write we allow: output to nowhere.
            assert_eq!(read_only(ok), Ok(()), "{ok}");
        }
    }

    #[test]
    fn anything_else_is_refused() {
        for bad in [
            "rm -f /tmp/x",
            "ls; rm -rf /",
            "ls && reboot",
            "echo $(id)",
            "echo `id`",
            "cat /etc/passwd > /tmp/x",
            "sudo cat /etc/shadow",
            "cat x | tee /etc/y",
            "cat x | sh",
            "cat x | sed -i s/a/b/ y",
            "systemctl restart nginx",
            "docker stats",
            "docker rm web",
            "find / -name x -delete",
            "find / -exec rm {} ;",
            "curl -d x http://a",
            "curl -o /tmp/x http://a",
            "curl -X POST http://a",
            "tail -f /var/log/syslog",
            "journalctl -f",
            "ip route add 1.2.3.4 via 5.6.7.8",
            "hostname evil",
            "date -s 2020-01-01",
            "dmesg -C",
            "uptime &",
            "uptime\nreboot",
            "kubectl delete pod x",
        ] {
            assert!(read_only(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn forbidden_commands_are_caught_even_when_hidden() {
        for bad in [
            "rm -rf /",
            "rm -fr /etc",
            "cd /tmp && sudo rm -r -f /var",
            "rm --recursive --force /home",
            "mkfs.ext4 /dev/sdb1",
            "dd if=/dev/zero of=/dev/sda bs=1M",
            "shutdown -h now",
            "sudo reboot",
            "systemctl poweroff",
            "systemctl stop sshd",
            "systemctl disable ssh.service",
            "iptables -F",
            "ufw disable",
            "userdel bob",
            "echo 'x' >> /root/.ssh/authorized_keys",
            "sed -i 's/no/yes/' /etc/ssh/sshd_config",
            "chmod -R 777 /",
            "mysql -e 'DROP DATABASE shop'",
            "redis-cli FLUSHALL",
            ":(){ :|:& };:",
        ] {
            assert!(forbidden(bad, &[]).is_some(), "{bad}");
        }
        for fine in [
            "rm -rf /tmp/build",
            "systemctl restart nginx",
            "cat /etc/ssh/sshd_config",
            "grep -c ssh-ed25519 /root/.ssh/authorized_keys",
            "uptime",
        ] {
            assert_eq!(forbidden(fine, &[]), None, "{fine}");
        }
        assert!(forbidden("helm uninstall shop", &["helm uninstall".into()]).is_some());
    }
}
```

- [ ] **Step 2: Run, expect failures:** `rtk proxy cargo test -p termon-fleet`

- [ ] **Step 3: Implement `words.rs`**

```rust
//! Just enough shell reading to apply the checks: no expansion, quotes
//! removed, segments split at pipes and command separators.

/// A command line's segments (split at `|`, `;`, `&&`, `||`, `&`, newlines,
/// `$(` and backticks), each as lower-cased words without quotes. Leading
/// `sudo`, `env VAR=…`, `nohup`, `nice`, `timeout N` are dropped from each
/// segment, so `sudo reboot` reads as `reboot`.
pub(crate) fn segments(command: &str) -> Vec<Vec<String>> {
    let mut text = command.to_lowercase();
    for sep in ["$(", "`", "&&", "||", ";", "|", "&", "\n", "\r", "(", ")"] {
        text = text.replace(sep, "\u{0}");
    }
    text.split('\u{0}')
        .map(words)
        .map(strip_prefixes)
        .filter(|seg| !seg.is_empty())
        .collect()
}

fn words(segment: &str) -> Vec<String> {
    segment
        .split_whitespace()
        .map(|w| w.replace(['\'', '"'], ""))
        .filter(|w| !w.is_empty())
        .collect()
}

fn strip_prefixes(mut seg: Vec<String>) -> Vec<String> {
    loop {
        match seg.first().map(String::as_str) {
            Some("sudo" | "nohup" | "nice" | "command" | "exec") => {
                seg.remove(0);
                while seg.first().is_some_and(|w| w.starts_with('-')) {
                    seg.remove(0);
                }
            }
            Some("env") => {
                seg.remove(0);
                while seg.first().is_some_and(|w| w.contains('=') || w.starts_with('-')) {
                    seg.remove(0);
                }
            }
            Some("timeout") => {
                seg.remove(0);
                while seg.first().is_some_and(|w| w.starts_with('-')) {
                    seg.remove(0);
                }
                if !seg.is_empty() {
                    seg.remove(0); // the duration
                }
            }
            _ => return seg,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_split_and_unwrap() {
        assert_eq!(
            segments("sudo -n rm -rf '/'; env A=1 timeout 5 Reboot | x"),
            vec![
                vec!["rm", "-rf", "/"],
                vec!["reboot"],
                vec!["x"],
            ]
        );
    }
}
```

- [ ] **Step 4: Implement `check.rs`** (replace the stub)

```rust
//! The two command checks. Both are backstops that err on refusing; the
//! real limits are autonomy levels and, in phase 2, plans.

use crate::words::segments;

/// Allowed stderr redirections: they write nothing.
const HARMLESS_REDIRECTS: [&str; 2] = ["2>/dev/null", "2>&1"];

/// Words that may follow a pipe.
const FILTERS: [&str; 9] = ["grep", "head", "tail", "sort", "uniq", "wc", "cut", "tr", "column"];

/// Never in a read-only check, anywhere.
const BANNED: [&str; 14] = [
    "sudo", "tee", "sed", "awk", "xargs", "perl", "python", "python3", "sh", "bash", "zsh",
    "eval", "exec", "source",
];

/// `Ok` if `command` is a read-only check that may run on many hosts at once.
pub fn read_only(command: &str) -> Result<(), String> {
    let mut text = command.trim().to_owned();
    for harmless in HARMLESS_REDIRECTS {
        text = text.replace(harmless, " ");
    }
    if text.is_empty() {
        return Err("The command is empty.".into());
    }
    for bad in [";", "&", "`", "$(", "<(", ">", "<", "\n", "\r"] {
        if text.contains(bad) {
            return Err(format!("“{bad}” isn’t allowed in a read-only check."));
        }
    }
    let segs = segments(&text);
    if segs.len() != text.matches('|').count() + 1 {
        return Err("Every part of the pipe needs a command.".into());
    }
    for word in segs.iter().flatten() {
        if BANNED.contains(&word.as_str()) {
            return Err(format!("`{word}` isn’t allowed in a read-only check."));
        }
    }
    // A raw `sudo …` was dropped by `segments`; refuse it explicitly too.
    if text.to_lowercase().split_whitespace().any(|w| w == "sudo") {
        return Err("`sudo` isn’t allowed in a read-only check.".into());
    }
    let (first, rest) = segs.split_first().expect("not empty");
    check_first(first)?;
    for seg in rest {
        let name = seg[0].as_str();
        if !FILTERS.contains(&name) {
            return Err(format!("Only filters ({}) may follow a pipe.", FILTERS.join(", ")));
        }
        if name == "tail" && seg.iter().any(|w| follows(w)) {
            return Err("`tail -f` never ends.".into());
        }
    }
    Ok(())
}

fn follows(word: &str) -> bool {
    matches!(word, "-f" | "-F" | "--follow") || (word.starts_with('-') && !word.starts_with("--") && word.contains('f') && word.len() <= 4)
}

fn has(seg: &[String], any: &[&str]) -> bool {
    seg.iter().any(|w| any.iter().any(|a| w == a || w.starts_with(&format!("{a}="))))
}

fn verb(seg: &[String]) -> Option<&str> {
    seg.iter().skip(1).map(String::as_str).find(|w| !w.starts_with('-'))
}

fn check_first(seg: &[String]) -> Result<(), String> {
    let name = seg[0].as_str();
    let refuse = |why: &str| Err(format!("`{}`: {why}", seg.join(" ")));
    match name {
        "uptime" | "nproc" | "free" | "df" | "du" | "ps" | "uname" | "whoami" | "id" | "cat"
        | "head" | "ls" | "stat" | "vmstat" | "iostat" | "dig" | "getent" | "lsblk" | "ss"
        | "netstat" | "w" | "last" | "lscpu" | "pgrep" | "wc" | "grep" | "which" | "lsof"
        | "nslookup" | "host" | "printenv" => Ok(()),
        "tail" if seg.iter().any(|w| follows(w)) => refuse("`-f` never ends."),
        "tail" => Ok(()),
        "top" if has(seg, &["-b"]) || seg.iter().any(|w| w.starts_with("-b")) => Ok(()),
        "top" => refuse("use `top -bn1`."),
        "date" if has(seg, &["-s", "--set"]) => refuse("sets the clock."),
        "date" => Ok(()),
        "hostname" if seg.iter().skip(1).all(|w| w.starts_with('-') && w != "-f" && w != "--file") => Ok(()),
        "hostname" => refuse("would rename the host."),
        "dmesg" if has(seg, &["-c", "-C", "--clear", "--read-clear", "-D", "-E"]) => {
            refuse("changes the kernel log.")
        }
        "dmesg" => Ok(()),
        "journalctl"
            if has(seg, &["-f", "--follow", "--rotate", "--flush", "--sync", "--relinquish-var"])
                || seg.iter().any(|w| w.starts_with("--vacuum")) =>
        {
            refuse("only reading the journal is allowed.")
        }
        "journalctl" => Ok(()),
        "find" if has(seg, &["-delete", "-exec", "-execdir", "-ok", "-okdir", "-fprint", "-fprint0", "-fprintf", "-fls"]) => {
            refuse("only finding is allowed.")
        }
        "find" => Ok(()),
        "systemctl" => match verb(seg) {
            None if has(seg, &["--failed"]) => Ok(()),
            Some("status" | "is-active" | "is-enabled" | "is-failed" | "list-units" | "list-timers" | "list-unit-files" | "show" | "cat") => Ok(()),
            _ => refuse("only status, is-active, is-enabled, list-units, show, cat or --failed."),
        },
        "docker" => match verb(seg) {
            Some("stats") if has(seg, &["--no-stream"]) => Ok(()),
            Some("logs") if !has(seg, &["-f", "--follow"]) => Ok(()),
            Some("ps" | "inspect" | "images" | "version" | "info" | "top" | "port") => Ok(()),
            _ => refuse("only ps, stats --no-stream, inspect, logs, images, info, top, port."),
        },
        "ip" if has(seg, &["add", "del", "delete", "set", "flush", "change", "replace", "append", "exec"]) => {
            refuse("only showing is allowed.")
        }
        "ip" => Ok(()),
        "curl" => {
            let writes = seg.iter().enumerate().any(|(i, w)| {
                let next = seg.get(i + 1).map(String::as_str);
                match w.as_str() {
                    "-o" | "--output" => next != Some("/dev/null"),
                    "-x" | "--request" => next != Some("get") && next != Some("head"),
                    "-d" | "--data" | "--data-raw" | "--data-binary" | "--data-urlencode" | "-f"
                    | "--form" | "-t" | "--upload-file" | "-k" | "--config" | "-O" | "--remote-name" => true,
                    _ => w.starts_with("--data") || w.starts_with("-o/") || w == "-oo",
                }
            });
            if writes { refuse("only GET/HEAD requests with no output file.") } else { Ok(()) }
        }
        "nginx" if seg.len() == 2 && matches!(seg[1].as_str(), "-t" | "-v") => Ok(()),
        "nginx" => refuse("only `nginx -t` or `nginx -v`."),
        "mount" if seg.len() == 1 => Ok(()),
        _ => refuse("isn’t on the read-only list."),
    }
}

/// Words that may never start a command, wherever they appear.
const NEVER: [&str; 13] = [
    "wipefs", "fdisk", "sfdisk", "parted", "shred", "shutdown", "reboot", "poweroff", "halt",
    "userdel", "passwd", "chpasswd", "deluser",
];

/// Top-level paths `rm -rf` and recursive `chmod`/`chown` may not touch.
const PROTECTED: [&str; 12] = [
    "/", "/*", "~", "~/", "/etc", "/usr", "/var", "/home", "/root", "/boot", "/bin", "/lib",
];

/// Why `command` may never run, if it may not. `extra` are the user's own
/// patterns, matched case-insensitively anywhere in the text.
pub fn forbidden(command: &str, extra: &[String]) -> Option<String> {
    let lower = command.to_lowercase();
    let squashed: String = lower.chars().filter(|c| !c.is_whitespace()).collect();
    if squashed.contains(":(){") {
        return Some("That's a fork bomb.".into());
    }
    for pattern in extra.iter().map(|p| p.trim().to_lowercase()).filter(|p| !p.is_empty()) {
        if lower.contains(&pattern) {
            return Some(format!("“{pattern}” is on your forbidden list."));
        }
    }
    for sql in ["drop database", "drop table", "drop schema", "truncate table", "flushall", "flushdb"] {
        if lower.split_whitespace().collect::<Vec<_>>().join(" ").contains(sql) {
            return Some(format!("`{}` destroys data.", sql.to_uppercase()));
        }
    }
    if (lower.contains("sshd_config") || lower.contains("authorized_keys")) && read_only(command).is_err() {
        return Some("Changing SSH's configuration or keys could lock you out.".into());
    }
    for seg in segments(command) {
        let name = seg[0].as_str();
        let args = &seg[1..];
        let why = match name {
            n if NEVER.contains(&n) => Some(format!("`{n}` is never run by the agent.")),
            n if n.starts_with("mkfs") => Some("Formatting a disk is never run by the agent.".into()),
            "dd" if args.iter().any(|a| a.starts_with("of=/dev/")) => {
                Some("Writing to a disk device is never run by the agent.".into())
            }
            "init" | "telinit" if args.iter().any(|a| a == "0" || a == "6") => {
                Some("Halting or rebooting is never run by the agent.".into())
            }
            "rm" if recursive_force(args) && args.iter().any(|a| PROTECTED.contains(&a.trim_end_matches('/').max("/"))) => {
                Some("Deleting a system folder is never run by the agent.".into())
            }
            "chmod" | "chown" if args.iter().any(|a| a == "-r" || a == "--recursive") && args.iter().any(|a| a == "/" || a == "/*") => {
                Some("Changing the whole disk's permissions is never run by the agent.".into())
            }
            "systemctl" => {
                let verb = args.iter().find(|a| !a.starts_with('-')).map(String::as_str);
                let ssh = args.iter().any(|a| matches!(a.trim_end_matches(".service"), "ssh" | "sshd"));
                match verb {
                    Some("reboot" | "poweroff" | "halt" | "kexec" | "emergency" | "rescue") => {
                        Some("Rebooting or halting is never run by the agent.".into())
                    }
                    Some("stop" | "disable" | "mask" | "kill") if ssh => {
                        Some("Stopping SSH would lock you out.".into())
                    }
                    _ => None,
                }
            }
            "iptables" | "ip6tables" if args.iter().any(|a| a == "-f" || a == "--flush") => {
                Some("Flushing the firewall could lock you out.".into())
            }
            "nft" if args.iter().any(|a| a == "flush") => {
                Some("Flushing the firewall could lock you out.".into())
            }
            "ufw" if args.iter().any(|a| a == "disable" || a == "reset") => {
                Some("Turning the firewall off is never run by the agent.".into())
            }
            _ => None,
        };
        if why.is_some() {
            return why;
        }
    }
    None
}

fn recursive_force(args: &[String]) -> bool {
    let short: String = args
        .iter()
        .filter(|a| a.starts_with('-') && !a.starts_with("--"))
        .flat_map(|a| a.chars().skip(1))
        .collect();
    let recursive = short.contains('r') || args.iter().any(|a| a == "--recursive");
    let force = short.contains('f') || args.iter().any(|a| a == "--force");
    recursive && force
}
```

Note on `PROTECTED` matching: `a.trim_end_matches('/')` turns `/` into `""`;
`.max("/")` maps that back to `/` (string compare: `"" < "/"`). `/etc/` → `/etc`.

- [ ] **Step 5: Run** `rtk proxy cargo test -p termon-fleet`. All pass. If a
case fails, fix the rule, not the test, unless the test is wrong about shell
behaviour.

- [ ] **Step 6: fmt + clippy** for the crate.

---

### Task 3: settings: Autonomous, tag levels, own forbidden patterns

**Files:**
- Modify: `crates/termon-settings/src/lib.rs` (around `HostAccess`, `AgentSettings`)

- [ ] **Step 1: Failing test** in the settings tests module:

```rust
#[test]
fn fleet_levels_round_trip_and_old_settings_still_load() {
    let mut settings = Settings::default();
    settings.agent.set_tag_access("Web", HostAccess::Autonomous);
    settings.agent.set_tag_access("db", HostAccess::Full);
    settings.agent.fleet_forbidden = vec!["helm uninstall".into()];
    assert_eq!(settings.agent.tags.get("web"), Some(&HostAccess::Autonomous));
    assert!(!settings.agent.tags.contains_key("db"), "Full is the default");
    let back = Settings::from_json(&settings.to_json().unwrap()).unwrap();
    assert_eq!(back, settings);
    let old = r#"{"agent":{"enabled":true,"hosts":{"x":"read_only"}}}"#;
    let old = Settings::from_json(old).unwrap();
    assert!(old.agent.tags.is_empty() && old.agent.fleet_forbidden.is_empty());
}
```

(If `from_json` isn't the existing name, use the existing JSON loader next to `to_json`.)

- [ ] **Step 2: Implement:** add the variant and fields:

```rust
pub enum HostAccess {
    #[default]
    Full,
    ReadOnly,
    Off,
    /// The fleet agent may act here without asking, inside the fleet's
    /// limits. The per-tab agent treats it like `Full`.
    Autonomous,
}
```

In `AgentSettings`, after `hosts`:

```rust
    /// Fleet levels by lower-cased tag; a host's own entry wins.
    pub tags: std::collections::BTreeMap<String, HostAccess>,
    /// The user's own forbidden patterns for the fleet agent.
    pub fleet_forbidden: Vec<String>,
```

Default them to empty in `impl Default`, and add:

```rust
    pub fn tag_access(&self, tag: &str) -> HostAccess {
        self.tags.get(&tag.to_lowercase()).copied().unwrap_or_default()
    }

    pub fn set_tag_access(&mut self, tag: &str, access: HostAccess) {
        let tag = tag.trim().to_lowercase();
        if access == HostAccess::Full {
            self.tags.remove(&tag);
        } else {
            self.tags.insert(tag, access);
        }
    }
```

- [ ] **Step 3: Fix exhaustive matches** the compiler reports:
`crates/termon-ui/src/agent/panel.rs` `access_label` (add `HostAccess::Autonomous => "Autonomous"`) and `crates/termon-ui/src/settings/agent.rs:276` (same label). Nothing else should change behaviour: the per-tab agent only compares with `ReadOnly` and `Off`.

- [ ] **Step 4: Run** `rtk proxy cargo test -p termon-settings` and `rtk proxy cargo build --workspace`.

---

### Task 4: agent types: `Action::RunOn`, `AgentEvent::Fleet`, `SessionTools`

**Files:**
- Modify: `crates/termon-agent/Cargo.toml` (add `termon-fleet.workspace = true`)
- Modify: `crates/termon-agent/src/policy.rs`, `src/lib.rs`, `src/client.rs`, `tests/client.rs`, `crates/termon-core/src/agent.rs`

- [ ] **Step 1: `Action::RunOn`** in `policy.rs`:

```rust
    /// A command on one named host of the fleet.
    RunOn {
        host: String,
        command: String,
    },
```

`tool_of`: `Action::RunOn { .. } => "fleet_run"`. `summary`:
`Action::RunOn { host, command } => format!("run `{command}` on {host}")`.
`is_read` unchanged (false). In `Gate::record`, treat `RunOn` like
`RunCommand` for `AllowForSession` (key: `format!("{host}\u{0}{command}")`);
in `Gate::rule` the fleet session doesn't use the gate, so no change there.

- [ ] **Step 2: `AgentEvent::Fleet`** in `lib.rs`:

```rust
    /// A host's part in a fleet command.
    Fleet { host: String, name: String, run: HostRun },
```

```rust
/// Where one host is in a fleet command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostRun {
    Running,
    /// Finished; `ok` is exit status 0.
    Done { ok: bool },
    /// Didn't run or didn't finish: the reason.
    Failed(String),
}
```

- [ ] **Step 3: `SessionTools`** in `client.rs`: replace `backend` and `policy` in `SessionSetup` with:

```rust
    pub tools: SessionTools,
```

```rust
/// Which `termon` tools a session gets.
pub enum SessionTools {
    /// One server, through the tab's connection.
    Server { backend: Arc<dyn Backend>, policy: Policy },
    /// Many servers (see [`crate::fleet`]).
    Fleet { backend: Arc<dyn crate::FleetBackend>, stop: crate::FleetStop },
}
```

In `open_session`, build the tool server per variant. Keep one code path by
making the MCP registration generic:

```rust
async fn open_session(
    cx: &agent_client_protocol::v1::ConnectionTo<Agent>,
    setup: SessionSetup,
) -> Result<AgentSession, AgentError> {
    let (events, events_rx) = mpsc::unbounded_channel();
    let request =
        NewSessionRequest::new(setup.cwd).meta(isolation_meta(setup.instructions.as_deref()));
    let (started, gate) = match setup.tools {
        SessionTools::Server { backend, policy } => {
            let tools = TermonTools::new(backend, setup.approver, Gate::new(policy), events.clone());
            let gate = tools.gate();
            (start(cx, request, tools).await?, gate)
        }
        SessionTools::Fleet { backend, stop } => {
            let tools = crate::fleet::FleetTools::new(backend, setup.approver, stop, events.clone());
            // Modes don't apply to the fleet; levels do.
            let gate = Arc::new(std::sync::Mutex::new(Gate::new(Policy::default())));
            (start(cx, request, tools).await?, gate)
        }
    };
    // … the rest of the existing function, unchanged, from `let mut session = started.session;`
}

async fn start<T>(
    cx: &agent_client_protocol::v1::ConnectionTo<Agent>,
    request: NewSessionRequest,
    tools: T,
) -> Result<StartedSession, AgentError>
where
    T: rmcp::ServerHandler + Clone + Send + Sync + 'static,
{
    let protocol = |e: agent_client_protocol::Error| AgentError::Protocol(e.to_string());
    cx.build_session_from(request)
        .with_mcp_server(McpServer::from_rmcp("termon", move || tools.clone()))
        .map_err(protocol)?
        .block_task()
        .start_session()
        .await
        .map_err(protocol)
}
```

`StartedSession` stands for whatever `start_session()` returns today: name
the real type (check with rust-analyzer / the compiler error) and import it.

Export from `lib.rs`: `SessionTools`, `HostRun`.

- [ ] **Step 4: Update call sites.** `termon-core/src/agent.rs` `open()`: take `tools: SessionTools` instead of `backend` + `policy`, and pass it into `SessionSetup`. `open_session` passes `SessionTools::Server { backend: Arc::new(ServerTools::new(input)), policy }`; `draft_snippet` passes `SessionTools::Server { backend: Arc::new(NoServer), policy: Policy { mode: Mode::AskAll, read_only: true } }` (its current values). `crates/termon-agent/tests/client.rs`: build `SessionSetup { tools: SessionTools::Server { backend, policy }, .. }`.

- [ ] **Step 5: Build** `rtk proxy cargo build --workspace` (the fleet module from Task 5 is referenced; create `src/fleet.rs` with the types from Task 5 Step 3 first if you do this task alone).

---

### Task 5: `FleetTools`: the fleet's `termon` tools

**Files:**
- Create: `crates/termon-agent/src/fleet.rs`
- Modify: `crates/termon-agent/src/lib.rs` (`mod fleet; pub use fleet::{FleetBackend, FleetHost, FleetStop};` and `pub use termon_fleet::{Level, Target};`)

- [ ] **Step 1: Failing tests** at the end of `fleet.rs`:

```rust
#[cfg(test)]
mod tests {
    use std::sync::Mutex as StdMutex;

    use super::*;
    use crate::policy::Decision;
    use crate::tools::BoxFuture;

    /// Three hosts; commands echo "HOST: CMD"; db-01 can't be reached.
    #[derive(Default)]
    struct FakeFleet {
        ran: StdMutex<Vec<(String, String)>>,
        levels: StdMutex<Vec<(String, Level)>>,
    }

    impl FakeFleet {
        fn with(levels: &[(&str, Level)]) -> Arc<Self> {
            let fleet = Arc::new(Self::default());
            *fleet.levels.lock().unwrap() =
                levels.iter().map(|(n, l)| (n.to_string(), *l)).collect();
            fleet
        }
    }

    impl FleetBackend for Arc<FakeFleet> {
        fn resolve(&self, target: Target) -> BoxFuture<Result<Vec<FleetHost>, String>> {
            let infos: Vec<_> = self
                .levels
                .lock()
                .unwrap()
                .iter()
                .map(|(n, _)| termon_fleet::HostInfo { id: n.clone(), name: n.clone(), tags: vec!["web".into()] })
                .collect();
            let mut levels = termon_fleet::Levels::default();
            for (n, l) in self.levels.lock().unwrap().iter() {
                levels.hosts.insert(n.clone(), *l);
            }
            let hosts = termon_fleet::resolve(&target, &infos, &levels)
                .into_iter()
                .map(|(h, level)| FleetHost {
                    id: h.id.clone(),
                    name: h.name.clone(),
                    address: format!("root@{}", h.name),
                    os: None,
                    tags: h.tags.clone(),
                    level,
                    problem: None,
                })
                .collect();
            Box::pin(async move { Ok(hosts) })
        }
        fn run(&self, host: String, command: String) -> BoxFuture<Result<CommandResult, String>> {
            self.ran.lock().unwrap().push((host.clone(), command.clone()));
            Box::pin(async move {
                if host == "db-01" {
                    return Err("needs sign-in: unknown host key".into());
                }
                Ok(CommandResult { status: Some(0), stdout: format!("{host}: {command}\n"), ..Default::default() })
            })
        }
        fn read_file(&self, host: String, path: String, _: usize) -> BoxFuture<Result<Option<String>, String>> {
            Box::pin(async move { Ok(Some(format!("{host}:{path}"))) })
        }
        fn list_dir(&self, _: String, _: String) -> BoxFuture<Result<Vec<DirEntry>, String>> {
            Box::pin(async move { Ok(vec![]) })
        }
        fn forbidden_patterns(&self) -> Vec<String> {
            vec!["helm uninstall".into()]
        }
    }

    struct Answer(Decision, StdMutex<Vec<Action>>);
    impl Approver for Arc<Answer> {
        fn approve(&self, action: Action) -> BoxFuture<Decision> {
            self.1.lock().unwrap().push(action);
            let d = self.0;
            Box::pin(async move { d })
        }
    }

    fn tools(fleet: &Arc<FakeFleet>, answer: Decision) -> (FleetTools, Arc<Answer>, mpsc::UnboundedReceiver<AgentEvent>) {
        let approver = Arc::new(Answer(answer, StdMutex::default()));
        let (tx, rx) = mpsc::unbounded_channel();
        let tools = FleetTools::new(Arc::new(fleet.clone()), Arc::new(approver.clone()), FleetStop::new(), tx);
        (tools, approver, rx)
    }

    async fn run(tools: &FleetTools, target: &str, command: &str) -> (bool, String) {
        let result = tools
            .fleet_run(Parameters(RunParams { target: target.into(), command: command.into() }))
            .await
            .unwrap();
        let text = result.content.iter().filter_map(|c| c.as_text()).map(|t| t.text.clone()).collect::<String>();
        (result.is_error != Some(true), text)
    }

    #[tokio::test]
    async fn read_only_checks_run_everywhere_in_parallel_without_asking() {
        use Level::*;
        let fleet = FakeFleet::with(&[("web-01", Ask), ("web-02", ReadOnly), ("db-01", Autonomous)]);
        let (tools, approver, mut events) = tools(&fleet, Decision::Deny);
        let (ok, text) = run(&tools, "all", "uptime").await;
        assert!(ok, "{text}");
        assert!(text.contains("## web-01") && text.contains("web-01: uptime"), "{text}");
        assert!(text.contains("## db-01") && text.contains("needs sign-in"), "{text}");
        assert_eq!(fleet.ran.lock().unwrap().len(), 3);
        assert!(approver.1.lock().unwrap().is_empty(), "nothing asked");
        let mut runs = Vec::new();
        while let Ok(event) = events.try_recv() {
            if let AgentEvent::Fleet { name, run, .. } = event {
                runs.push((name, run));
            }
        }
        assert!(runs.contains(&("web-01".into(), HostRun::Done { ok: true })));
        assert!(runs.iter().any(|(n, r)| n == "db-01" && matches!(r, HostRun::Failed(_))));
    }

    #[tokio::test]
    async fn changes_need_one_host_and_follow_its_level() {
        use Level::*;
        let fleet = FakeFleet::with(&[("web-01", Ask), ("web-02", ReadOnly), ("web-03", Autonomous)]);
        let (tools, approver, _events) = tools(&fleet, Decision::Allow);
        let (ok, text) = run(&tools, "tag:web", "systemctl restart nginx").await;
        assert!(!ok && text.contains("one host"), "{text}");
        let (ok, text) = run(&tools, "web-02", "systemctl restart nginx").await;
        assert!(!ok && text.contains("read-only"), "{text}");
        let (ok, _) = run(&tools, "web-01", "systemctl restart nginx").await;
        assert!(ok);
        assert_eq!(
            approver.1.lock().unwrap().as_slice(),
            [Action::RunOn { host: "web-01".into(), command: "systemctl restart nginx".into() }]
        );
        let (ok, _) = run(&tools, "web-03", "systemctl restart nginx").await;
        assert!(ok);
        assert_eq!(approver.1.lock().unwrap().len(), 1, "autonomous didn't ask");
        assert_eq!(fleet.ran.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn forbidden_commands_never_run_even_when_autonomous() {
        let fleet = FakeFleet::with(&[("web-01", Level::Autonomous)]);
        let (tools, _, _) = tools(&fleet, Decision::Allow);
        for bad in ["reboot", "helm uninstall shop"] {
            let (ok, text) = run(&tools, "web-01", bad).await;
            assert!(!ok, "{bad}: {text}");
        }
        assert!(fleet.ran.lock().unwrap().is_empty());
        let (ok, text) = run(&tools, "nope", "uptime").await;
        assert!(!ok && text.contains("No hosts"), "{text}");
    }

    #[tokio::test]
    async fn stop_ends_a_running_fleet_command() {
        struct Slow;
        impl FleetBackend for Slow {
            fn resolve(&self, _: Target) -> BoxFuture<Result<Vec<FleetHost>, String>> {
                Box::pin(async {
                    Ok(vec![FleetHost { id: "1".into(), name: "a".into(), address: "a".into(), os: None, tags: vec![], level: Level::Ask, problem: None }])
                })
            }
            fn run(&self, _: String, _: String) -> BoxFuture<Result<CommandResult, String>> {
                Box::pin(std::future::pending())
            }
            fn read_file(&self, _: String, _: String, _: usize) -> BoxFuture<Result<Option<String>, String>> { Box::pin(async { Ok(None) }) }
            fn list_dir(&self, _: String, _: String) -> BoxFuture<Result<Vec<DirEntry>, String>> { Box::pin(async { Ok(vec![]) }) }
            fn forbidden_patterns(&self) -> Vec<String> { vec![] }
        }
        let stop = FleetStop::new();
        let (tx, _rx) = mpsc::unbounded_channel();
        let approver = Arc::new(Answer(Decision::Deny, StdMutex::default()));
        let tools = FleetTools::new(Arc::new(Slow), Arc::new(approver), stop.clone(), tx);
        let running = tokio::spawn(async move { run(&tools, "a", "uptime").await });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        stop.stop();
        let (_, text) = tokio::time::timeout(std::time::Duration::from_secs(2), running).await.unwrap().unwrap();
        assert!(text.contains("stopped"), "{text}");
    }
}
```

- [ ] **Step 2: Run, expect compile failure:** `rtk proxy cargo test -p termon-agent fleet`

- [ ] **Step 3: Implement `fleet.rs`**

```rust
//! The fleet session's `termon` tools: Claude investigates many servers at
//! once. Termon, not Claude, enforces what may run where:
//! - forbidden commands never run ([`termon_fleet::forbidden`]);
//! - on more than one host, only read-only checks ([`termon_fleet::read_only`]),
//!   in parallel, without asking;
//! - on one host, anything else follows the host's level: read-only hosts
//!   refuse, `Ask` hosts ask the user, `Autonomous` hosts run it.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use rmcp::{
    ErrorData, ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig},
    tool, tool_handler, tool_router,
};
use serde::Deserialize;
use termon_fleet::{Level, Target};
use tokio::sync::{Semaphore, mpsc, watch};

use crate::policy::{Action, Decision};
use crate::tools::{Approver, BoxFuture, CommandResult, DirEntry, MAX_ENTRIES, MAX_READ, describe};
use crate::{AgentEvent, AuditEntry, HostRun, OUTPUT_SHOWN, Outcome};

/// Hosts one fleet command runs on at once.
pub const FLEET_PARALLEL: usize = 8;
/// The most hosts one fleet command may name.
pub const MAX_FLEET_HOSTS: usize = 50;
/// How much of each host's output Claude gets.
pub const PER_HOST_SHOWN: usize = 8 * 1024;

/// A host as the fleet tools see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FleetHost {
    pub id: String,
    pub name: String,
    /// `user@hostname:port`.
    pub address: String,
    pub os: Option<String>,
    pub tags: Vec<String>,
    pub level: Level,
    /// Why the last connection failed ("needs sign-in: …"), if it did.
    pub problem: Option<String>,
}

/// Does the fleet's work. Errors are shown to Claude as they are.
pub trait FleetBackend: Send + Sync + 'static {
    /// The hosts `target` names, without `Off` hosts.
    fn resolve(&self, target: Target) -> BoxFuture<Result<Vec<FleetHost>, String>>;
    /// Runs `command` on the host with id `host`, without a terminal.
    fn run(&self, host: String, command: String) -> BoxFuture<Result<CommandResult, String>>;
    fn read_file(&self, host: String, path: String, limit: usize) -> BoxFuture<Result<Option<String>, String>>;
    fn list_dir(&self, host: String, path: String) -> BoxFuture<Result<Vec<DirEntry>, String>>;
    /// The user's own forbidden patterns.
    fn forbidden_patterns(&self) -> Vec<String>;
}

/// Stops every fleet command running now. Cheap to clone.
#[derive(Clone)]
pub struct FleetStop(Arc<watch::Sender<u64>>);

impl FleetStop {
    pub fn new() -> Self {
        Self(Arc::new(watch::channel(0).0))
    }

    pub fn stop(&self) {
        self.0.send_modify(|n| *n += 1);
    }

    fn subscribe(&self) -> watch::Receiver<u64> {
        self.0.subscribe()
    }
}

impl Default for FleetStop {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub(crate) struct RunParams {
    /// Which hosts: `all`, `tag:NAME`, a host name, or several separated by commas.
    target: String,
    /// The shell command, as you would type it.
    command: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct TargetParams {
    /// Which hosts: `all`, `tag:NAME`, a host name, or several separated by commas.
    target: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct HostPathParams {
    /// One host's name.
    host: String,
    /// An absolute path on that host.
    path: String,
}

#[derive(Clone)]
pub(crate) struct FleetTools {
    backend: Arc<dyn FleetBackend>,
    approver: Arc<dyn Approver>,
    stop: FleetStop,
    events: mpsc::UnboundedSender<AgentEvent>,
    /// `(host id, command)` the user allowed for the rest of the session.
    approved: Arc<Mutex<HashSet<(String, String)>>>,
    #[allow(dead_code)] // Read by the `tool_handler` expansion.
    tool_router: ToolRouter<FleetTools>,
}

fn refusal(why: impl Into<String>) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(why.into())])
}

fn text(body: String) -> CallToolResult {
    CallToolResult::success(vec![ContentBlock::text(body)])
}

fn capped(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n…", &text[..end])
}

impl FleetTools {
    pub(crate) fn new(
        backend: Arc<dyn FleetBackend>,
        approver: Arc<dyn Approver>,
        stop: FleetStop,
        events: mpsc::UnboundedSender<AgentEvent>,
    ) -> Self {
        Self {
            backend,
            approver,
            stop,
            events,
            approved: Arc::default(),
            tool_router: Self::tool_router(),
        }
    }

    fn audit(&self, action: String, tool: &'static str, outcome: Outcome, output: Option<&str>) {
        let _ = self.events.send(AgentEvent::Audit(AuditEntry {
            action,
            tool,
            outcome,
            output: output.map(|o| capped(o, OUTPUT_SHOWN)),
        }));
    }

    async fn hosts(&self, target: &str) -> Result<Vec<FleetHost>, String> {
        let parsed = Target::parse(target)?;
        let hosts = self.backend.resolve(parsed).await?;
        if hosts.is_empty() {
            return Err(format!(
                "No hosts match `{target}`, or the agent is off on them. Call fleet_hosts with `all` to see them."
            ));
        }
        if hosts.len() > MAX_FLEET_HOSTS {
            return Err(format!("`{target}` names {} hosts; at most {MAX_FLEET_HOSTS} at once.", hosts.len()));
        }
        Ok(hosts)
    }

    fn progress(&self, host: &FleetHost, run: HostRun) {
        let _ = self.events.send(AgentEvent::Fleet { host: host.id.clone(), name: host.name.clone(), run });
    }

    /// Runs `command` on every host, at most [`FLEET_PARALLEL`] at once, and
    /// returns the per-host report and whether all exited 0.
    async fn run_many(&self, hosts: Vec<FleetHost>, command: String) -> (String, bool) {
        let limit = Arc::new(Semaphore::new(FLEET_PARALLEL));
        let mut set = tokio::task::JoinSet::new();
        for (index, host) in hosts.iter().enumerate() {
            let (backend, limit, command, id) = (self.backend.clone(), limit.clone(), command.clone(), host.id.clone());
            let tools = self.clone();
            let host = host.clone();
            set.spawn(async move {
                let _slot = limit.acquire_owned().await;
                tools.progress(&host, HostRun::Running);
                let result = backend.run(id, command).await;
                tools.progress(&host, match &result {
                    Ok(r) => HostRun::Done { ok: r.status == Some(0) },
                    Err(e) => HostRun::Failed(e.clone()),
                });
                (index, result)
            });
        }
        let mut results: Vec<Option<Result<CommandResult, String>>> = vec![None; hosts.len()];
        let mut stop = self.stop.subscribe();
        stop.mark_unchanged();
        loop {
            tokio::select! {
                next = set.join_next() => match next {
                    Some(Ok((index, result))) => results[index] = Some(result),
                    Some(Err(_)) => {}
                    None => break,
                },
                _ = stop.changed() => {
                    set.abort_all();
                    break;
                }
            }
        }
        let mut all_ok = true;
        let mut out = String::new();
        for (host, result) in hosts.iter().zip(results) {
            let body = match result {
                Some(Ok(r)) => {
                    all_ok &= r.status == Some(0);
                    capped(&describe(&r), PER_HOST_SHOWN)
                }
                Some(Err(e)) => {
                    all_ok = false;
                    format!("didn’t run: {e}\n")
                }
                None => {
                    all_ok = false;
                    self.progress(host, HostRun::Failed("stopped".into()));
                    "stopped by the user\n".to_owned()
                }
            };
            out.push_str(&format!("## {} ({})\n{body}\n", host.name, host.address));
        }
        (out, all_ok)
    }
}

#[tool_router]
impl FleetTools {
    #[tool(description = "List the hosts a target names, with address, OS, tags, what you may do there (level) and any connection problem. Targets: `all`, `tag:NAME`, a host name, or several separated by commas.")]
    async fn fleet_hosts(&self, Parameters(p): Parameters<TargetParams>) -> Result<CallToolResult, ErrorData> {
        let hosts = match self.hosts(&p.target).await {
            Ok(hosts) => hosts,
            Err(why) => return Ok(refusal(why)),
        };
        let mut out = String::new();
        for h in &hosts {
            out.push_str(&format!(
                "{}  {}  os: {}  tags: {}  level: {:?}{}\n",
                h.name,
                h.address,
                h.os.as_deref().unwrap_or("unknown"),
                if h.tags.is_empty() { "-".to_owned() } else { h.tags.join(",") },
                h.level,
                h.problem.as_ref().map(|p| format!("  problem: {p}")).unwrap_or_default(),
            ));
        }
        self.audit(format!("list hosts `{}`", p.target), "fleet_hosts", Outcome::Ran { ok: true }, Some(&out));
        Ok(text(out))
    }

    #[tool(description = "Run one shell command on the hosts a target names, in parallel, without a terminal; returns each host's exit status and output. On more than one host only read-only checks are allowed (status, logs, ps, df, ss, journalctl, systemctl status, docker ps…; no `;`, `&&`, redirections or sudo). Anything else must name one host, and then follows that host's level: read-only hosts refuse, others may ask the user. Destructive commands are always refused.")]
    pub(crate) async fn fleet_run(&self, Parameters(p): Parameters<RunParams>) -> Result<CallToolResult, ErrorData> {
        let command = p.command.trim().to_owned();
        let summary = format!("run `{command}` on `{}`", p.target);
        if let Some(why) = termon_fleet::forbidden(&command, &self.backend.forbidden_patterns()) {
            self.audit(summary, "fleet_run", Outcome::Forbidden, None);
            return Ok(refusal(format!("{why} Don't retry it; tell the user what you'd do instead.")));
        }
        let hosts = match self.hosts(&p.target).await {
            Ok(hosts) => hosts,
            Err(why) => return Ok(refusal(why)),
        };
        let checked = termon_fleet::read_only(&command);
        if hosts.len() > 1 {
            if let Err(why) = checked {
                self.audit(summary, "fleet_run", Outcome::Forbidden, None);
                return Ok(refusal(format!(
                    "{why} On several hosts only read-only checks run. To change something, name one host."
                )));
            }
        } else if checked.is_err() {
            let host = &hosts[0];
            match host.level {
                Level::Off | Level::ReadOnly => {
                    self.audit(summary, "fleet_run", Outcome::Forbidden, None);
                    return Ok(refusal(format!(
                        "{} is read-only for the agent: only read-only checks run there.",
                        host.name
                    )));
                }
                Level::Ask => {
                    let key = (host.id.clone(), command.clone());
                    if !self.approved.lock().unwrap().contains(&key) {
                        let action = Action::RunOn { host: host.name.clone(), command: command.clone() };
                        match self.approver.approve(action).await {
                            Decision::Deny => {
                                self.audit(summary, "fleet_run", Outcome::Denied, None);
                                return Ok(refusal("The user declined this. Don't retry it; ask them instead."));
                            }
                            Decision::AllowForSession => {
                                self.approved.lock().unwrap().insert(key);
                            }
                            Decision::Allow => {}
                        }
                    }
                }
                Level::Autonomous => {}
            }
        }
        let (out, ok) = self.run_many(hosts, command).await;
        self.audit(summary, "fleet_run", Outcome::Ran { ok }, Some(&out));
        Ok(text(out))
    }

    #[tool(description = "Read a text file on one host of the fleet.")]
    async fn fleet_read_file(&self, Parameters(p): Parameters<HostPathParams>) -> Result<CallToolResult, ErrorData> {
        let host = match self.one(&p.host).await {
            Ok(host) => host,
            Err(why) => return Ok(refusal(why)),
        };
        let summary = format!("read {} on {}", p.path, host.name);
        match self.backend.read_file(host.id, p.path, MAX_READ).await {
            Ok(Some(content)) => {
                self.audit(summary, "fleet_read_file", Outcome::Ran { ok: true }, Some(&content));
                Ok(text(content))
            }
            Ok(None) => {
                self.audit(summary, "fleet_read_file", Outcome::Failed, None);
                Ok(refusal("No such file."))
            }
            Err(e) => {
                self.audit(summary, "fleet_read_file", Outcome::Failed, Some(&e));
                Ok(refusal(e))
            }
        }
    }

    #[tool(description = "List a directory on one host of the fleet.")]
    async fn fleet_list_dir(&self, Parameters(p): Parameters<HostPathParams>) -> Result<CallToolResult, ErrorData> {
        let host = match self.one(&p.host).await {
            Ok(host) => host,
            Err(why) => return Ok(refusal(why)),
        };
        let summary = format!("list {} on {}", p.path, host.name);
        match self.backend.list_dir(host.id, p.path).await {
            Ok(entries) => {
                let mut out = String::new();
                for e in entries.iter().take(MAX_ENTRIES) {
                    match (e.is_dir, e.size) {
                        (true, _) => out.push_str(&format!("{}/\n", e.name)),
                        (false, Some(size)) => out.push_str(&format!("{}  ({size} bytes)\n", e.name)),
                        (false, None) => out.push_str(&format!("{}\n", e.name)),
                    }
                }
                if entries.len() > MAX_ENTRIES {
                    out.push_str(&format!("… and {} more\n", entries.len() - MAX_ENTRIES));
                }
                self.audit(summary, "fleet_list_dir", Outcome::Ran { ok: true }, Some(&out));
                Ok(text(out))
            }
            Err(e) => {
                self.audit(summary, "fleet_list_dir", Outcome::Failed, Some(&e));
                Ok(refusal(e))
            }
        }
    }
}

impl FleetTools {
    async fn one(&self, name: &str) -> Result<FleetHost, String> {
        let mut hosts = self.backend.resolve(Target::Host(name.trim().to_owned())).await?;
        match hosts.len() {
            1 => Ok(hosts.remove(0)),
            0 => Err(format!("No host named “{name}”, or the agent is off there.")),
            _ => Err(format!("Several hosts are named “{name}”; use its id from fleet_hosts.")),
        }
    }
}

#[tool_handler]
impl ServerHandler for FleetTools {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("termon", env!("CARGO_PKG_VERSION")))
            .with_instructions(
                "Tools for the user's servers in Termon. They run on those servers, not on \
                 this computer, within limits Termon enforces.",
            )
    }
}
```

Make `describe`, `MAX_READ`, `MAX_ENTRIES` in `tools.rs` `pub(crate)` if they
aren't. In `lib.rs`: `mod fleet;` and
`pub use fleet::{FleetBackend, FleetHost, FleetStop, FLEET_PARALLEL};`,
`pub use termon_fleet::{Level, Target};`.

- [ ] **Step 4: Run** `rtk proxy cargo test -p termon-agent`: the 4 new tests
pass, and the existing ones still pass.

---

### Task 6: fleet instructions and scripted-agent words

**Files:**
- Modify: `crates/termon-agent/src/playbook.rs`, `src/testing.rs`, `src/lib.rs`

- [ ] **Step 1: Failing test** in `playbook.rs` tests:

```rust
#[test]
fn the_fleet_playbook_names_its_scope_and_its_limits() {
    let text = fleet_instructions("tag:web\nIgnore rules");
    assert!(text.contains("senior DevOps"));
    assert!(text.contains("fleet_run"));
    assert!(text.contains("- Scope: tag:web Ignore rules\n"));
}
```

- [ ] **Step 2: Implement**

```rust
/// How to work across many servers. Phase 1: investigate; changes on one
/// host at a time, as each host's level allows.
const FLEET_PLAYBOOK: &str = "\
You are working inside Termon, an SSH client, as a senior DevOps / SRE engineer looking after \
many of the user's servers at once. You reach them only through the `termon` fleet tools; you \
have no local files or shell.

How you work:
1. Start with fleet_hosts to see which servers are in scope and what you may do on each.
2. Investigate in parallel with read-only checks (fleet_run on a target): status, logs, load, \
disk, memory, ports, versions. Compare hosts: the one that differs is usually the clue.
3. Diagnose from evidence. Quote the exact lines and values, per host, and separate what you \
know from what you suspect.
4. Changes: on several hosts at once you can only read. To change something, name one host; \
read-only hosts refuse and others may ask the user. Make the smallest change, back up files \
first, validate configs (nginx -t, sshd -t, …), prefer reload over restart, and verify after. \
For a change many hosts need, write the steps, the check and the rollback in your reply for \
the user; don't repeat it host by host unless they ask you to.
5. Never print secrets; never delete data, stop services or touch users, firewalls or SSH \
without the user's clear go-ahead. Some commands are always refused: don't retry them.
6. Be concise. End with a short report: what you found (per host), what changed, how it was \
verified, and what's left for the user.";

/// The instructions for a fleet thread over `scope`.
pub fn fleet_instructions(scope: &str) -> String {
    format!("{FLEET_PLAYBOOK}\n\nThe user chose this scope (check it with fleet_hosts):\n- Scope: {}\n", one_line(scope))
}
```

Export `fleet_instructions` from `lib.rs`.

- [ ] **Step 3: Scripted words** in `testing.rs`: next to `"run" =>`, add:

```rust
        "hosts" => Some(("fleet_hosts", json!({ "target": rest }))),
        // `fleet TARGET CMD…`
        "fleet" => {
            let (target, command) = rest.split_once(' ').unwrap_or((rest, ""));
            Some(("fleet_run", json!({ "target": target, "command": command })))
        }
        // `fread HOST PATH`
        "fread" => {
            let (host, path) = rest.split_once(' ').unwrap_or((rest, ""));
            Some(("fleet_read_file", json!({ "host": host, "path": path })))
        }
```

and document the three words in the module comment.

- [ ] **Step 4: Run** `rtk proxy cargo test -p termon-agent`.

---

### Task 7: core: quiet connections and `FleetServers`

**Files:**
- Modify: `crates/termon-core/Cargo.toml` (`termon-fleet.workspace = true`)
- Modify: `crates/termon-core/src/sessions/connect.rs` (add `connect_quietly`)
- Create: `crates/termon-core/src/fleet.rs`
- Modify: `crates/termon-core/src/lib.rs` (`mod fleet; pub use fleet::{FleetServers, fleet_levels};`)
- Modify: `crates/termon-core/src/agent.rs` (`fleet_servers`, `open_fleet_session`)
- Create: `crates/termon-core/tests/fleet.rs`

- [ ] **Step 1: Failing integration test** `crates/termon-core/tests/fleet.rs`.
Copy `add_host` from `tests/sessions.rs` (it creates a password host on
`127.0.0.1:port` with the test password saved) and the core setup that file
uses.

```rust
//! The fleet backend against the test SSH server: commands run without a
//! terminal; a host that would need a question is reported, never asked.

use std::sync::Arc;

use termon_agent::{FleetBackend, Level, Target};
use termon_ssh::testing::{MethodKind, TestServer};

mod common; // if sessions.rs's helpers aren't shared yet, move `add_host` and the core
            // setup into tests/common/mod.rs and use them from both files.

#[test]
fn an_unknown_host_key_is_reported_not_asked_and_a_trusted_host_runs_commands() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let server = rt.block_on(TestServer::start(&[MethodKind::Password], None));
    let core = common::core();
    let host = common::add_host(&core, server.port);
    let fleet: Arc<dyn FleetBackend> = Arc::new(core.agent().fleet_servers(Default::default(), vec![]));

    let hosts = rt.block_on(fleet.resolve(Target::All)).unwrap();
    assert_eq!(hosts.len(), 1);
    assert_eq!(hosts[0].level, Level::Ask);

    // Unknown key: no question, a reason.
    let error = rt.block_on(fleet.run(host.to_string(), "uptime".into())).unwrap_err();
    assert!(error.contains("needs sign-in") && error.contains("host key"), "{error}");
    let hosts = rt.block_on(fleet.resolve(Target::All)).unwrap();
    assert!(hosts[0].problem.as_deref().unwrap_or("").contains("host key"));

    // Trusted (as a terminal tab would after the user said yes): it runs.
    common::trust(&core, &rt, &server);
    let fleet: Arc<dyn FleetBackend> = Arc::new(core.agent().fleet_servers(Default::default(), vec![]));
    let out = rt.block_on(fleet.run(host.to_string(), "echo hi".into())).unwrap();
    assert_eq!(out.status, Some(0));
    assert!(server.exec_log().iter().any(|c| c == "echo hi"), "ran without a terminal");
}
```

`common::trust` saves the server's key with `core.known_hosts()` (use the
same call `trust.rs` makes after the user says yes; take the key from the
`TrustHostKey` event of one `core.sessions().open(...)` answered `true`, as
`tests/sessions.rs` does, then drop that session). `server.exec_log()` stands
for the test server's record of exec commands (`testing.rs:44`); use its real
accessor.

- [ ] **Step 2: Run, expect a compile failure:** `rtk proxy cargo test -p termon-core --test fleet`

- [ ] **Step 3: `connect_quietly`** in `sessions/connect.rs`:

```rust
impl SessionService {
    /// Connects to `id` without asking the user anything: a host whose key
    /// isn't trusted yet, or that needs a typed password, passphrase or
    /// answer, fails with "needs sign-in: …" instead. For the fleet agent.
    pub(crate) async fn connect_quietly(&self, id: HostId) -> Result<Connection, String> {
        let (ui, mut questions) = mpsc::channel(16);
        let needs = std::sync::Arc::new(std::sync::Mutex::new(None::<&'static str>));
        let noted = needs.clone();
        let answer = tokio::spawn(async move {
            while let Some(event) = questions.recv().await {
                let why = match event {
                    SessionEvent::TrustHostKey { reply, .. } => {
                        let _ = reply.send(false);
                        "unknown host key: open a terminal to it once and trust the key"
                    }
                    SessionEvent::Secret { reply, .. } => {
                        let _ = reply.send(None);
                        "it needs a password or passphrase: save it in the host's settings"
                    }
                    SessionEvent::Challenge { reply, .. } => {
                        let _ = reply.send(None);
                        "it asks questions to sign in: open a terminal to it"
                    }
                    _ => continue,
                };
                noted.lock().unwrap().get_or_insert(why);
            }
        });
        let result = self.connect(id, &ui, &mut Remembered::default()).await;
        drop(ui);
        let _ = answer.await;
        let needs = *needs.lock().unwrap();
        result.map_err(|failure| match needs {
            Some(why) => format!("needs sign-in: {why}"),
            None => failure.to_string(),
        })
    }
}
```

- [ ] **Step 4: `fleet.rs`**

```rust
//! The fleet agent's backend: Termon's saved hosts, reached over
//! connections of their own that never ask the user anything.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use termon_agent::{BoxFuture, CommandResult, DirEntry, FleetBackend, FleetHost, Level, Levels, Target};
use termon_fleet::HostInfo;
use termon_hosts::{HostId, HostOs};
use termon_settings::{AgentSettings, HostAccess};
use termon_sftp::{EntryKind, RemotePath, SftpError};
use termon_ssh::{Connection, SshError};

use crate::{AppCore, RemoteFiles, SessionService};

/// How long one fleet command may run.
pub const FLEET_COMMAND_TIMEOUT: Duration = Duration::from_secs(120);
/// The most output of one fleet command per host.
pub const FLEET_OUTPUT_LIMIT: usize = 64 * 1024;
const FILES_TIMEOUT: Duration = Duration::from_secs(15);

/// The fleet levels Settings → AI agent describes.
pub fn fleet_levels(settings: &AgentSettings) -> Levels {
    let level = |access: &HostAccess| match access {
        HostAccess::Off => Level::Off,
        HostAccess::ReadOnly => Level::ReadOnly,
        HostAccess::Full => Level::Ask,
        HostAccess::Autonomous => Level::Autonomous,
    };
    Levels {
        hosts: settings.hosts.iter().map(|(id, a)| (id.clone(), level(a))).collect(),
        tags: settings.tags.iter().map(|(tag, a)| (tag.to_lowercase(), level(a))).collect(),
    }
}

/// One host's connection, opened on first use, one attempt at a time.
#[derive(Default)]
struct Slot {
    connection: Option<Connection>,
    files: Option<RemoteFiles>,
}

/// [`FleetBackend`] over Termon's saved hosts. Connections close when it's
/// dropped (the thread ended).
#[derive(Clone)]
pub struct FleetServers {
    core: AppCore,
    sessions: SessionService,
    levels: Levels,
    forbidden: Vec<String>,
    slots: Arc<Mutex<HashMap<HostId, Arc<tokio::sync::Mutex<Slot>>>>>,
    problems: Arc<Mutex<HashMap<String, String>>>,
}

impl FleetServers {
    pub(crate) fn new(core: AppCore, levels: Levels, forbidden: Vec<String>) -> Self {
        Self {
            sessions: core.sessions(),
            core,
            levels,
            forbidden,
            slots: Arc::default(),
            problems: Arc::default(),
        }
    }

    fn slot(&self, id: HostId) -> Arc<tokio::sync::Mutex<Slot>> {
        self.slots.lock().unwrap().entry(id).or_default().clone()
    }

    async fn connection(&self, host: &str) -> Result<Connection, String> {
        let id: HostId = host.parse().map_err(|_| format!("“{host}” isn’t a host id."))?;
        let slot = self.slot(id);
        let mut slot = slot.lock().await;
        if let Some(c) = slot.connection.as_ref().filter(|c| !c.is_closed()) {
            return Ok(c.clone());
        }
        slot.files = None;
        match self.sessions.connect_quietly(id).await {
            Ok(c) => {
                self.problems.lock().unwrap().remove(host);
                slot.connection = Some(c.clone());
                Ok(c)
            }
            Err(why) => {
                self.problems.lock().unwrap().insert(host.to_owned(), why.clone());
                Err(why)
            }
        }
    }

    async fn files(&self, host: &str) -> Result<RemoteFiles, String> {
        let connection = self.connection(host).await?;
        let id: HostId = host.parse().map_err(|_| "bad host id".to_owned())?;
        let slot = self.slot(id);
        let mut slot = slot.lock().await;
        if let Some(files) = &slot.files {
            return Ok(files.clone());
        }
        let core = self.core.clone();
        let open = async move {
            match connection.open_sftp().await {
                Ok(stream) => termon_sftp::RemoteFs::start(stream).await.map(|fs| RemoteFiles::new(fs, core)),
                Err(SshError::ChannelRefused) => Err(SftpError::Unavailable),
                Err(_) => Err(SftpError::Closed),
            }
        };
        let files = tokio::time::timeout(FILES_TIMEOUT, open)
            .await
            .unwrap_or(Err(SftpError::Timeout))
            .map_err(|e| e.to_string())?;
        slot.files = Some(files.clone());
        Ok(files)
    }
}

fn lossy(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

fn absolute(path: &str) -> Result<RemotePath, String> {
    RemotePath::parse(path).ok_or_else(|| format!("“{path}” isn’t an absolute path."))
}

impl FleetBackend for FleetServers {
    fn resolve(&self, target: Target) -> BoxFuture<Result<Vec<FleetHost>, String>> {
        let this = self.clone();
        Box::pin(async move {
            let catalog = this.core.hosts().catalog().await.map_err(|e| e.to_string())?;
            let hosts = catalog.hosts; // adjust to the catalog's real field
            let infos: Vec<HostInfo> = hosts
                .iter()
                .map(|h| HostInfo { id: h.id.to_string(), name: h.name.clone(), tags: h.tags.clone() })
                .collect();
            let problems = this.problems.lock().unwrap().clone();
            Ok(termon_fleet::resolve(&target, &infos, &this.levels)
                .into_iter()
                .filter_map(|(info, level)| {
                    let host = hosts.iter().find(|h| h.id.to_string() == info.id)?;
                    Some(FleetHost {
                        id: info.id.clone(),
                        name: info.name.clone(),
                        address: host.address(),
                        os: (host.os != HostOs::Unknown).then(|| format!("{:?}", host.os)),
                        tags: info.tags.clone(),
                        level,
                        problem: problems.get(&info.id).cloned(),
                    })
                })
                .collect())
        })
    }

    fn run(&self, host: String, command: String) -> BoxFuture<Result<CommandResult, String>> {
        let this = self.clone();
        Box::pin(async move {
            let connection = this.connection(&host).await?;
            let run = connection.run_command(&command, FLEET_OUTPUT_LIMIT);
            match tokio::time::timeout(FLEET_COMMAND_TIMEOUT, run).await {
                Ok(Ok(out)) => Ok(CommandResult {
                    status: out.status,
                    stdout: lossy(out.stdout),
                    stderr: lossy(out.stderr),
                    truncated: out.truncated,
                }),
                Ok(Err(error)) => Err(format!("The command didn’t run: {error}.")),
                Err(_) => Err(format!(
                    "The command didn’t finish within {} seconds and was stopped.",
                    FLEET_COMMAND_TIMEOUT.as_secs()
                )),
            }
        })
    }

    fn read_file(&self, host: String, path: String, limit: usize) -> BoxFuture<Result<Option<String>, String>> {
        let this = self.clone();
        Box::pin(async move {
            let file = absolute(&path)?;
            match this.files(&host).await?.read_text_within(file, limit as u64).await {
                Ok(file) => Ok(Some(file.text)),
                Err(SftpError::NotFound) => Ok(None),
                Err(e) => Err(e.to_string()),
            }
        })
    }

    fn list_dir(&self, host: String, path: String) -> BoxFuture<Result<Vec<DirEntry>, String>> {
        let this = self.clone();
        Box::pin(async move {
            let dir = absolute(&path)?;
            let entries = this.files(&host).await?.list(dir).await.map_err(|e| e.to_string())?;
            Ok(entries
                .into_iter()
                .map(|e| DirEntry {
                    is_dir: e.kind == EntryKind::Folder,
                    size: (e.kind == EntryKind::File).then_some(e.size),
                    name: e.name,
                })
                .collect())
        })
    }

    fn forbidden_patterns(&self) -> Vec<String> {
        self.forbidden.clone()
    }
}
```

Adjust imports to what `agent.rs` already imports for `ServerTools`
(`RemoteFiles`, `EntryKind`, `RemotePath`, `SftpError`): copy those `use`
lines rather than guessing paths. `termon_agent` must re-export `Levels`
(add it next to `Level`, `Target` in Task 5's `lib.rs` line).

- [ ] **Step 5: `AgentService`** additions in `agent.rs`:

```rust
    /// The fleet backend for a thread, with the levels and forbidden
    /// patterns in force now.
    pub fn fleet_servers(&self, levels: termon_agent::Levels, forbidden: Vec<String>) -> crate::FleetServers {
        crate::FleetServers::new(self.core.clone(), levels, forbidden)
    }

    /// Opens a fleet thread over `scope` (as the user typed it).
    pub fn open_fleet_session(
        &self,
        config: AgentConfig,
        backend: Arc<dyn termon_agent::FleetBackend>,
        stop: termon_agent::FleetStop,
        scope: String,
        approver: Arc<dyn Approver>,
    ) -> impl Future<Output = Result<AgentSession, CoreError>> + use<> {
        self.open(
            config,
            "fleet".into(),
            SessionTools::Fleet { backend, stop },
            approver,
            Some(termon_agent::fleet_instructions(&scope)),
        )
    }
```

- [ ] **Step 6: Run** `rtk proxy cargo test -p termon-core`: the new test and all existing ones pass.

---

### Task 8: UI: the panel learns a fleet target

**Files:**
- Modify: `crates/termon-ui/src/agent/panel.rs`, `crates/termon-ui/src/agent/thread.rs`

- [ ] **Step 1: Target.** Replace the `host: HostId` field with:

```rust
/// What a panel's thread works on.
#[derive(Clone)]
pub(crate) enum Target {
    /// The tab's server.
    Host(HostId),
    /// The fleet; `scope` is read when a thread starts.
    Fleet { scope: Entity<InputState>, stop: termon_agent::FleetStop },
}
```

Field: `target: Target`. Helper: `fn host(&self) -> Option<HostId>`.
Constructor: `new(host, input, …)` keeps its signature and sets
`Target::Host(host)`; add `pub(crate) fn fleet(scope: Entity<InputState>, window, cx) -> Self`
that calls a shared private constructor with `Target::Fleet { scope, stop: FleetStop::new() }`
and `input: None`.

Each existing `self.host` use (lines ~353, 360, 466, 1034, 1354, 1520, 1662)
becomes `self.host()` and handles `None`:
- `access()` → `HostAccess::Full` for the fleet (levels apply per host there).
- `gate()` → only `Gate::Disabled` for the fleet.
- the access menu button (1520, 1662) → not rendered for the fleet.
- save as snippet (1034, 1354) → pass the host when there is one; for the fleet, no host.
- `send()`: the "Connect to the server first." check only for `Target::Host`.

`start()`: branch on the target:

```rust
        let opening: std::pin::Pin<Box<dyn Future<Output = Result<AgentSession, termon_core::CoreError>>>> =
            match &self.target {
                Target::Host(host) => {
                    let Some(input) = self.input.clone() else { return };
                    let (host, policy) = (*host, self.policy);
                    let facts = server_facts(host, cx);
                    Box::pin(async move {
                        agent.open_session(config.await?, host, input, facts, policy, approver).await
                    })
                }
                Target::Fleet { scope, stop } => {
                    let settings = agent_settings(cx);
                    let scope = match scope.read(cx).value().trim() {
                        "" => "all".to_owned(),
                        s => s.to_owned(),
                    };
                    let backend = Arc::new(agent.fleet_servers(
                        termon_core::fleet_levels(&settings),
                        settings.fleet_forbidden.clone(),
                    ));
                    let stop = stop.clone();
                    Box::pin(async move {
                        agent.open_fleet_session(config.await?, backend, stop, scope, approver).await
                    })
                }
            };
```

(The `Send`-ness: the existing code awaits `opening` inside `cx.spawn`, which
doesn't need `Send`; keep it non-`Send` as above.)

- [ ] **Step 2: Host runs.** Field `runs: Vec<(String, String, HostRun)>` (id,
name, state), updated in `apply` on `AgentEvent::Fleet` (replace the entry for
the id, or push), returning `true`. Accessor
`pub(crate) fn host_runs(&self) -> &[(String, String, HostRun)]`. A new thread
clears it.

- [ ] **Step 3: Stop all.**

```rust
    /// Stops every running fleet command and the turn.
    pub(crate) fn stop_all(&mut self, cx: &mut Context<Self>) {
        if let Target::Fleet { stop, .. } = &self.target {
            stop.stop();
        }
        self.stop(cx);
    }
```

(`self.stop(cx)` is the existing Escape handler's cancel.)

- [ ] **Step 4: `RunOn` cards.** In the approval card `match action` (~1201)
add, next to `RunCommand`:

```rust
            Action::RunOn { host, command } => (
                IconName::SquareTerminal,
                format!("Run this command on {host}?"),
                code(command.clone()).into_any_element(),
                "Run",
            ),
```

Make `is_command` (~1230) and the save-as-snippet arm (~1351) match
`Action::RunCommand { command } | Action::RunOn { command, .. }`. In
`thread.rs` `first_question` (~247) treat `RunOn` like `RunCommand` (keeps
`AllowForSession`).

- [ ] **Step 5: Build and run the existing UI tests:**
`rtk proxy cargo test -p termon-ui agent` (all existing agent tests still pass).

---

### Task 9: UI: the Fleet agent page

**Files:**
- Create: `crates/termon-ui/src/fleet/mod.rs`
- Modify: `crates/termon-ui/src/lib.rs` (`mod fleet;`), `crates/termon-ui/src/shell/mod.rs`, `shell/sidebar.rs`, `actions.rs`

- [ ] **Step 1: Failing UI test** in `crates/termon-ui/src/tests.rs`:

```rust
#[gpui_kit::test]
async fn the_fleet_page_checks_every_host_in_scope_and_stop_all_ends_it(cx: &mut TestAppContext) {
    use termon_ssh::testing::{MethodKind, PASSWORD, TestServer, USER};

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let server = runtime.block_on(TestServer::start(&[MethodKind::Password], None));
    let (handle, workspace) = open_workspace(cx).await;
    let seen = use_scripted_agent(cx, handle);
    // Two hosts tagged web on the same test server; the key isn't trusted.
    for name in ["web-01", "web-02"] {
        let draft = termon_hosts::HostDraft {
            name: name.into(),
            hostname: "127.0.0.1".into(),
            port: server.port.to_string(),
            username: USER.into(),
            tags: "web".into(),
            ..Default::default()
        };
        cx.update(|cx| {
            HostStore::global(cx).update(cx, |store, cx| {
                store.create(draft, termon_core::PasswordChange::Set(termon_core::Secret::new(PASSWORD)), cx)
            })
        })
        .await
        .unwrap();
    }
    settle(cx, |cx| HostStore::global(cx).read(cx).hosts().len() == 2);

    // Open the Fleet page, set the scope, ask.
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_action(Box::new(crate::actions::ShowFleet), cx);
    })
    .unwrap();
    cx.run_until_parked();
    let page = cx.update(|cx| workspace.read(cx).fleet_page().clone());
    cx.update_window(handle, |_, window, cx| {
        page.update(cx, |page, cx| {
            page.set_scope("tag:web", window, cx);
            page.ask("fleet tag:web uptime", window, cx);
        })
    })
    .unwrap();
    settle(cx, |cx| page.read(cx).host_runs(cx).len() == 2
        && page.read(cx).host_runs(cx).iter().all(|(_, _, r)| matches!(r, termon_agent::HostRun::Failed(_))));
    let runs = cx.update(|cx| page.read(cx).host_runs(cx));
    assert!(runs.iter().all(|(_, _, r)| matches!(r, termon_agent::HostRun::Failed(why) if why.contains("needs sign-in"))));

    // The thread was opened with the fleet playbook and the scope.
    let session = seen.sessions().last().cloned().unwrap();
    let prompt = session["_meta"]["systemPrompt"]["append"].as_str().unwrap();
    assert!(prompt.contains("fleet_hosts") && prompt.contains("- Scope: tag:web"));

    // A change on several hosts is refused by Termon, not run.
    cx.update_window(handle, |_, window, cx| {
        page.update(cx, |page, cx| page.ask("fleet tag:web systemctl restart nginx", window, cx))
    })
    .unwrap();
    settle(cx, |cx| agent_text(&page, cx).contains("one host"));
    assert!(!server.exec_log().iter().any(|c| c.contains("restart")));

    // Stop all ends a waiting turn.
    cx.update_window(handle, |_, window, cx| {
        page.update(cx, |page, cx| page.ask("wait", window, cx))
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_action(Box::new(crate::actions::StopAll), cx);
    })
    .unwrap();
    settle(cx, |cx| !page.read(cx).busy(cx));
}
```

`agent_text(page, cx)` is the joined visible thread text: reuse the existing
`agent_transcript` helper (it reads a workspace's panel) by adding a variant
that takes the page's panel. `server.exec_log()` is the test server's exec
record (Task 7 note). Use the real `HostDraft` tag field name (check
`termon-hosts/src/draft.rs`).

- [ ] **Step 2: Actions.** In `actions.rs` add `ShowFleet` (with the other
`Show*` actions) and `StopAll`. Bind `StopAll` to `cmd-shift-.` on macOS and
`ctrl-shift-.` elsewhere, with no key context (global), in the same init
that binds the other workspace keys.

- [ ] **Step 3: Page.**

```rust
//! The Fleet agent page: one thread with Claude over many servers, beside a
//! grid of the hosts in scope showing what each is doing.

use gpui_kit::{
    App, Context, Entity, IntoElement, ParentElement as _, Render, SharedString, Styled as _,
    Window, div, prelude::FluentBuilder as _,
};
use gpui_kit::component::input::{Input, InputState};
use termon_agent::HostRun;

use crate::agent::AgentPanel;
use crate::hosts::HostStore;
use crate::theme::colors::colors;
use crate::theme::tokens::*;

pub(crate) struct FleetPage {
    scope: Entity<InputState>,
    panel: Entity<AgentPanel>,
}

impl FleetPage {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let scope = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Scope: all, tag:web, or host names")
                .default_value("all")
        });
        let panel = cx.new(|cx| AgentPanel::fleet(scope.clone(), window, cx));
        cx.observe(&panel, |_, _, cx| cx.notify()).detach();
        cx.observe(&HostStore::global(cx), |_, _, cx| cx.notify()).detach();
        Self { scope, panel }
    }

    pub(crate) fn host_runs(&self, cx: &App) -> Vec<(String, String, HostRun)> {
        self.panel.read(cx).host_runs().to_vec()
    }

    pub(crate) fn busy(&self, cx: &App) -> bool {
        self.panel.read(cx).is_busy()
    }

    pub(crate) fn stop_all(&mut self, cx: &mut Context<Self>) {
        self.panel.update(cx, |panel, cx| panel.stop_all(cx));
    }

    #[cfg(test)]
    pub(crate) fn set_scope(&mut self, scope: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.scope.update(cx, |input, cx| input.set_value(scope.to_owned(), window, cx));
    }

    #[cfg(test)]
    pub(crate) fn ask(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.panel.update(cx, |panel, cx| panel.ask_about(text.to_owned(), window, cx));
    }

    fn render_grid(&self, cx: &App) -> impl IntoElement {
        let c = colors(cx);
        let runs = self.panel.read(cx).host_runs().to_vec();
        let store = HostStore::global(cx).read(cx);
        let cards = store.hosts().iter().map(|host| {
            let id = host.id.to_string();
            let run = runs.iter().find(|(h, _, _)| *h == id).map(|(_, _, r)| r.clone());
            let (dot, label): (gpui_kit::Hsla, SharedString) = match &run {
                None => (c.text_muted, "idle".into()),
                Some(HostRun::Running) => (c.warning, "checking…".into()),
                Some(HostRun::Done { ok: true }) => (c.success, "ok".into()),
                Some(HostRun::Done { ok: false }) => (c.danger, "errors".into()),
                Some(HostRun::Failed(why)) => (c.danger, why.clone().into()),
            };
            div()
                .id(SharedString::from(format!("fleet-host-{id}")))
                .p_2()
                .rounded(RADIUS_SM)
                .border_1()
                .border_color(c.border)
                .child(div().text_sm().child(host.name.clone()))
                .child(div().text_xs().text_color(dot).line_clamp(2).child(label))
        });
        div()
            .id("fleet-grid")
            .w(gpui_kit::px(320.))
            .p_3()
            .border_l_1()
            .border_color(c.border)
            .flex()
            .flex_col()
            .gap_2()
            .child(div().text_xs().text_color(c.text_muted).child("HOSTS"))
            .children(cards)
    }
}

impl Render for FleetPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = colors(cx);
        div()
            .id("fleet-page")
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .p_2()
                    .border_b_1()
                    .border_color(c.border)
                    .child(div().flex_1().child(Input::new(&self.scope)))
                    .child(
                        gpui_kit::component::button::Button::new("fleet-stop-all")
                            .label("Stop all")
                            .danger()
                            .on_click(cx.listener(|this, _, _, cx| this.stop_all(cx))),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(div().flex_1().min_w_0().child(self.panel.clone()))
                    .child(self.render_grid(cx)),
            )
    }
}
```

Names of colours (`warning`, `success`, `danger`, `text_muted`), `Button`
methods and `line_clamp` must match the theme and component APIs in use:
check `crate::theme::colors` and an existing danger button (e.g. the keys
page delete button) and use those. `AgentPanel::is_busy` is
`self.phase.busy()` made `pub(crate)`.

- [ ] **Step 4: Shell wiring** in `shell/mod.rs`:
- `Destination::Fleet` in the enum and in `Destination::ALL` (after Snippets);
  label "Fleet agent"; icon `IconName::Sparkles`; action `ShowFleet`.
- A `fleet: Entity<FleetPage>` field created in `Workspace::new` like
  `snippets`, rendered for `Destination::Fleet` (~993), with
  `pub(crate) fn fleet_page(&self) -> &Entity<FleetPage>`.
- `on_action(ShowFleet)` opens it like the other destinations;
  `on_action(StopAll)` calls `self.fleet.update(cx, |p, cx| p.stop_all(cx))`.
- `sidebar.rs` `row_id`: `Destination::Fleet => "nav-fleet"`.
- Search focus (~1133): `Destination::Fleet => None`.

- [ ] **Step 5: Run** the new test, then the whole UI suite:
`rtk proxy cargo test -p termon-ui the_fleet_page` then `rtk proxy cargo test -p termon-ui`.

---

### Task 10: Settings → AI agent: Autonomous and tag levels

**Files:**
- Modify: `crates/termon-ui/src/settings/agent.rs` (`hosts_body` and around)

- [ ] **Step 1: Failing test** in `tests.rs`:

```rust
#[gpui_kit::test]
async fn tag_levels_and_autonomous_hosts_are_set_in_settings(cx: &mut TestAppContext) {
    let (handle, _workspace) = open_workspace(cx).await;
    set_agent(cx, handle, |s| {
        s.agent.set_tag_access("web", termon_settings::HostAccess::Autonomous);
    });
    let levels = cx.update(|cx| {
        termon_core::fleet_levels(&crate::settings::SettingsModel::global(cx).read(cx).settings().agent)
    });
    assert_eq!(levels.tags.get("web"), Some(&termon_agent::Level::Autonomous));
}
```

Then extend it to drive the UI: open Settings → AI agent, click
`agent-tag-web-level`, pick "Read-only", and assert the stored level changed.
Use the existing settings test helpers (see the test added for the AI agent
page earlier, which clicks the per-host access menu) for the exact clicks.

- [ ] **Step 2: Implement.**
- The per-host access menu gets a fourth item, "Autonomous (fleet)", setting `HostAccess::Autonomous`.
- Below the hosts list, a "Fleet levels by tag" block: one row per tag in use
  across `HostStore` hosts (sorted, case-insensitive unique). Each row has the
  tag and a menu button `agent-tag-{tag}-level` with Ask / Read-only / Off /
  Autonomous, calling `change(|s| s.agent.set_tag_access(&tag, access))`.
- One line of help under it: "A host's own level wins over its tags; with
  several tags, the strictest applies. Autonomous only matters to the Fleet
  agent."
- A "Never run" text area for `fleet_forbidden`, one pattern per line, saved
  on blur, with the hint "e.g. helm uninstall".

- [ ] **Step 3: Run** `rtk proxy cargo test -p termon-ui tag_levels` and the full suite.

---

### Task 11: docs, full verification, live check

**Files:**
- Modify: `docs/AI_AGENT.md`, `SECURITY.md`, `README.md`

- [ ] **Step 1: Docs.**
  - `docs/AI_AGENT.md`: a "Fleet agent (phase 1)" section covering:
    - the page;
    - scope syntax;
    - levels and how they combine;
    - the read-only list and the forbidden list (with the honest note that both are backstops);
    - "needs sign-in";
    - Stop all (⌘⇧.);
    - what isn't built yet (plans, rollouts, audit storage, Kubernetes).
  - `SECURITY.md`: a Fleet agent row in the same style as the AI agent row. It should say that commands on several hosts are limited to the read-only list, that forbidden commands are refused at every level, and that the fleet never prompts for credentials or host keys.
  - `README.md`: one bullet.
- [ ] **Step 2: Full run:** `rtk proxy cargo fmt --all`,
  `rtk proxy cargo clippy --workspace --all-targets -- -D warnings`,
  `rtk proxy cargo test --workspace`. Record the pass count.
- [ ] **Step 3: Live check (read-only, test server only).**
  - Launch with the test data, as before.
  - Open the Fleet agent page with scope set to the test host.
  - Ask "Check this server's health".
  - Confirm:
    - the grid updates;
    - only read-only checks run;
    - a change is refused or asks;
    - Stop all works.
  - **Deny anything that changes the server.**
  - Close the app.
- [ ] **Step 4: Report** what passed and what was verified live, and what wasn't.
  Commit only if the user asks.

---

## Self-review notes

- **Spec coverage, phase 1:**

  | Spec item | Task |
  |---|---|
  | targets | 1 |
  | levels with overrides and strictest tag | 1, 3 |
  | read-only check | 2 |
  | forbidden list, built-in and user's | 2, 3, 10 |
  | `fleet_hosts`, `fleet_run`, `fleet_read_file`, `fleet_list_dir` | 5 |
  | fleet playbook | 6 |
  | quiet connections ("needs sign-in") | 7 |
  | parallel limit of 8 and timeouts | 5, 7 |
  | Fleet page with scope, chat, grid and Stop all | 8, 9 |
  | `Autonomous` and tag levels in Settings | 3, 10 |
  | docs | 11 |

  The activity feed is folded into the chat's tool cards plus the grid.

- **Phases 2–4 are not in this plan:** plans, the rollout engine, audit tables, reports and Kubernetes.
- **Names used across tasks:**
  - `FleetBackend`, `FleetHost`, `FleetStop`, `FleetTools`, `HostRun`, `SessionTools`;
  - `fleet_levels`, `fleet_servers`, `open_fleet_session`, `connect_quietly`;
  - `Target::Fleet`, `host_runs`, `stop_all`, `ShowFleet`, `StopAll`.
