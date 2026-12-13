//! Peeling wrappers (`sudo -u root`, `nice -n 10`, `timeout -s KILL 5`, …)
//! off a command, so the checks see the command that actually runs. Each
//! wrapper's value-taking flags are known, so a value is never read as the
//! command (`sudo -u root reboot` runs `reboot`, not `root`).

use super::opts::skip_options;
use crate::words::{command_name, is_assignment};

/// What a segment runs once its wrappers are peeled off.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Unwrapped {
    /// The command and its arguments.
    pub words: Vec<String>,
    /// Whole command lines a wrapper hands to a shell (`bash -c STRING`,
    /// `su -c STRING`, `eval …`, `watch …`): check them as commands too.
    pub scripts: Vec<String>,
}

pub(super) fn unwrap(seg: &[String]) -> Unwrapped {
    let mut out = Unwrapped::default();
    let mut words = seg;
    // Each wrapper consumes at least its own name, so this ends.
    loop {
        while words.first().is_some_and(|w| is_assignment(w)) {
            words = &words[1..];
        }
        let Some((first, rest)) = words.split_first() else {
            break;
        };
        words = match command_name(first).as_str() {
            "sudo" => skip_options(
                rest,
                "aCcDgpRrTtUu",
                &[
                    "user",
                    "group",
                    "host",
                    "prompt",
                    "close-from",
                    "chdir",
                    "role",
                    "type",
                    "other-user",
                    "command-timeout",
                    "chroot",
                    "login-class",
                    "auth-type",
                ],
            ),
            "doas" => skip_options(rest, "auC", &[]),
            "pkexec" => skip_options(rest, "", &["user"]),
            "nice" => skip_options(rest, "n", &["adjustment"]),
            "nohup" | "setsid" | "command" | "builtin" | "busybox" => skip_options(rest, "", &[]),
            "exec" => skip_options(rest, "a", &[]),
            "time" => skip_options(rest, "fo", &["format", "output"]),
            "stdbuf" => skip_options(rest, "ioe", &["input", "output", "error"]),
            "ionice" => skip_options(rest, "cnpPu", &["class", "classdata", "pid", "pgid", "uid"]),
            "timeout" => {
                let after = skip_options(rest, "sk", &["signal", "kill-after"]);
                after.get(1..).unwrap_or(&[])
            }
            "chroot" => {
                let after = skip_options(rest, "", &["userspec", "groups"]);
                after.get(1..).unwrap_or(&[])
            }
            "env" => env(rest, &mut out.scripts),
            "watch" => {
                let after = skip_options(rest, "nq", &["interval", "equexit", "chgexit"]);
                out.scripts.push(after.join(" "));
                after
            }
            "xargs" => skip_options(
                rest,
                "nILPdaEs",
                &[
                    "max-args",
                    "replace",
                    "max-lines",
                    "max-procs",
                    "delimiter",
                    "arg-file",
                    "eof",
                    "max-chars",
                    "process-slot-var",
                ],
            ),
            "eval" => {
                out.scripts.push(rest.join(" "));
                &[]
            }
            "sh" | "bash" | "zsh" | "dash" | "ksh" | "ash" | "mksh" => {
                shell(rest, &mut out.scripts);
                &[]
            }
            "flock" => {
                // `flock [opts] FILE -c STRING` or `flock [opts] FILE CMD …`.
                let before = out.scripts.len();
                command_flag(rest, &mut out.scripts);
                if out.scripts.len() > before {
                    &[]
                } else {
                    let after =
                        skip_options(rest, "wE", &["timeout", "wait", "conflict-exit-code"]);
                    after.get(1..).unwrap_or(&[])
                }
            }
            "script" => {
                command_flag(rest, &mut out.scripts);
                &[]
            }
            "systemd-run" => skip_options(
                rest,
                "puMHE",
                &[
                    "property",
                    "unit",
                    "machine",
                    "host",
                    "setenv",
                    "description",
                    "slice",
                    "uid",
                    "gid",
                    "nice",
                    "working-directory",
                    "on-active",
                    "on-boot",
                    "on-startup",
                    "on-unit-active",
                    "on-unit-inactive",
                    "on-calendar",
                    "timer-property",
                    "path-property",
                    "socket-property",
                    "service-type",
                ],
            ),
            "nsenter" => skip_options(rest, "tSG", &["target", "setuid", "setgid"]),
            "unshare" => skip_options(
                rest,
                "SGRw",
                &[
                    "setuid",
                    "setgid",
                    "root",
                    "wd",
                    "propagation",
                    "map-user",
                    "map-group",
                    "map-users",
                    "map-groups",
                ],
            ),
            "setpriv" => skip_options(
                rest,
                "",
                &[
                    "reuid",
                    "regid",
                    "groups",
                    "inh-caps",
                    "ambient-caps",
                    "bounding-set",
                    "securebits",
                    "pdeathsig",
                    "selinux-label",
                    "apparmor-profile",
                    "landlock-access",
                    "landlock-rule",
                ],
            ),
            "strace" => skip_options(
                rest,
                "oepsuESIabPXOU",
                &[
                    "output",
                    "attach",
                    "string-limit",
                    "user",
                    "env",
                    "summary-sort-by",
                    "interruptible",
                    "columns",
                    "trace-path",
                    "overhead",
                    "trace",
                    "signal",
                    "status",
                    "inject",
                    "fault",
                ],
            ),
            // `taskset [-a] [-c] MASK CMD …`; with `-p` it names a process.
            "taskset" if !rest.iter().any(|w| w == "-p" || w == "--pid") => {
                skip_options(rest, "", &[]).get(1..).unwrap_or(&[])
            }
            // `chrt [opts] PRIO CMD …`; with `-p` it names a process.
            "chrt" if !rest.iter().any(|w| w == "-p" || w == "--pid") => {
                let after = skip_options(
                    rest,
                    "TPD",
                    &["sched-runtime", "sched-period", "sched-deadline"],
                );
                after.get(1..).unwrap_or(&[])
            }
            // `sg GROUP [-c] CMD …` hands the command to a shell.
            "sg" => {
                let after = rest.get(1..).unwrap_or(&[]);
                let after = match after.first() {
                    Some(c) if c == "-c" => &after[1..],
                    _ => after,
                };
                out.scripts.push(after.join(" "));
                &[]
            }
            // The multi-call binaries run the tool named next.
            "xtables-nft-multi" | "xtables-legacy-multi" => rest,
            name @ ("su" | "runuser") => {
                let before = out.scripts.len();
                command_flag(rest, &mut out.scripts);
                if name == "runuser" && out.scripts.len() == before {
                    // `runuser -u USER [--] CMD …` runs CMD directly.
                    skip_options(rest, "ugGsw", &["user", "group", "supp-group", "shell"])
                } else {
                    &[]
                }
            }
            _ => break,
        };
    }
    out.words = words.to_vec();
    out
}

/// `env [-i] [-u NAME] [-C DIR] [-S STRING] [NAME=VALUE]… CMD`, with
/// clustered flags (`-vu X`, `-iC /`) and long prefixes (`--un X`).
fn env<'a>(rest: &'a [String], scripts: &mut Vec<String>) -> &'a [String] {
    let mut i = 0;
    while let Some(word) = rest.get(i) {
        i += 1;
        if word == "--" {
            break;
        }
        if let Some(long) = word.strip_prefix("--") {
            let (name, inline) = match long.split_once('=') {
                Some((n, v)) => (n, Some(v)),
                None => (long, None),
            };
            let is = |full: &str| !name.is_empty() && full.starts_with(name);
            if is("split-string") {
                let script = match inline {
                    Some(v) => v.to_owned(),
                    None => {
                        i += 1;
                        rest.get(i - 1).cloned().unwrap_or_default()
                    }
                };
                split_string(script, rest.get(i..).unwrap_or(&[]), scripts);
                return &[];
            }
            if (is("unset") || is("chdir")) && inline.is_none() {
                i += 1;
            }
            continue;
        }
        if word == "-" || is_assignment(word) {
            continue;
        }
        let Some(cluster) = word.strip_prefix('-') else {
            i -= 1;
            break;
        };
        for (at, c) in cluster.char_indices() {
            let attached = &cluster[at + c.len_utf8()..];
            match c {
                'u' | 'C' => {
                    i += usize::from(attached.is_empty());
                    break;
                }
                'S' => {
                    let script = if attached.is_empty() {
                        i += 1;
                        rest.get(i - 1).cloned().unwrap_or_default()
                    } else {
                        attached.to_owned()
                    };
                    split_string(script, rest.get(i..).unwrap_or(&[]), scripts);
                    return &[];
                }
                _ => {}
            }
        }
    }
    rest.get(i..).unwrap_or(&[])
}

/// `env -S 'reboot now' more`: the string is split into the command.
fn split_string(script: String, tail: &[String], scripts: &mut Vec<String>) {
    scripts.push(format!("{script} {}", tail.join(" ")));
}

/// `bash [-o OPT] [-O OPT] [-c] STRING`: with `-c` (alone or in a cluster
/// such as `-ec`), the first word after the options is a command line.
fn shell(rest: &[String], scripts: &mut Vec<String>) {
    let mut has_c = false;
    let mut i = 0;
    while let Some(word) = rest.get(i) {
        if word == "--" {
            i += 1;
            break;
        }
        let is_flag = (word.starts_with('-') || word.starts_with('+')) && word.len() > 1;
        if !is_flag {
            break;
        }
        i += 1;
        if word.starts_with("--") {
            continue;
        }
        let letters = &word[1..];
        has_c |= word.starts_with('-') && letters.contains('c');
        if letters.ends_with(['o', 'O']) {
            i += 1;
        }
    }
    if has_c && let Some(script) = rest.get(i) {
        scripts.push(script.clone());
    }
}

/// `su`'s `-c CMD`, `-cCMD`, `--command=CMD`, `--command CMD` or
/// `--session-command …`, anywhere in its arguments.
fn command_flag(rest: &[String], scripts: &mut Vec<String>) {
    let mut i = 0;
    while let Some(word) = rest.get(i) {
        i += 1;
        if let Some(long) = word.strip_prefix("--") {
            let (name, inline) = match long.split_once('=') {
                Some((n, v)) => (n, Some(v)),
                None => (long, None),
            };
            let takes = name.len() >= 2
                && ("command".starts_with(name) || "session-command".starts_with(name));
            if takes {
                match inline {
                    Some(v) => scripts.push(v.to_owned()),
                    None => {
                        if let Some(v) = rest.get(i) {
                            scripts.push(v.clone());
                        }
                        i += 1;
                    }
                }
            }
        } else if let Some(letters) = word.strip_prefix('-')
            && let Some(at) = letters.find('c')
        {
            let attached = &letters[at + 1..];
            if attached.is_empty() {
                if let Some(v) = rest.get(i) {
                    scripts.push(v.clone());
                }
                i += 1;
            } else {
                scripts.push(attached.to_owned());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(s: &str) -> Unwrapped {
        let words: Vec<String> = s.split_whitespace().map(str::to_owned).collect();
        unwrap(&words)
    }

    #[test]
    fn wrappers_peel_with_their_values() {
        for (line, want) in [
            ("sudo -u root reboot", "reboot"),
            ("sudo -n -u root reboot now", "reboot now"),
            ("sudo --user=root reboot", "reboot"),
            ("sudo --user root reboot", "reboot"),
            ("nice -n 10 reboot", "reboot"),
            ("nice -10 reboot", "reboot"),
            ("timeout -s KILL 5 reboot", "reboot"),
            ("timeout 5 reboot", "reboot"),
            ("env -u X reboot", "reboot"),
            ("env A=1 -i B=2 reboot", "reboot"),
            ("stdbuf -o L reboot", "reboot"),
            ("ionice -c 3 reboot", "reboot"),
            ("chroot / reboot", "reboot"),
            ("xargs -n 1 reboot", "reboot"),
            ("xargs -I {} rm -rf {}", "rm -rf {}"),
            ("watch -n 1 reboot", "reboot"),
            ("A=1 /usr/bin/sudo -E nohup nice reboot", "reboot"),
            ("time -p reboot", "reboot"),
            ("runuser -u root -- reboot", "reboot"),
            ("doas -u root reboot", "reboot"),
            ("doas -a style reboot", "reboot"),
            ("env -vu X reboot", "reboot"),
            ("env -iC / reboot", "reboot"),
            ("env -uX reboot", "reboot"),
            ("env --unset X reboot", "reboot"),
            ("env - PATH=/x reboot", "reboot"),
            ("flock /tmp/l reboot", "reboot"),
            ("flock -w 5 /tmp/l reboot", "reboot"),
            ("systemd-run -p X=1 --unit x reboot", "reboot"),
            ("nsenter -t 1 -m -u -i -n -p reboot", "reboot"),
            ("taskset 0x1 reboot", "reboot"),
            ("taskset -c 0-3 reboot", "reboot"),
            ("chrt -f 99 reboot", "reboot"),
            ("strace -o /dev/null -e trace=none reboot", "reboot"),
            ("unshare -m reboot", "reboot"),
            ("setpriv --reuid 0 reboot", "reboot"),
            ("xtables-nft-multi iptables -F", "iptables -F"),
            ("cat /etc/hosts", "cat /etc/hosts"),
        ] {
            assert_eq!(run(line).words.join(" "), want, "{line}");
        }
    }

    #[test]
    fn shells_hand_over_scripts() {
        for (line, want) in [
            ("bash -c reboot", "reboot"),
            ("bash -o errexit -c reboot", "reboot"),
            ("sh -ec reboot", "reboot"),
            ("su root -c reboot", "reboot"),
            ("su -c reboot root", "reboot"),
            ("su --command=reboot", "reboot"),
            ("su - root --command reboot", "reboot"),
            ("env -S reboot", "reboot "),
            ("eval reboot now", "reboot now"),
            ("env -vS reboot", "reboot "),
            ("flock /tmp/l -c reboot", "reboot"),
            ("script -qc reboot /dev/null", "reboot"),
            ("sg wheel -c reboot", "reboot"),
            ("sg wheel reboot", "reboot"),
            ("sudo bash -c reboot", "reboot"),
        ] {
            assert_eq!(run(line).scripts, [want], "{line}");
        }
        assert!(run("bash script.sh").scripts.is_empty());
    }
}
