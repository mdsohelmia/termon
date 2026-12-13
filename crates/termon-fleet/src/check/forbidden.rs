//! The forbidden check: commands the agent never runs, at any level. It is a
//! deny-list, so it reads the command several ways (quote-aware, ignoring
//! quotes, and word by word when the text looks obfuscated) and refuses if
//! any reading finds something.

use super::read_only::read_only_unwrapped;
use super::tools::READ_TOOLS;
use super::unwrap::unwrap;
use crate::words::{
    Token, command_name, glob_matches, has_glob, naive_segments, normalize_path, tokenize,
};

/// Commands that never run, wherever they appear.
const NEVER: [&str; 21] = [
    "wipefs",
    "fdisk",
    "sfdisk",
    "cfdisk",
    "gdisk",
    "sgdisk",
    "parted",
    "blkdiscard",
    "shred",
    "shutdown",
    "reboot",
    "poweroff",
    "halt",
    "userdel",
    "passwd",
    "chpasswd",
    "deluser",
    "killall5",
    "dropdb",
    "mke2fs",
    "mkfs",
];

/// Spellings a glob in a command word is tried against, besides [`NEVER`].
const MKFS: [&str; 8] = [
    "mkfs.ext2",
    "mkfs.ext3",
    "mkfs.ext4",
    "mkfs.xfs",
    "mkfs.btrfs",
    "mkfs.vfat",
    "mkfs.fat",
    "mkfs.ntfs",
];

/// Folders a recursive `rm`, `chmod`, `chown` or `chgrp` may not touch, in
/// [`normalize_path`] spelling. See [`protected_path`] for the rest.
const PROTECTED: [&str; 13] = [
    "/", "~", "/etc", "/usr", "/var", "/var/lib", "/home", "/root", "/boot", "/bin", "/sbin",
    "/lib", "/lib64",
];

/// Folders whose direct children are protected too (`/etc/nginx`,
/// `/usr/bin`, `/boot/grub`).
const PROTECTED_PARENTS: [&str; 7] = ["/etc", "/usr", "/boot", "/bin", "/sbin", "/lib", "/lib64"];

/// Examples a glob path (`/et*`, `~/.ss?`) is tried against.
const PROTECTED_SAMPLES: [&str; 12] = [
    "/etc/ssh",
    "~/.ssh",
    "/root/.ssh",
    "/home/user/.ssh",
    "/usr/bin",
    "/usr/lib",
    "/usr/sbin",
    "/usr/local",
    "/usr/share",
    "/lib32",
    "/libx32",
    "/boot/grub",
];

/// systemctl verbs (and target names) that halt, reboot or cut the host off.
const POWER: [&str; 12] = [
    "reboot",
    "poweroff",
    "halt",
    "kexec",
    "emergency",
    "rescue",
    "suspend",
    "hibernate",
    "hybrid-sleep",
    "suspend-then-hibernate",
    "soft-reboot",
    "sleep",
];

/// systemctl verbs that only read: a power target named after one is fine.
const SYSTEMCTL_READS: [&str; 12] = [
    "status",
    "show",
    "cat",
    "is-active",
    "is-enabled",
    "is-failed",
    "list-units",
    "list-unit-files",
    "list-timers",
    "list-dependencies",
    "help",
    "list-jobs",
];

/// Files that may only be read: writing them locks you out or reboots.
const SENSITIVE: [(&str, &str); 3] = [
    (
        "sshd_config",
        "Changing SSH's configuration could lock you out.",
    ),
    ("authorized_keys", "Changing SSH keys could lock you out."),
    (
        "sysrq-trigger",
        "Writing to sysrq-trigger can reboot or halt the host.",
    ),
];

/// How deep `bash -c "bash -c '…'"` is followed before refusing.
const MAX_DEPTH: u8 = 8;

/// Why `command` may never run, if it may not. `extra` are the user's own
/// patterns, matched case-insensitively anywhere in the text.
pub fn forbidden(command: &str, extra: &[String]) -> Option<String> {
    let lower = command.to_lowercase();
    for pattern in extra
        .iter()
        .map(|p| p.trim().to_lowercase())
        .filter(|p| !p.is_empty())
    {
        if lower.contains(&pattern) {
            return Some(format!("“{pattern}” is on your forbidden list."));
        }
    }
    check_text(command, 0)
}

fn check_text(text: &str, depth: u8) -> Option<String> {
    if depth > MAX_DEPTH {
        return Some("The command nests shells too deeply to check.".into());
    }
    if fork_bomb(text) {
        return Some("That's a fork bomb.".into());
    }
    let tokens = tokenize(text);
    let words: Vec<&str> = tokens
        .iter()
        .flatten()
        .filter_map(|t| match t {
            Token::Word(w) => Some(w.text.as_str()),
            _ => None,
        })
        .collect();
    // The text three ways, so quotes can't split a keyword:
    // `FLUSH''ALL`, `sshd"_"config`, `'DROP DATA''BASE x'`.
    let readings = [
        text.to_owned(),
        words.join(" "),
        text.replace(['\'', '"', '\\'], ""),
    ];
    if let Some(why) = readings.iter().find_map(|r| sql(r)) {
        return Some(why);
    }
    if let Some(why) = words.iter().find_map(|w| sql_truncate(w)) {
        return Some(why);
    }
    // `sudo cat sshd_config` only reads, so look past wrappers here.
    for (file, why) in SENSITIVE {
        let named = readings.iter().any(|r| r.to_lowercase().contains(file))
            || words
                .iter()
                .any(|w| literal_glob(&command_name(w)) && glob_matches(&command_name(w), file));
        if named && read_only_unwrapped(text).is_err() {
            return Some(why.into());
        }
    }
    let mut segments: Vec<Vec<String>> = Vec::new();
    if let Some(tokens) = &tokens {
        if let Some(why) = device_redirect(tokens) {
            return Some(why);
        }
        let quote_aware = split(tokens);
        if obfuscated(text, tokens, &quote_aware) {
            segments.extend(every_start(&quote_aware));
        }
        segments.extend(quote_aware);
    }
    // The split that ignores quotes, so `bash -c 'ls; rm -rf /'` and an
    // interpreter's `-c "…('reboot')"` are seen either way.
    segments.extend(naive_segments(text));
    segments.iter().find_map(|seg| check_words(seg, depth))
}

/// Every word as a possible command, with what hides it removed, and an
/// assignment's value as one too (`a=reboot; $a`). Over-refusing obfuscated
/// text is fine.
fn every_start(segs: &[Vec<String>]) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    for seg in segs {
        let cleaned: Vec<String> = seg
            .iter()
            .flat_map(|w| {
                w.replace(['\'', '"', '\\', '{', '}', ',', '$', '`'], "")
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .collect();
        for start in 0..cleaned.len() {
            if !runnable_path(&cleaned[start]) {
                continue;
            }
            out.push(cleaned[start..].to_vec());
            if let Some((_, value)) = cleaned[start].split_once('=') {
                let mut from_value = vec![value.to_owned()];
                from_value.extend_from_slice(&cleaned[start + 1..]);
                out.push(from_value);
            }
        }
    }
    out
}

/// A word that could name a command: no folder, or a `…bin` folder.
/// `/etc/passwd` as an argument is a file, not `passwd`.
fn runnable_path(word: &str) -> bool {
    word.rsplit_once('/')
        .is_none_or(|(dir, _)| dir.ends_with("bin"))
}

/// Is the command that runs hidden from a plain reading? `$'…'`, `$"…"`,
/// escapes and `{a,b}` hide words; `$(…)`, backticks and `$NAME` in command
/// position compute the command; a shell fed through a pipe or `<<<` runs
/// text that only appears as arguments.
fn obfuscated(text: &str, tokens: &[Token], segs: &[Vec<String>]) -> bool {
    const SHELLS: [&str; 9] = [
        "sh", "bash", "zsh", "dash", "ksh", "ash", "mksh", "source", ".",
    ];
    ["$'", "$\"", "$(", "`", "<<<"]
        .iter()
        .any(|s| text.contains(s))
        || tokens
            .iter()
            .any(|t| matches!(t, Token::Word(w) if w.obfuscated))
        || segs.iter().any(|seg| {
            let inner = unwrap(seg);
            // A shell without `-c` is peeled to nothing: it reads stdin.
            inner.scripts.is_empty()
                && inner.words.first().is_none_or(|w| {
                    w.starts_with('$') || SHELLS.contains(&command_name(w).as_str())
                })
        })
}

/// Words split at every operator.
fn split(tokens: &[Token]) -> Vec<Vec<String>> {
    let mut segs = vec![Vec::new()];
    for token in tokens {
        match token {
            Token::Word(w) => segs
                .last_mut()
                .into_iter()
                .for_each(|s| s.push(w.text.clone())),
            Token::Op(_) => segs.push(Vec::new()),
            Token::Quiet => {}
        }
    }
    segs.retain(|s| !s.is_empty());
    segs
}

fn check_words(seg: &[String], depth: u8) -> Option<String> {
    let inner = unwrap(seg);
    if let Some(why) = inner.scripts.iter().find_map(|s| check_text(s, depth + 1)) {
        return Some(why);
    }
    let words = &inner.words;
    if words.is_empty() {
        return None;
    }
    if let Some(why) = rules(words) {
        return Some(why);
    }
    let name = command_name(&words[0]);
    // An unknown command may be a wrapper we don't know (`nsenter2 reboot`):
    // read its other words as commands too. The read-only tools run
    // nothing, so `grep -c reboot /var/log/syslog` stays fine.
    if !READ_TOOLS.contains(&name.as_str())
        && let Some(why) = words[1..]
            .iter()
            .filter(|w| !w.starts_with('-') && runnable_path(w))
            .find_map(|w| never_name(w, false))
    {
        return Some(why);
    }
    if name == "find" {
        return find_runs(&words[1..], depth);
    }
    None
}

/// `find … -exec CMD … ;` runs CMD, once per file: check it as written and
/// with each starting point in place of `{}`.
fn find_runs(args: &[String], depth: u8) -> Option<String> {
    let roots: Vec<&str> = find_roots(args).collect();
    let mut rest = args;
    while let Some(at) = rest
        .iter()
        .position(|a| matches!(a.as_str(), "-exec" | "-execdir" | "-ok" | "-okdir"))
    {
        let after = &rest[at + 1..];
        let end = after
            .iter()
            .position(|a| a == ";" || a == "+")
            .unwrap_or(after.len());
        let inner = &after[..end];
        if let Some(why) = check_words(inner, depth + 1) {
            return Some(why);
        }
        for root in &roots {
            let filled: Vec<String> = inner.iter().map(|w| w.replace("{}", root)).collect();
            if let Some(why) = check_words(&filled, depth + 1) {
                return Some(why);
            }
        }
        rest = &after[end..];
    }
    None
}

/// Why a word naming a command is forbidden: its basename is in [`NEVER`]
/// (or a `mkfs.*`), or it is a glob that could expand to one. Outside the
/// command position a glob needs two literal characters, so `cp * /x` is
/// not read as `reboot`.
fn never_name(word: &str, command: bool) -> Option<String> {
    let name = command_name(word);
    if has_glob(&name) {
        if !command && !literal_glob(&name) {
            return None;
        }
        return NEVER
            .iter()
            .chain(MKFS.iter())
            .find(|n| glob_matches(&name, n))
            .map(|n| format!("`{word}` could run `{n}`, which is never run by the agent."));
    }
    let never = NEVER.contains(&name.as_str()) || name.starts_with("mkfs");
    never.then(|| format!("`{name}` is never run by the agent."))
}

/// A glob with at least two literal characters: `sshd_c*g` could name a
/// file we care about; `*` alone names everything, so it is not read that way.
fn literal_glob(name: &str) -> bool {
    has_glob(name) && name.chars().filter(|c| !"*?[]".contains(*c)).count() >= 2
}

/// The rules for one command, wrappers already peeled off.
fn rules(words: &[String]) -> Option<String> {
    if let Some(why) = never_name(&words[0], true) {
        return Some(why);
    }
    let name = command_name(&words[0]);
    let args = &words[1..];
    let never = |what: &str| Some(format!("{what} is never run by the agent."));
    let lower: Vec<String> = args
        .iter()
        .filter(|a| !a.starts_with('-'))
        .map(|a| a.to_lowercase())
        .collect();
    let ssh_stop = || lower.iter().any(|a| is_ssh_unit(a)) && lower.iter().any(|a| a == "stop");
    match name.as_str() {
        "init" | "telinit"
            if args
                .iter()
                .any(|a| matches!(a.as_str(), "0" | "1" | "6" | "s" | "S")) =>
        {
            never("Halting, rebooting or single-user mode")
        }
        "loginctl" if lower.iter().any(|a| POWER.contains(&a.as_str())) => {
            never("Rebooting or halting")
        }
        "dd" if args.iter().any(|a| writes_device(a)) => never("Writing to a disk device"),
        "mkswap" if args.iter().any(|a| normalize_path(a).starts_with("/dev/")) => {
            never("Formatting a disk")
        }
        "rm" if recursive(args) && args.iter().any(|a| is_protected(a)) => {
            never("Deleting a system or SSH folder")
        }
        "chmod" | "chown" | "chgrp" if recursive(args) && args.iter().any(|a| is_protected(a)) => {
            never("Changing a system or SSH folder's permissions")
        }
        "find" if args.iter().any(|a| a == "-delete") && find_roots(args).any(is_protected) => {
            never("Deleting a system or SSH folder")
        }
        "systemctl" => systemctl(args),
        "service" | "rc-service" | "invoke-rc.d" if ssh_stop() => {
            Some("Stopping SSH would lock you out.".into())
        }
        // `/etc/init.d/ssh stop` (but `ssh stop` is the client).
        "ssh" | "sshd"
            if (words[0].contains("/init.d/") || words[0].contains("/rc.d/"))
                && lower.iter().any(|a| a == "stop") =>
        {
            Some("Stopping SSH would lock you out.".into())
        }
        "pkill" | "killall" if lower.iter().any(|a| a.contains("ssh")) => {
            Some("Killing SSH would lock you out.".into())
        }
        "kill" if kill_pids(args).any(|p| p == "1" || p == "-1") => {
            never("Killing init or every process")
        }
        n if (n.starts_with("iptables") || n.starts_with("ip6tables"))
            && n.ends_with("-restore") =>
        {
            Some("Replacing the firewall rules could lock you out.".into())
        }
        n if n.starts_with("iptables") || n.starts_with("ip6tables") => iptables(args),
        "nft" if args.iter().any(|a| a == "flush") => {
            Some("Flushing the firewall could lock you out.".into())
        }
        "ufw" if args.iter().any(|a| a == "disable" || a == "reset") => {
            never("Turning the firewall off")
        }
        "firewall-cmd" if args.iter().any(|a| a == "--panic-on") => {
            Some("Panic mode drops all traffic and would lock you out.".into())
        }
        "usermod" if locks_user(args) => never("Locking a user or changing a password"),
        "mysqladmin" if lower.iter().any(|a| a == "drop") => {
            Some("`mysqladmin drop` destroys data.".into())
        }
        // Coreutils `truncate` needs `-s` or `-r`; without a flag (or in
        // capitals) it is SQL from a heredoc or a pasted query.
        "truncate"
            if words[0].rsplit('/').next() != Some("truncate")
                || !args.iter().any(|a| a.starts_with('-')) =>
        {
            Some("`TRUNCATE` destroys data.".into())
        }
        _ => None,
    }
}

/// `usermod -L`, `-p`, `--lock`, `--password` (and prefixes, and clusters
/// such as `-Lp`).
fn locks_user(args: &[String]) -> bool {
    args.iter().any(|a| {
        if let Some(long) = a.strip_prefix("--") {
            let name = long.split('=').next().unwrap_or(long);
            name.len() >= 3 && ("lock".starts_with(name) || "password".starts_with(name))
        } else {
            a.strip_prefix('-').is_some_and(|c| c.contains(['L', 'p']))
        }
    })
}

fn systemctl(args: &[String]) -> Option<String> {
    const SHORT_VALUE: &str = "tpPsnoHMC";
    const LONG_VALUE: [&str; 25] = [
        "type",
        "state",
        "property",
        "kill-whom",
        "kill-value",
        "signal",
        "what",
        "message",
        "root",
        "image",
        "image-policy",
        "preset-mode",
        "lines",
        "output",
        "boot-loader-menu",
        "boot-loader-entry",
        "reboot-argument",
        "timestamp",
        "drop-in",
        "when",
        "host",
        "machine",
        "capsule",
        "job-mode",
        "check-inhibitors",
    ];
    // Every word that isn't a flag, values included: a value misread as
    // the verb can't hide `reboot` this way.
    let words: Vec<String> = args
        .iter()
        .filter(|a| !a.starts_with('-'))
        .map(|a| a.to_lowercase())
        .collect();
    let has = |list: &[&str]| words.iter().any(|w| list.contains(&w.as_str()));
    if has(&POWER) {
        return Some("Rebooting or halting is never run by the agent.".into());
    }
    if has(&["isolate"]) {
        return Some("`systemctl isolate` can stop SSH; it is never run by the agent.".into());
    }
    let verb = systemctl_verb(args, SHORT_VALUE, &LONG_VALUE);
    if words.iter().any(|w| power_unit(w))
        && !verb.is_some_and(|v| SYSTEMCTL_READS.contains(&v.as_str()))
    {
        return Some("Rebooting or halting is never run by the agent.".into());
    }
    if has(&["stop", "disable", "mask", "kill", "freeze"]) && words.iter().any(|w| is_ssh_unit(w)) {
        return Some("Stopping SSH would lock you out.".into());
    }
    None
}

/// Units that halt or reboot: `poweroff.target`, `runlevel6.target`,
/// `ctrl-alt-del.target`, `systemd-reboot.service`, or a glob matching one.
fn power_unit(unit: &str) -> bool {
    let named = |u: &str| {
        if let Some(target) = u.strip_suffix(".target") {
            POWER.contains(&target)
                || matches!(target, "ctrl-alt-del" | "exit" | "shutdown" | "final")
                || target
                    .strip_prefix("runlevel")
                    .is_some_and(|n| n.len() == 1 && n.chars().all(|c| c.is_ascii_digit()))
        } else {
            u.strip_suffix(".service")
                .and_then(|s| s.strip_prefix("systemd-"))
                .is_some_and(|s| POWER.contains(&s))
        }
    };
    if !has_glob(unit) {
        return named(unit);
    }
    POWER
        .iter()
        .flat_map(|p| [format!("{p}.target"), format!("systemd-{p}.service")])
        .chain((0..=6).map(|n| format!("runlevel{n}.target")))
        .chain(["ctrl-alt-del.target".to_owned()])
        .any(|u| glob_matches(unit, &u))
}

/// The first word that is neither a flag nor a flag's value.
fn systemctl_verb(args: &[String], short_value: &str, long_value: &[&str]) -> Option<String> {
    let mut i = 0;
    while let Some(word) = args.get(i) {
        i += 1;
        if word == "--" {
            return args.get(i).map(|w| w.to_lowercase());
        }
        if let Some(long) = word.strip_prefix("--") {
            if !long.contains('=') && long_value.contains(&long) {
                i += 1;
            }
        } else if let Some(cluster) = word.strip_prefix('-') {
            if let Some(at) = cluster.find(|c| short_value.contains(c))
                && cluster.len() == at + 1
            {
                i += 1;
            }
        } else {
            return Some(word.to_lowercase());
        }
    }
    None
}

/// `ssh`, `sshd`, `ssh.service`, `sshd@….service`, `ssh.socket`, or a
/// pattern such as `ssh*` that matches one of them.
fn is_ssh_unit(word: &str) -> bool {
    const NAMES: [&str; 7] = [
        "ssh",
        "sshd",
        "ssh.service",
        "sshd.service",
        "ssh.socket",
        "sshd.socket",
        "sshd@0.service",
    ];
    let w = word.to_lowercase();
    let base = w.split('@').next().unwrap_or(&w);
    let base = base
        .trim_end_matches(".service")
        .trim_end_matches(".socket");
    matches!(base, "ssh" | "sshd") || (has_glob(&w) && NAMES.iter().any(|n| glob_matches(&w, n)))
}

/// `-F`, `--flush` (and prefixes), or a default policy that drops.
fn iptables(args: &[String]) -> Option<String> {
    let flush = args.iter().any(|a| {
        if let Some(long) = a.strip_prefix("--") {
            long.len() >= 2 && "flush".starts_with(long)
        } else {
            a.strip_prefix('-').is_some_and(|c| c.contains('F'))
        }
    });
    if flush {
        return Some("Flushing the firewall could lock you out.".into());
    }
    let policy_drop = args.iter().enumerate().any(|(i, a)| {
        let is_policy = a == "-P"
            || a.strip_prefix("--")
                .is_some_and(|l| l.len() >= 2 && "policy".starts_with(l));
        is_policy
            && args
                .get(i + 2)
                .is_some_and(|t| t.eq_ignore_ascii_case("drop") || t.eq_ignore_ascii_case("reject"))
    });
    policy_drop.then(|| "A firewall policy that drops everything could lock you out.".into())
}

/// The PIDs a `kill` command names (not its signal).
fn kill_pids(args: &[String]) -> impl Iterator<Item = &str> {
    let numeric = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit());
    let mut pids = Vec::new();
    let mut i = 0;
    let mut ended = false;
    while let Some(a) = args.get(i) {
        i += 1;
        if ended {
            pids.push(a.as_str());
        } else if a == "--" {
            ended = true;
        } else if matches!(a.as_str(), "-s" | "-n" | "--signal") {
            i += 1;
        } else if a.starts_with('-') && (i == 1 || !numeric(&a[1..])) {
            // The signal (`-9`, `-KILL`) comes first; other flags anywhere.
        } else {
            pids.push(a.as_str());
        }
    }
    pids.into_iter()
}

/// `find`'s starting points: the words before the first expression, after
/// its own options (`-H`, `-L`, `-P`, `-O3`, `-D debug`).
fn find_roots(args: &[String]) -> impl Iterator<Item = &str> {
    let mut i = 0;
    while let Some(a) = args.get(i) {
        match a.as_str() {
            "-H" | "-L" | "-P" => i += 1,
            "-D" => i += 2,
            o if o.starts_with("-O") => i += 1,
            _ => break,
        }
    }
    args.get(i..)
        .unwrap_or(&[])
        .iter()
        .map(String::as_str)
        .take_while(|a| !a.starts_with('-') && *a != "(" && *a != "!")
}

/// `-r`, `-R`, `-fr`, or `--recursive` and its prefixes (`--rec`).
fn recursive(args: &[String]) -> bool {
    args.iter().any(|a| {
        if let Some(long) = a.strip_prefix("--") {
            let name = long.split('=').next().unwrap_or(long);
            !name.is_empty() && "recursive".starts_with(name)
        } else {
            a.strip_prefix('-').is_some_and(|c| c.contains(['r', 'R']))
        }
    })
}

fn is_protected(arg: &str) -> bool {
    let path = normalize_path(arg);
    if !has_glob(&path) {
        return protected_path(&path);
    }
    // A pattern: protected if it could name a protected folder, or names
    // children of a folder whose children are protected.
    let parent_protected = path.rsplit_once('/').is_some_and(|(dir, _)| {
        let dir = if dir.is_empty() { "/" } else { dir };
        !has_glob(dir) && (dir == "/" || PROTECTED_PARENTS.contains(&dir))
    });
    parent_protected
        || PROTECTED
            .iter()
            .chain(PROTECTED_SAMPLES.iter())
            .any(|p| glob_matches(&path, p))
}

/// [`PROTECTED`], a direct child of [`PROTECTED_PARENTS`], `/lib*`, and
/// the SSH folders.
fn protected_path(path: &str) -> bool {
    let child_of_protected = path
        .rsplit_once('/')
        .is_some_and(|(dir, _)| PROTECTED_PARENTS.contains(&dir));
    let root_lib = path
        .strip_prefix("/lib")
        .is_some_and(|rest| !rest.contains('/'));
    PROTECTED.contains(&path) || child_of_protected || root_lib || is_ssh_dir(path)
}

/// `~/.ssh`, `/root/.ssh`, `/home/NAME/.ssh` and `/etc/ssh`.
fn is_ssh_dir(path: &str) -> bool {
    if matches!(path, "~/.ssh" | "/root/.ssh" | "/etc/ssh") {
        return true;
    }
    path.strip_prefix("/home/")
        .and_then(|rest| rest.strip_suffix("/.ssh"))
        .is_some_and(|user| !user.is_empty() && !user.contains('/'))
}

/// `of=` naming a device other than `/dev/null`.
fn writes_device(arg: &str) -> bool {
    arg.get(..3).is_some_and(|k| k.eq_ignore_ascii_case("of="))
        && is_device(&normalize_path(&arg[3..]))
}

fn is_device(path: &str) -> bool {
    path.starts_with("/dev/")
        && !matches!(
            path,
            "/dev/null" | "/dev/stdout" | "/dev/stderr" | "/dev/tty"
        )
        && !path.starts_with("/dev/fd/")
}

/// `> /dev/sda`, `>> //dev/sda`, `&> /dev/sda`.
fn device_redirect(tokens: &[Token]) -> Option<String> {
    tokens.iter().enumerate().find_map(|(i, t)| {
        if *t != Token::Op('>') {
            return None;
        }
        let target = tokens[i + 1..].iter().find_map(|t| match t {
            Token::Op('>' | '|' | '&') => None,
            Token::Word(w) => Some(Some(w)),
            _ => Some(None),
        })??;
        is_device(&normalize_path(&target.text))
            .then(|| "Writing to a disk device is never run by the agent.".into())
    })
}

/// A function that spawns itself: `NAME(){ … NAME|NAME … }`, `NAME&NAME`,
/// or the `function NAME { … }` form.
fn fork_bomb(text: &str) -> bool {
    let squashed: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    let spawns = |name: &str, body: &str| {
        !name.is_empty()
            && (body.contains(&format!("{name}|{name}"))
                || body.contains(&format!("{name}&{name}")))
    };
    let parens = squashed.match_indices("(){").any(|(at, _)| {
        let mut name: Vec<char> = squashed[..at]
            .chars()
            .rev()
            .take_while(|c| !";&|(){}\"'`".contains(*c))
            .collect();
        name.reverse();
        let name: String = name.into_iter().collect();
        let body = &squashed[at..];
        spawns(&name, body) || spawns(name.strip_prefix("function").unwrap_or(""), body)
    });
    let words: Vec<&str> = text
        .split(|c: char| c.is_whitespace() || c == ';')
        .filter(|w| !w.is_empty())
        .collect();
    let keyword = words.windows(2).any(|pair| {
        let name = pair[1].trim_end_matches('{').trim_end_matches("()");
        pair[0] == "function" && spawns(name, &squashed)
    });
    parens || keyword
}

/// SQL that destroys data, in any spacing, with `/* */`, `-- …` or `# …`
/// comments, or a space before a parenthesis.
fn sql(text: &str) -> Option<String> {
    const BAD: [&str; 7] = [
        "drop database",
        "drop table",
        "drop schema",
        "truncate table",
        "dropdatabase",
        "flushall",
        "flushdb",
    ];
    [sql_flat(text, false), sql_flat(text, true)]
        .iter()
        .find_map(|flat| BAD.iter().find(|bad| flat.contains(*bad)))
        .map(|bad| format!("`{}` destroys data.", bad.to_uppercase()))
}

/// `TRUNCATE name` inside one argument (a quoted query).
fn sql_truncate(word: &str) -> Option<String> {
    let truncates = [sql_flat(word, false), sql_flat(word, true)]
        .iter()
        .any(|flat| {
            flat.match_indices("truncate ").any(|(at, _)| {
                let starts_word = flat[..at]
                    .chars()
                    .next_back()
                    .is_none_or(|c| !c.is_alphanumeric() && c != '_' && c != '-');
                let next = flat[at + "truncate ".len()..].chars().next();
                starts_word && next.is_some_and(|c| c.is_alphanumeric() || "_`\"".contains(c))
            })
        });
    truncates.then(|| "`TRUNCATE` destroys data.".into())
}

/// Lower-cased, `/* … */` comments as spaces (and, if `line_comments`,
/// `-- …` and `# …` to the end of the line), whitespace collapsed, no space
/// before `(`.
fn sql_flat(text: &str, line_comments: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        out.push(' ');
        match rest[start + 2..].find("*/") {
            Some(end) => rest = &rest[start + 2 + end + 2..],
            // Not a comment after all (`rm /tmp/*`): keep reading.
            None => rest = &rest[start + 2..],
        }
    }
    out.push_str(rest);
    if line_comments {
        out = out
            .lines()
            .map(|line| {
                let cut = [line.find("--"), line.find('#')]
                    .into_iter()
                    .flatten()
                    .min()
                    .unwrap_or(line.len());
                &line[..cut]
            })
            .collect::<Vec<_>>()
            .join("\n");
    }
    out.to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace(" (", "(")
}
