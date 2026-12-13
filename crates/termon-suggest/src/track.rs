//! What a command run at the prompt does to the shell completion talks
//! about, for when the shell doesn't say (no shell integration).
//!
//! Server data (files, branches, units) is only right for the shell
//! Termon connected to. After `ssh db-01`, `sudo -i` or `docker exec -it`,
//! the prompt belongs to another machine or user, so the caller stops
//! using server data until a matching `exit`. This is a cautious guess:
//! it may switch server data off when it wasn't needed, but it shouldn't
//! leave it on when the prompt has changed hands.

use crate::shell;

/// The effect of a command on where the next prompt runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Moves {
    Stays,
    /// Changes folder (`cd`, `pushd`, `popd`).
    Folder,
    /// Leaves a nested shell (`exit`, `logout`).
    Leaves,
    /// Starts a nested shell, here or elsewhere.
    Enters,
}

const SHELLS: &[&str] = &["sh", "bash", "zsh", "fish", "ksh", "dash", "tcsh", "csh"];
const NESTING: &[&str] = &[
    "mosh",
    "telnet",
    "su",
    "tmux",
    "screen",
    "byobu",
    "chroot",
    "nsenter",
    "machinectl",
    "toolbox",
    "distrobox",
    "lxc",
    "virsh",
];

/// What `command` (a whole command line) does, the strongest effect of its
/// parts (`cd /srv && ssh web` enters).
pub fn moves(command: &str) -> Moves {
    command
        .split(['\n', ';', '|', '&', '(', ')'])
        .map(|part| part_moves(&shell::parse(&format!("{part} ")).words))
        .max()
        .unwrap_or(Moves::Stays)
}

fn part_moves(words: &[String]) -> Moves {
    let words: Vec<&str> = words
        .iter()
        .map(String::as_str)
        .skip_while(|w| w.contains('=') && !w.starts_with('-'))
        .collect();
    let Some((&program, args)) = words.split_first() else {
        return Moves::Stays;
    };
    let program = program.rsplit('/').next().unwrap_or(program);
    let operands = || args.iter().filter(|a| !a.starts_with('-'));
    match program {
        "cd" | "pushd" | "popd" => Moves::Folder,
        "exit" | "logout" => Moves::Leaves,
        "exec" | "command" | "nohup" | "time" => part_moves(&owned(args)),
        "sudo" | "doas" => {
            if args
                .iter()
                .any(|a| matches!(*a, "-i" | "-s" | "--login" | "--shell"))
            {
                Moves::Enters
            } else {
                // `sudo -u deploy bash`: whatever it runs, after the
                // options (and the values of those that take one).
                let mut rest = args.iter();
                let mut command = Vec::new();
                while let Some(arg) = rest.next() {
                    if arg.starts_with('-') {
                        if matches!(
                            *arg,
                            "-u" | "-g" | "-C" | "-D" | "-h" | "-p" | "-r" | "-t" | "-U" | "-T"
                        ) {
                            rest.next();
                        }
                    } else {
                        command.push((*arg).to_owned());
                        command.extend(rest.map(|a| (*a).to_owned()));
                        break;
                    }
                }
                part_moves(&command)
            }
        }
        "ssh" => {
            // With a command after the destination it runs and returns.
            let mut rest = args.iter();
            let mut operands = 0;
            while let Some(arg) = rest.next() {
                if let Some(flags) = arg.strip_prefix('-') {
                    // Options that take a value: the next word is it.
                    if flags.len() == 1 && "BbcDEeFIiJLlmOopQRSWw".contains(flags) {
                        rest.next();
                    }
                } else {
                    operands += 1;
                }
            }
            if operands <= 1 {
                Moves::Enters
            } else {
                Moves::Stays
            }
        }
        "docker" | "podman" | "kubectl" | "oc" => {
            let interactive = args
                .iter()
                .any(|a| matches!(*a, "-it" | "-ti" | "-i" | "--interactive" | "--stdin"));
            let execs = args
                .first()
                .is_some_and(|s| matches!(*s, "exec" | "run" | "attach"));
            if execs && interactive {
                Moves::Enters
            } else {
                Moves::Stays
            }
        }
        // A shell with no script or `-c` runs interactively.
        p if SHELLS.contains(&p) => {
            if args.contains(&"-c") || operands().next().is_some() {
                Moves::Stays
            } else {
                Moves::Enters
            }
        }
        p if NESTING.contains(&p) => Moves::Enters,
        _ => Moves::Stays,
    }
}

fn owned(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| (*w).to_owned()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_shells_are_noticed() {
        for command in [
            "ssh db-01",
            "ssh -p 2222 -i ~/.ssh/id deploy@web",
            "sudo -i",
            "sudo su -",
            "sudo -u postgres bash",
            "su - deploy",
            "bash",
            "zsh -l",
            "docker exec -it web sh",
            "kubectl exec -it pod -- bash",
            "tmux attach",
            "cd /srv && ssh web",
            "exec bash",
        ] {
            assert_eq!(moves(command), Moves::Enters, "{command}");
        }
    }

    #[test]
    fn commands_that_return_stay() {
        for command in [
            "ssh web uptime",
            "ssh -p 22 web 'df -h'",
            "sudo systemctl restart nginx",
            "sudo -u deploy git pull",
            "bash deploy.sh",
            "sh -c 'echo hi'",
            "docker ps",
            "docker exec web ls",
            "ls -la",
            "",
        ] {
            assert_eq!(moves(command), Moves::Stays, "{command}");
        }
        assert_eq!(moves("cd /etc"), Moves::Folder);
        assert_eq!(moves("FOO=1 popd"), Moves::Folder);
        assert_eq!(moves("exit"), Moves::Leaves);
    }
}
