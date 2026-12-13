//! Whether a command line does something hard to undo, for a warning on
//! history lines before they're run again.
//!
//! A short list of well-known cases, read from the shell's own words (so a
//! quoted `"rm -rf"` in an `echo` doesn't count). It's a reminder, not a
//! guard: anything it misses runs as it always would.

use crate::shell;

/// Why `command` deserves a second look, if it does.
pub fn risk(command: &str) -> Option<&'static str> {
    let lowered = command.to_ascii_lowercase();
    for sql in [
        "drop database",
        "drop table",
        "drop schema",
        "truncate table",
    ] {
        if lowered.contains(sql) {
            return Some("drops data");
        }
    }
    if ["/dev/sd", "/dev/nvme", "/dev/vd", "/dev/xvd", "/dev/mmcblk"]
        .iter()
        .any(|disk| redirects_to(command, disk))
    {
        return Some("overwrites a disk");
    }
    shell::commands(&format!("{command} "))
        .iter()
        .find_map(|line| command_risk(unwrap(&line.words)))
}

/// `> /dev/sda`, `>/dev/sda1`, `>> /dev/nvme0n1`.
fn redirects_to(command: &str, target: &str) -> bool {
    command.match_indices('>').any(|(at, _)| {
        command[at + 1..]
            .trim_start_matches('>')
            .trim_start()
            .starts_with(target)
    })
}

/// The command `words` run, past `sudo`, `env` and similar wrappers and
/// variable assignments.
fn unwrap(words: &[String]) -> &[String] {
    let mut rest = words;
    loop {
        match rest.first().map(String::as_str) {
            Some("sudo" | "doas") => {
                rest = &rest[1..];
                // Its options, and the values of those that take one.
                while let Some(option) = rest.first().filter(|w| w.starts_with('-')) {
                    let takes_value = matches!(option.as_str(), "-u" | "-g" | "-C" | "-D" | "-h");
                    rest = &rest[(1 + usize::from(takes_value)).min(rest.len())..];
                }
            }
            Some("env" | "nohup" | "time" | "nice" | "command" | "exec") => rest = &rest[1..],
            Some(word) if word.contains('=') && !word.starts_with('-') => rest = &rest[1..],
            _ => return rest,
        }
    }
}

fn command_risk(words: &[String]) -> Option<&'static str> {
    let (program, args) = words.split_first()?;
    let program = program.rsplit('/').next().unwrap_or(program);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let has = |long: &str, short: char| {
        args.iter().any(|a| {
            *a == long || (a.starts_with('-') && !a.starts_with("--") && a[1..].contains(short))
        })
    };
    let first = args.first().copied();
    match program {
        "rm" if has("--recursive", 'r') || has("--recursive", 'R') => Some("deletes recursively"),
        "shred" => Some("destroys files"),
        "dd" if args.iter().any(|a| a.starts_with("of=")) => Some("writes raw data"),
        p if p.starts_with("mkfs") => Some("formats a disk"),
        "wipefs" => Some("formats a disk"),
        "chmod" | "chown" | "chgrp" if has("--recursive", 'R') && args.contains(&"/") => {
            Some("changes every file")
        }
        "reboot" | "shutdown" | "poweroff" | "halt" => Some("stops the machine"),
        "systemctl" if matches!(first, Some("reboot" | "poweroff" | "halt" | "kexec")) => {
            Some("stops the machine")
        }
        "init" if matches!(first, Some("0" | "6")) => Some("stops the machine"),
        "crontab" if has("--remove", 'r') => Some("deletes the crontab"),
        "iptables" | "ip6tables" if has("--flush", 'F') => Some("flushes firewall rules"),
        "ufw" if matches!(first, Some("disable" | "reset")) => Some("turns the firewall off"),
        "git" => match first? {
            "push" if has("--force", 'f') || args.iter().any(|a| a.starts_with('+')) => {
                Some("force-pushes")
            }
            "reset" if args.contains(&"--hard") => Some("discards changes"),
            "clean" if has("--force", 'f') => Some("deletes untracked files"),
            "branch" if args.contains(&"-D") => Some("deletes a branch"),
            _ => None,
        },
        "docker" | "podman" => match (first?, args.get(1).copied()) {
            ("system" | "volume" | "image" | "container", Some("prune")) => Some("deletes data"),
            ("volume", Some("rm")) => Some("deletes data"),
            _ => None,
        },
        "kubectl" | "oc" if first == Some("delete") => Some("deletes resources"),
        "terraform" | "tofu" if first == Some("destroy") => Some("destroys infrastructure"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hard_to_undo_commands_are_flagged() {
        for (command, why) in [
            ("rm -rf /var/www/old", "deletes recursively"),
            ("sudo rm -r build", "deletes recursively"),
            ("sudo -u deploy rm --recursive x", "deletes recursively"),
            ("cd /srv && rm -Rf cache", "deletes recursively"),
            ("dd if=disk.img of=/dev/sdb bs=4M", "writes raw data"),
            ("mkfs.ext4 /dev/sdb1", "formats a disk"),
            ("cat zero > /dev/sda", "overwrites a disk"),
            ("git push -f origin main", "force-pushes"),
            ("git push origin +main", "force-pushes"),
            ("git reset --hard HEAD~3", "discards changes"),
            ("git clean -fdx", "deletes untracked files"),
            ("docker system prune -a", "deletes data"),
            ("kubectl delete pod web-1", "deletes resources"),
            ("psql -c 'DROP TABLE users'", "drops data"),
            ("sudo reboot", "stops the machine"),
            ("systemctl poweroff", "stops the machine"),
            ("chown -R www-data /", "changes every file"),
            ("crontab -r", "deletes the crontab"),
            ("FOO=1 terraform destroy", "destroys infrastructure"),
        ] {
            assert_eq!(risk(command), Some(why), "{command}");
        }
    }

    #[test]
    fn everyday_commands_are_not() {
        for command in [
            "rm notes.txt",
            "ls -rf",
            "echo 'rm -rf /'",
            "git push origin main",
            "git push --force-with-lease",
            "git reset HEAD~1",
            "git branch -d merged",
            "docker ps -a",
            "kubectl get pods",
            "systemctl restart nginx",
            "chmod -R 755 ./public",
            "dd if=/dev/zero bs=1M count=1",
            "echo hi > /tmp/sda",
            "",
        ] {
            assert_eq!(risk(command), None, "{command}");
        }
    }
}
