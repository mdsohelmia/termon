//! Per-tool allow-lists for read-only checks: which flags each tool may get
//! (and which of those take a value), and what its arguments may be. Any
//! flag not listed is refused, so a tool's new or rare options can't write.

use super::opts::{NONE, Parsed, Spec, parse};
use crate::words::normalize_path;

/// Words that may follow a pipe.
pub(super) const FILTERS: [&str; 9] = [
    "grep", "head", "tail", "sort", "uniq", "wc", "cut", "tr", "column",
];

/// Every tool [`check_first`] or [`check_filter`] may accept. The forbidden
/// check trusts these not to run other commands, so it doesn't read their
/// arguments (`grep -c reboot /var/log/syslog`) as commands.
pub(super) const READ_TOOLS: [&str; 48] = [
    "grep",
    "head",
    "tail",
    "sort",
    "uniq",
    "wc",
    "cut",
    "tr",
    "column",
    "ps",
    "ls",
    "stat",
    "lsblk",
    "last",
    "lscpu",
    "pgrep",
    "which",
    "whoami",
    "mount",
    "uptime",
    "nproc",
    "free",
    "df",
    "du",
    "uname",
    "id",
    "date",
    "hostname",
    "cat",
    "find",
    "vmstat",
    "iostat",
    "dmesg",
    "journalctl",
    "systemctl",
    "docker",
    "ss",
    "ip",
    "netstat",
    "lsof",
    "getent",
    "dig",
    "nslookup",
    "host",
    "w",
    "top",
    "nginx",
    "curl",
];

/// Check the first command of a pipeline.
pub(super) fn check_first(seg: &[String]) -> Result<(), String> {
    let (name, args) = split(seg)?;
    let result = match name {
        n if FILTERS.contains(&n) && !matches!(n, "sort" | "uniq" | "cut" | "tr" | "column") => {
            filter(n, args)
        }
        // Tools that can neither write nor run anything, whatever the flags.
        "ps" | "ls" | "stat" | "lsblk" | "last" | "lscpu" | "pgrep" | "which" => Ok(()),
        "whoami" | "mount" => none_at_all(args),
        "uptime" => simple(UPTIME, args, 0),
        "nproc" => simple(NPROC, args, 0),
        "free" => simple(FREE, args, 0),
        "df" => simple(DF, args, usize::MAX),
        "du" => simple(DU, args, usize::MAX),
        "uname" => simple(UNAME, args, 0),
        "id" => simple(ID, args, 1),
        "date" => date(args),
        "hostname" => simple(HOSTNAME, args, 0),
        "cat" => files(CAT, args),
        "find" => find(args),
        "vmstat" => simple(VMSTAT, args, 0),
        "iostat" => iostat(args),
        "dmesg" => dmesg(args),
        "journalctl" => journalctl(args),
        "systemctl" => systemctl(args),
        "docker" => docker(args),
        "ss" => parse(&SS, args).map(drop),
        "ip" => ip(args),
        "netstat" => simple(NETSTAT, args, 0),
        "lsof" => lsof(args),
        "getent" => getent(args),
        "dig" => dig(args),
        "nslookup" => nslookup(args),
        "host" => host(args),
        "w" => simple(W, args, 1),
        "top" => top(args),
        "nginx" => nginx(args),
        "curl" => curl(args),
        _ => Err("isn’t on the read-only list.".into()),
    };
    result.map_err(|why| format!("`{}`: {why}", seg.join(" ")))
}

/// Check a command after a pipe: only filters.
pub(super) fn check_filter(seg: &[String]) -> Result<(), String> {
    let (name, args) = split(seg)?;
    if !FILTERS.contains(&name) {
        return Err(format!(
            "Only filters ({}) may follow a pipe.",
            FILTERS.join(", ")
        ));
    }
    filter(name, args).map_err(|why| format!("`{}`: {why}", seg.join(" ")))
}

fn split(seg: &[String]) -> Result<(&str, &[String]), String> {
    let (name, args) = seg.split_first().ok_or("The command is empty.")?;
    if name.contains('/') {
        return Err(format!(
            "`{name}`: name the command without a path in a read-only check."
        ));
    }
    Ok((name.as_str(), args))
}

fn filter(name: &str, args: &[String]) -> Result<(), String> {
    match name {
        "grep" => grep(args),
        "head" => head(args).map(drop),
        "tail" => tail(args),
        "sort" => files(SORT, args),
        "uniq" => simple(UNIQ, args, 0),
        "wc" => files(WC, args),
        "cut" => files(CUT, args),
        "tr" => {
            let p = parse(&TR, args)?;
            if p.args.is_empty() || p.args.len() > 2 {
                return Err("takes one or two sets.".into());
            }
            Ok(())
        }
        // `column` only formats; none of its options writes.
        "column" => Ok(()),
        _ => Err("isn’t a filter.".into()),
    }
}

fn none_at_all(args: &[String]) -> Result<(), String> {
    match args.first() {
        Some(a) => Err(format!("`{a}` isn’t allowed here.")),
        None => Ok(()),
    }
}

/// Flags from `spec`, and at most `max` arguments.
fn simple(spec: Spec, args: &[String], max: usize) -> Result<(), String> {
    let p = parse(&spec, args)?;
    if p.args.len() > max {
        return Err(match max {
            0 => format!("`{}` isn’t allowed here.", p.args[0]),
            _ => "has too many arguments.".into(),
        });
    }
    Ok(())
}

/// Flags from `spec`; every argument a file that isn't a device.
fn files(spec: Spec, args: &[String]) -> Result<(), String> {
    let p = parse(&spec, args)?;
    p.args.iter().try_for_each(|f| readable(f))
}

/// A file that ends: not under `/dev` (`/dev/zero`, `/dev/urandom` never end)
/// and not `/proc/kmsg`.
/// `/proc/PID/root/` is removed by [`normalize_path`]; `/proc/PID/cwd` and
/// `/proc/PID/fd` lead anywhere, and a wildcard could reach `/dev`.
fn readable(file: &str) -> Result<(), String> {
    let path = normalize_path(file);
    let refuse = || Err(format!("reading `{file}` may never end."));
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    let through_dev = parts.contains(&"dev") && file.contains("..");
    let proc_link = parts.first() == Some(&"proc")
        && parts
            .get(2)
            .is_some_and(|p| matches!(*p, "cwd" | "fd" | "root" | "map_files"));
    if path == "/dev"
        || path.starts_with("/dev/")
        || matches!(path.as_str(), "/proc/kmsg" | "/proc/kcore")
        || through_dev
        || proc_link
    {
        return refuse();
    }
    if let Some(at) = path.find(['*', '?', '[']) {
        let prefix = &path[..at];
        let reaches = |dir: &str| dir.starts_with(prefix) || prefix.starts_with(dir);
        if reaches("/dev/") || reaches("/proc/") || file.contains("..") {
            return refuse();
        }
    }
    Ok(())
}

const UPTIME: Spec = Spec {
    short: "psVh",
    long: &["pretty", "since", "help", "version"],
    ..NONE
};

const NPROC: Spec = Spec {
    long: &["all"],
    long_value: &["ignore"],
    ..NONE
};

/// No `-s`/`-c`: they repeat forever.
const FREE: Spec = Spec {
    short: "bkmghltwvLV",
    long: &[
        "bytes",
        "kibi",
        "mebi",
        "gibi",
        "tebi",
        "pebi",
        "kilo",
        "mega",
        "giga",
        "tera",
        "peta",
        "human",
        "si",
        "lohi",
        "total",
        "wide",
        "committed",
        "line",
        "help",
        "version",
    ],
    ..NONE
};

const DF: Spec = Spec {
    short: "ahHiklPTv",
    short_value: "Btx",
    long: &[
        "all",
        "human-readable",
        "si",
        "inodes",
        "local",
        "no-sync",
        "portability",
        "sync",
        "total",
        "print-type",
    ],
    long_value: &["block-size", "type", "exclude-type"],
    long_optional: &["output"],
    ..NONE
};

const DU: Spec = Spec {
    short: "0abcDHhkLlmPSsx",
    short_value: "BdtX",
    long: &[
        "null",
        "all",
        "apparent-size",
        "bytes",
        "total",
        "dereference-args",
        "human-readable",
        "inodes",
        "dereference",
        "count-links",
        "no-dereference",
        "separate-dirs",
        "si",
        "summarize",
        "one-file-system",
    ],
    long_value: &[
        "block-size",
        "max-depth",
        "threshold",
        "exclude-from",
        "exclude",
        "time-style",
        "files0-from",
    ],
    long_optional: &["time"],
    ..NONE
};

const UNAME: Spec = Spec {
    short: "asnrvmpio",
    long: &[
        "all",
        "kernel-name",
        "nodename",
        "kernel-release",
        "kernel-version",
        "machine",
        "processor",
        "hardware-platform",
        "operating-system",
    ],
    ..NONE
};

const ID: Spec = Spec {
    short: "agGnruzZ",
    long: &["context", "group", "groups", "name", "real", "user", "zero"],
    ..NONE
};

/// Only prints: no `-s`/`--set`/`-f`, and the one argument is `+FORMAT`.
fn date(args: &[String]) -> Result<(), String> {
    const DATE: Spec = Spec {
        short: "uR",
        short_value: "dr",
        short_optional: "I",
        long: &["utc", "universal", "rfc-email", "rfc-2822", "debug"],
        long_value: &["date", "reference", "rfc-3339"],
        long_optional: &["iso-8601"],
        ..NONE
    };
    let p = parse(&DATE, args)?;
    match p.args.as_slice() {
        [] => Ok(()),
        [format] if format.starts_with('+') => Ok(()),
        _ => Err("only `+FORMAT` may follow; setting the clock isn’t allowed.".into()),
    }
}

/// Only flags that print: never a name, `-b` or `-F file`.
const HOSTNAME: Spec = Spec {
    short: "IifsdA",
    long: &[
        "ip-address",
        "all-ip-addresses",
        "fqdn",
        "long",
        "short",
        "domain",
        "all-fqdns",
    ],
    ..NONE
};

const CAT: Spec = Spec {
    short: "AbeEnstTuv",
    long: &[
        "show-all",
        "number-nonblank",
        "show-ends",
        "number",
        "squeeze-blank",
        "show-tabs",
        "show-nonprinting",
    ],
    ..NONE
};

const HEAD: Spec = Spec {
    short: "qvz",
    short_value: "nc",
    long: &["quiet", "silent", "verbose", "zero-terminated"],
    long_value: &["lines", "bytes"],
    digits: true,
    ..NONE
};

/// `head`, with counts that are numbers (`-n 5`, `-c +10`, `-n 1K`) and
/// files that end.
fn head(args: &[String]) -> Result<Parsed, String> {
    let p = parse(&HEAD, args)?;
    let number = |v: &str| {
        v.trim_start_matches(['+', '-'])
            .starts_with(|c: char| c.is_ascii_digit())
    };
    if let Some(v) = p
        .values(&["-n", "-c", "--lines", "--bytes"])
        .find(|v| !number(v))
    {
        return Err(format!("`{v}` isn’t a count."));
    }
    p.args.iter().try_for_each(|f| readable(f))?;
    Ok(p)
}

/// `tail` without `-f`/`-F`/`--follow`, and no `+N` argument (`tail +1f`
/// follows, the old way).
fn tail(args: &[String]) -> Result<(), String> {
    let p = head(args)?;
    match p.args.iter().find(|f| f.starts_with('+')) {
        Some(f) => Err(format!("`{f}` isn’t allowed; use `-n +N`.")),
        None => Ok(()),
    }
}

const GREP: Spec = Spec {
    short: "EFGPiyvwxcLloqsbHhnTZzUrRaIV",
    short_value: "efmABCdD",
    long: &[
        "extended-regexp",
        "fixed-strings",
        "basic-regexp",
        "perl-regexp",
        "ignore-case",
        "no-ignore-case",
        "invert-match",
        "word-regexp",
        "line-regexp",
        "count",
        "files-without-match",
        "files-with-matches",
        "only-matching",
        "quiet",
        "silent",
        "no-messages",
        "byte-offset",
        "with-filename",
        "no-filename",
        "line-number",
        "initial-tab",
        "null",
        "null-data",
        "binary",
        "text",
        "recursive",
        "dereference-recursive",
        "line-buffered",
        "no-group-separator",
    ],
    long_value: &[
        "regexp",
        "file",
        "max-count",
        "after-context",
        "before-context",
        "context",
        "devices",
        "directories",
        "binary-files",
        "label",
        "include",
        "exclude",
        "exclude-from",
        "exclude-dir",
        "group-separator",
    ],
    long_optional: &["color", "colour"],
    digits: true,
    ..NONE
};

/// `grep` writes nothing; its files must still end.
fn grep(args: &[String]) -> Result<(), String> {
    let p = parse(&GREP, args)?;
    for f in p.values(&["-f", "--file", "--exclude-from"]) {
        readable(f)?;
    }
    let pattern_given = p.has(&["-e", "-f", "--regexp", "--file"]);
    let files = p.args.iter().skip(usize::from(!pattern_given));
    files.into_iter().try_for_each(|f| readable(f))
}

/// No `-o`/`--output` (writes) or `--compress-program` (runs a program).
const SORT: Spec = Spec {
    short: "bcCdfghiMmnRrsuVz",
    short_value: "kStT",
    long: &[
        "ignore-leading-blanks",
        "dictionary-order",
        "ignore-case",
        "general-numeric-sort",
        "ignore-nonprinting",
        "month-sort",
        "human-numeric-sort",
        "numeric-sort",
        "random-sort",
        "reverse",
        "version-sort",
        "merge",
        "stable",
        "unique",
        "zero-terminated",
        "debug",
    ],
    long_value: &[
        "key",
        "field-separator",
        "buffer-size",
        "temporary-directory",
        "parallel",
        "sort",
        "random-source",
        "files0-from",
    ],
    long_optional: &["check"],
    ..NONE
};

/// No arguments at all: `uniq IN OUT` writes OUT.
const UNIQ: Spec = Spec {
    short: "cdDiuz",
    short_value: "fsw",
    long: &[
        "count",
        "repeated",
        "ignore-case",
        "unique",
        "zero-terminated",
    ],
    long_value: &["skip-fields", "skip-chars", "check-chars"],
    long_optional: &["all-repeated", "group"],
    ..NONE
};

const WC: Spec = Spec {
    short: "clmwL",
    long: &["bytes", "chars", "lines", "words", "max-line-length"],
    long_value: &["files0-from", "total"],
    ..NONE
};

const CUT: Spec = Spec {
    short: "nsz",
    short_value: "bcdf",
    long: &["complement", "only-delimited", "zero-terminated"],
    long_value: &[
        "bytes",
        "characters",
        "delimiter",
        "fields",
        "output-delimiter",
    ],
    ..NONE
};

const TR: Spec = Spec {
    short: "cCdst",
    long: &["complement", "delete", "squeeze-repeats", "truncate-set1"],
    ..NONE
};

/// Anything but the actions that delete, run or write a file.
fn find(args: &[String]) -> Result<(), String> {
    const ACTIONS: [&str; 9] = [
        "-delete", "-exec", "-execdir", "-ok", "-okdir", "-fprint", "-fprint0", "-fprintf", "-fls",
    ];
    match args.iter().find(|a| ACTIONS.contains(&a.as_str())) {
        Some(a) => Err(format!("`{a}` isn’t allowed; only finding is.")),
        None => Ok(()),
    }
}

/// No interval or count: they repeat.
const VMSTAT: Spec = Spec {
    short: "afmnsdDtwyV",
    short_value: "pS",
    long: &[
        "active",
        "forks",
        "slabs",
        "one-header",
        "stats",
        "disk",
        "disk-sum",
        "timestamp",
        "wide",
    ],
    long_value: &["partition", "unit"],
    ..NONE
};

/// Devices may be named, but no numeric interval or count.
fn iostat(args: &[String]) -> Result<(), String> {
    const IOSTAT: Spec = Spec {
        short: "cdhkmNtxyzHsV",
        short_value: "o",
        ..NONE
    };
    let p = parse(&IOSTAT, args)?;
    match p
        .args
        .iter()
        .find(|a| a.chars().all(|c| c.is_ascii_digit()))
    {
        Some(n) => Err(format!("`{n}`: an interval repeats; leave it out.")),
        None => Ok(()),
    }
}

/// Only reading: `-T`, `-t`, `-l LEVEL`, `-k`, `-x`, `-L`, `--color=never`.
fn dmesg(args: &[String]) -> Result<(), String> {
    const DMESG: Spec = Spec {
        short: "TtkxL",
        short_value: "l",
        long: &["ctime", "notime", "kernel", "decode"],
        long_value: &["level"],
        long_optional: &["color"],
        ..NONE
    };
    let p = parse(&DMESG, args)?;
    if p.has(&["--color"]) && p.values(&["--color"]).ne(["never"]) {
        return Err("only `--color=never`.".into());
    }
    simple(DMESG, args, 0)
}

/// Reading the journal: never `-f`, `--cursor-file`, `--vacuum-*` or others.
fn journalctl(args: &[String]) -> Result<(), String> {
    const JOURNALCTL: Spec = Spec {
        short: "krxqal",
        short_value: "upogtSU",
        short_optional: "nb",
        long: &[
            "no-pager",
            "dmesg",
            "reverse",
            "catalog",
            "quiet",
            "no-hostname",
            "utc",
            "all",
            "full",
            "no-full",
        ],
        long_value: &[
            "unit",
            "priority",
            "since",
            "until",
            "output",
            "grep",
            "identifier",
        ],
        long_optional: &["lines", "boot"],
        ..NONE
    };
    const OUTPUTS: [&str; 7] = [
        "short",
        "short-iso",
        "short-precise",
        "cat",
        "json",
        "json-pretty",
        "verbose",
    ];
    let args = journal_values(args);
    let p = parse(&JOURNALCTL, &args)?;
    if let Some(o) = p.values(&["-o", "--output"]).find(|o| !OUTPUTS.contains(o)) {
        return Err(format!("output `{o}` isn’t allowed."));
    }
    Ok(())
}

/// journalctl takes the next word as the value of `-n`/`--lines` and
/// `-b`/`--boot` when it reads as one (`-n 100`, `-b -1`): attach it.
fn journal_values(args: &[String]) -> Vec<String> {
    let number = |s: &str| {
        let s = s.strip_prefix(['+', '-']).unwrap_or(s);
        !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())
    };
    let boot_id = |s: &str| s.len() == 32 && s.chars().all(|c| c.is_ascii_hexdigit());
    let mut out = Vec::with_capacity(args.len());
    let mut i = 0;
    while let Some(word) = args.get(i) {
        let next = args.get(i + 1).map(String::as_str);
        match (word.as_str(), next) {
            ("-n", Some(v)) if number(v) || v == "all" => {
                out.push(format!("-n{v}"));
                i += 2;
            }
            ("--lines", Some(v)) if number(v) || v == "all" => {
                out.push(format!("--lines={v}"));
                i += 2;
            }
            ("-b", Some(v)) if number(v) || boot_id(v) || v == "all" => {
                out.push(format!("-b{v}"));
                i += 2;
            }
            ("--boot", Some(v)) if number(v) || boot_id(v) || v == "all" => {
                out.push(format!("--boot={v}"));
                i += 2;
            }
            _ => {
                out.push(word.clone());
                i += 1;
            }
        }
    }
    out
}

/// Only verbs that read, or `--failed` on its own.
fn systemctl(args: &[String]) -> Result<(), String> {
    const SYSTEMCTL: Spec = Spec {
        short: "al",
        short_value: "tnp",
        long: &[
            "no-pager",
            "failed",
            "all",
            "full",
            "plain",
            "no-legend",
            "value",
        ],
        long_value: &["type", "state", "lines", "property"],
        ..NONE
    };
    const VERBS: [&str; 9] = [
        "status",
        "is-active",
        "is-enabled",
        "is-failed",
        "list-units",
        "list-timers",
        "list-unit-files",
        "show",
        "cat",
    ];
    let p = parse(&SYSTEMCTL, args)?;
    match p.args.first().map(String::as_str) {
        Some(v) if VERBS.contains(&v) => Ok(()),
        None if p.has(&["--failed"]) => Ok(()),
        _ => Err(
            "only status, is-active, is-enabled, is-failed, list-units, list-timers, \
             list-unit-files, show, cat or --failed."
                .into(),
        ),
    }
}

/// No global flags; the verb comes first and only reads.
fn docker(args: &[String]) -> Result<(), String> {
    const ONLY: &str =
        "only ps, stats --no-stream, inspect, logs, images, version, info, top, port.";
    let Some((verb, rest)) = args.split_first() else {
        return Err(ONLY.into());
    };
    if verb.starts_with('-') {
        return Err(format!("`{verb}`: no options before the docker command."));
    }
    let format: &[&str] = &["format"];
    let (spec, min, max) = match verb.as_str() {
        "ps" => (
            Spec {
                short: "aqls",
                short_value: "fn",
                long: &["all", "quiet", "latest", "size", "no-trunc"],
                long_value: &["format", "filter", "last"],
                ..NONE
            },
            0,
            0,
        ),
        "stats" => (
            Spec {
                short: "a",
                long: &["all", "no-stream", "no-trunc"],
                long_value: format,
                ..NONE
            },
            0,
            usize::MAX,
        ),
        "inspect" => (
            Spec {
                short: "s",
                short_value: "f",
                long: &["size"],
                long_value: &["format", "type"],
                ..NONE
            },
            1,
            usize::MAX,
        ),
        "logs" => (
            Spec {
                short: "t",
                short_value: "n",
                long: &["timestamps", "details"],
                long_value: &["tail", "since", "until"],
                ..NONE
            },
            1,
            1,
        ),
        "images" => (
            Spec {
                short: "aq",
                short_value: "f",
                long: &["all", "quiet", "no-trunc", "digests"],
                long_value: &["format", "filter"],
                ..NONE
            },
            0,
            1,
        ),
        "version" | "info" => (
            Spec {
                short_value: "f",
                long_value: format,
                ..NONE
            },
            0,
            0,
        ),
        // `docker top NAME [ps options]`: the rest goes to `ps`.
        "top" => {
            return match rest.first() {
                Some(name) if !name.starts_with('-') => Ok(()),
                _ => Err("`docker top` needs a container first.".into()),
            };
        }
        "port" => (NONE, 1, 2),
        _ => return Err(ONLY.into()),
    };
    let p = parse(&spec, rest)?;
    if verb == "stats" && !p.has(&["--no-stream"]) {
        return Err("`docker stats` needs `--no-stream`.".into());
    }
    if p.args.len() < min || p.args.len() > max {
        return Err(format!("wrong number of arguments for `docker {verb}`."));
    }
    Ok(())
}

/// Only the letters that list sockets: never `-K` (kill), `-D` (dump to a
/// file), `-E` (never ends), `-N` (another namespace).
const SS: Spec = Spec {
    short: "tulpnax46HOeimos",
    ..NONE
};

/// `ip [OPTIONS] OBJECT [show|list ...]`. ip reads abbreviations (`s` is
/// `set`, `-b` is `-batch`), so only exact, unambiguous words pass.
fn ip(args: &[String]) -> Result<(), String> {
    const OPTIONS: [&str; 18] = [
        "-br", "-brief", "-4", "-6", "-s", "-stats", "-d", "-details", "-c", "-color", "-j",
        "-json", "-p", "-pretty", "-o", "-oneline", "-h", "-human",
    ];
    const OBJECTS: [&str; 11] = [
        "addr", "address", "a", "route", "r", "link", "l", "neigh", "n", "rule", "ru",
    ];
    let at = args
        .iter()
        .position(|a| !a.starts_with('-'))
        .unwrap_or(args.len());
    if let Some(bad) = args[..at].iter().find(|a| !OPTIONS.contains(&a.as_str())) {
        return Err(format!("`{bad}` isn’t allowed."));
    }
    let Some(object) = args.get(at) else {
        return Err("name what to show: addr, route, link, neigh or rule.".into());
    };
    if !OBJECTS.contains(&object.as_str()) {
        return Err(format!(
            "`{object}` isn’t allowed; only addr, route, link, neigh, rule."
        ));
    }
    let route = matches!(object.as_str(), "route" | "r");
    match args.get(at + 1).map(String::as_str) {
        None | Some("show" | "list" | "ls" | "sh") => {}
        Some("get") if route => {}
        Some(other) => return Err(format!("`{other}` isn’t allowed; only `show`.")),
    }
    match args[at + 1..].iter().find(|a| a.starts_with('-')) {
        Some(bad) => Err(format!("`{bad}` isn’t allowed after the object.")),
        None => Ok(()),
    }
}

/// No interval (`netstat 2`) and no `-c`: both repeat.
const NETSTAT: Spec = Spec {
    short: "atulpnrieswgxWvNoMTCFZ46",
    long: &[
        "all",
        "tcp",
        "udp",
        "raw",
        "unix",
        "listening",
        "program",
        "programs",
        "numeric",
        "numeric-hosts",
        "numeric-ports",
        "numeric-users",
        "extend",
        "wide",
        "route",
        "interfaces",
        "statistics",
        "verbose",
        "timers",
        "groups",
        "masquerade",
    ],
    ..NONE
};

/// lsof writes nothing; only `-r`/`+r` (repeat) never ends.
fn lsof(args: &[String]) -> Result<(), String> {
    let repeats = |a: &&String| {
        a.strip_prefix(['-', '+']).is_some_and(|flags| {
            flags
                .chars()
                .take_while(char::is_ascii_alphabetic)
                .any(|c| c == 'r')
        })
    };
    match args.iter().find(repeats) {
        Some(a) => Err(format!("`{a}` repeats forever.")),
        None => Ok(()),
    }
}

fn getent(args: &[String]) -> Result<(), String> {
    const GETENT: Spec = Spec {
        short: "i",
        short_value: "s",
        long: &["no-idn"],
        long_value: &["service"],
        ..NONE
    };
    let p = parse(&GETENT, args)?;
    if p.args.is_empty() {
        return Err("name a database.".into());
    }
    Ok(())
}

/// `dig`: `+options`, `@server` and names, and only the dash options
/// `-4 -6 -t V -x V -p V -c V -q V`, each a word of its own (dig reads
/// clusters such as `-4f FILE`, so nothing else passes: no `-f`, `-k`, `-y`).
fn dig(args: &[String]) -> Result<(), String> {
    let mut words = args.iter();
    while let Some(a) = words.next() {
        match a.as_str() {
            "-4" | "-6" => {}
            "-t" | "-x" | "-p" | "-c" | "-q" => {
                words
                    .next()
                    .ok_or_else(|| format!("`{a}` needs a value."))?;
            }
            _ if a.starts_with('-') => return Err(format!("`{a}` isn’t allowed.")),
            _ => {}
        }
    }
    Ok(())
}

/// One name (and a server); options as `-name` or `-name=value`. Without a
/// name nslookup waits for input.
fn nslookup(args: &[String]) -> Result<(), String> {
    let names: Vec<&String> = args.iter().filter(|a| !a.starts_with('-')).collect();
    if names.is_empty() || names.len() > 2 || args.iter().any(|a| a == "-") {
        return Err("name what to look up (and, optionally, a server).".into());
    }
    Ok(())
}

/// No `-w` (waits forever).
fn host(args: &[String]) -> Result<(), String> {
    const HOST: Spec = Spec {
        short: "adlrsTUC46vi",
        short_value: "tcWRNm",
        ..NONE
    };
    let p = parse(&HOST, args)?;
    if p.args.is_empty() || p.args.len() > 2 {
        return Err("name what to look up (and, optionally, a server).".into());
    }
    Ok(())
}

const W: Spec = Spec {
    short: "hiusfo",
    long: &[
        "no-header",
        "ignore-client",
        "short",
        "from",
        "old-style",
        "ip-addr",
    ],
    ..NONE
};

/// Only in batch mode with a count: `top -bn1`.
fn top(args: &[String]) -> Result<(), String> {
    const TOP: Spec = Spec {
        short: "bcHiSs1",
        short_value: "ndpuUoO",
        ..NONE
    };
    let p = parse(&TOP, args)?;
    if !(p.has(&["-b"]) && p.has(&["-n"])) || !p.args.is_empty() {
        return Err("use `top -bn1`.".into());
    }
    Ok(())
}

/// `nginx -t` may create its log files as root, but it is the documented way
/// to validate a configuration, so it stays.
fn nginx(args: &[String]) -> Result<(), String> {
    if args.is_empty()
        || args
            .iter()
            .any(|a| !matches!(a.as_str(), "-t" | "-v" | "-T" | "-V"))
    {
        return Err("only `nginx -t`, `-T`, `-v` or `-V`.".into());
    }
    Ok(())
}

/// GET or HEAD to an http(s) URL, writing nothing but `-o /dev/null`.
fn curl(args: &[String]) -> Result<(), String> {
    const CURL: Spec = Spec {
        short: "sSILvifk",
        short_value: "mHAwoX",
        long: &[
            "silent",
            "show-error",
            "head",
            "location",
            "verbose",
            "include",
            "fail",
            "compressed",
            "insecure",
        ],
        long_value: &[
            "max-time",
            "connect-timeout",
            "header",
            "user-agent",
            "write-out",
            "output",
            "request",
            "max-redirs",
        ],
        ..NONE
    };
    let p = parse(&CURL, args)?;
    if let Some(o) = p.values(&["-o", "--output"]).find(|o| *o != "/dev/null") {
        return Err(format!("output to `{o}`: only `-o /dev/null` is allowed."));
    }
    if let Some(m) = p
        .values(&["-X", "--request"])
        .find(|m| !m.eq_ignore_ascii_case("GET") && !m.eq_ignore_ascii_case("HEAD"))
    {
        return Err(format!("`{m}`: only GET and HEAD requests."));
    }
    if let Some(w) = p
        .values(&["-w", "--write-out"])
        .find(|w| w.starts_with('@') || w.to_lowercase().contains("%output"))
    {
        return Err(format!("`-w {w}` could write a file."));
    }
    // `-H @file` and friends send a file's contents (`/etc/shadow`).
    if let Some(v) = p
        .flags
        .iter()
        .filter_map(|(_, v)| v.as_deref())
        .find(|v| v.starts_with('@'))
    {
        return Err(format!("`{v}`: values read from a file aren’t allowed."));
    }
    if p.args.is_empty() {
        return Err("name an http:// or https:// URL.".into());
    }
    // `[1-9]` and `{a,b}` make curl fetch many URLs.
    if let Some(u) = p.args.iter().find(|u| u.contains(['[', ']', '{', '}'])) {
        return Err(format!("`{u}`: URL patterns aren’t allowed."));
    }
    let web = |u: &str| {
        let lower = u.to_lowercase();
        lower.starts_with("http://") || lower.starts_with("https://")
    };
    match p.args.iter().find(|u| !web(u)) {
        Some(u) => Err(format!("`{u}`: only http:// and https:// URLs.")),
        None => Ok(()),
    }
}
