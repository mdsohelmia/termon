//! What the agent may do without asking. The user decides everything else.

use std::collections::HashSet;

/// How permissive a session is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// Reads and listings are allowed once the user has approved one in the
    /// session; every command and every write asks.
    #[default]
    AutoRead,
    /// Every action asks.
    AskAll,
    /// Nothing asks: commands, reads and writes run as the agent sends
    /// them. Still bound by `read_only`. The user turns it on per thread.
    Bypass,
}

/// The session's rules for one host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Policy {
    pub mode: Mode,
    /// The host is read-only for the agent: no commands, no writes.
    pub read_only: bool,
}

/// Something the agent wants to do on the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    RunCommand {
        command: String,
    },
    ReadFile {
        path: String,
    },
    ListDir {
        path: String,
    },
    /// `before` is the file's current text (`None`: a new file), for the diff.
    WriteFile {
        path: String,
        before: Option<String>,
        after: String,
    },
    /// A command on one named host of the fleet.
    RunOn {
        host: String,
        command: String,
    },
    /// A plan Termon will run across hosts. `starts_in`: seconds until it
    /// starts on its own (every host is Autonomous); `None`: it waits for
    /// the user.
    RunPlan {
        review: Box<termon_rollout::Reviewed>,
        starts_in: Option<u64>,
    },
}

/// The `termon` tool that performs `action`.
pub fn tool_of(action: &Action) -> &'static str {
    match action {
        Action::RunCommand { .. } => "run_command",
        Action::ReadFile { .. } => "read_file",
        Action::ListDir { .. } => "list_dir",
        Action::WriteFile { .. } => "write_file",
        Action::RunOn { .. } => "fleet_run",
        Action::RunPlan { .. } => "submit_plan",
    }
}

impl Action {
    fn is_read(&self) -> bool {
        matches!(self, Action::ReadFile { .. } | Action::ListDir { .. })
    }

    /// One line for logs and the audit trail.
    pub fn summary(&self) -> String {
        match self {
            Action::RunCommand { command } => format!("run `{command}`"),
            Action::ReadFile { path } => format!("read {path}"),
            Action::ListDir { path } => format!("list {path}"),
            Action::WriteFile { path, before, .. } => match before {
                Some(_) => format!("edit {path}"),
                None => format!("create {path}"),
            },
            Action::RunOn { host, command } => format!("run `{command}` on {host}"),
            Action::RunPlan { review, .. } => review.plan.summary(),
        }
    }
}

/// The user's answer to an approval card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Allow,
    /// Allow, and don't ask again in this session: for reads, every read;
    /// for a command, the same command text. Writes always ask.
    AllowForSession,
    Deny,
}

/// The gate's ruling before asking anyone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ruling {
    Allowed,
    Ask,
    Forbidden(&'static str),
}

/// Per-session approval state.
#[derive(Debug, Default)]
pub struct Gate {
    policy: Policy,
    reads_approved: bool,
    commands_approved: HashSet<String>,
}

impl Gate {
    pub fn new(policy: Policy) -> Self {
        Self {
            policy,
            ..Self::default()
        }
    }

    /// Changes the mode for the rest of the session. Reads approved so far
    /// stay approved only in auto-read and bypass.
    pub fn set_mode(&mut self, mode: Mode) {
        self.policy.mode = mode;
        if mode == Mode::AskAll {
            self.reads_approved = false;
        }
    }

    pub fn rule(&self, action: &Action) -> Ruling {
        if self.policy.read_only && !action.is_read() {
            return Ruling::Forbidden("This host is read-only for the agent.");
        }
        if self.policy.mode == Mode::Bypass {
            return Ruling::Allowed;
        }
        match action {
            // Set by `record`: any allowed read in auto-read, "always" in
            // ask-all.
            Action::ReadFile { .. } | Action::ListDir { .. } if self.reads_approved => {
                Ruling::Allowed
            }
            Action::RunCommand { command } if self.commands_approved.contains(command) => {
                Ruling::Allowed
            }
            _ => Ruling::Ask,
        }
    }

    /// Remembers what an answer allows from now on.
    pub fn record(&mut self, action: &Action, decision: Decision) {
        match (action, decision) {
            (_, Decision::Deny) => {}
            // In auto-read, approving one read approves reading.
            (a, Decision::Allow) if a.is_read() && self.policy.mode == Mode::AutoRead => {
                self.reads_approved = true;
            }
            (a, Decision::AllowForSession) if a.is_read() => self.reads_approved = true,
            (Action::RunCommand { command }, Decision::AllowForSession) => {
                self.commands_approved.insert(command.clone());
            }
            (Action::RunOn { host, command }, Decision::AllowForSession) => {
                self.commands_approved
                    .insert(format!("{host}\u{0}{command}"));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read() -> Action {
        Action::ReadFile {
            path: "/etc/hosts".into(),
        }
    }
    fn run(c: &str) -> Action {
        Action::RunCommand { command: c.into() }
    }
    fn write() -> Action {
        Action::WriteFile {
            path: "/tmp/x".into(),
            before: None,
            after: "x".into(),
        }
    }

    #[test]
    fn auto_read_asks_once_for_reads_and_always_for_commands_and_writes() {
        let mut gate = Gate::new(Policy::default());
        assert_eq!(gate.rule(&read()), Ruling::Ask);
        gate.record(&read(), Decision::Allow);
        assert_eq!(gate.rule(&read()), Ruling::Allowed);
        assert_eq!(
            gate.rule(&Action::ListDir { path: "/".into() }),
            Ruling::Allowed
        );

        assert_eq!(gate.rule(&run("uptime")), Ruling::Ask);
        gate.record(&run("uptime"), Decision::Allow);
        assert_eq!(gate.rule(&run("uptime")), Ruling::Ask, "once is once");
        gate.record(&run("uptime"), Decision::AllowForSession);
        assert_eq!(gate.rule(&run("uptime")), Ruling::Allowed);
        assert_eq!(gate.rule(&run("uptime; rm -rf /")), Ruling::Ask);

        gate.record(&write(), Decision::AllowForSession);
        assert_eq!(gate.rule(&write()), Ruling::Ask, "writes always ask");
    }

    #[test]
    fn denials_change_nothing_and_ask_all_asks_for_every_read() {
        let mut gate = Gate::new(Policy {
            mode: Mode::AskAll,
            read_only: false,
        });
        gate.record(&read(), Decision::Deny);
        assert_eq!(gate.rule(&read()), Ruling::Ask);
        gate.record(&read(), Decision::Allow);
        assert_eq!(gate.rule(&read()), Ruling::Ask);
        gate.record(&read(), Decision::AllowForSession);
        assert_eq!(gate.rule(&read()), Ruling::Allowed);
    }

    #[test]
    fn switching_to_ask_all_forgets_approved_reads() {
        let mut gate = Gate::new(Policy::default());
        gate.record(&read(), Decision::Allow);
        assert_eq!(gate.rule(&read()), Ruling::Allowed);
        gate.set_mode(Mode::AskAll);
        assert_eq!(gate.rule(&read()), Ruling::Ask);
    }

    #[test]
    fn read_only_hosts_refuse_commands_and_writes_without_asking() {
        let mut gate = Gate::new(Policy {
            mode: Mode::AutoRead,
            read_only: true,
        });
        gate.record(&run("ls"), Decision::AllowForSession);
        assert!(matches!(gate.rule(&run("ls")), Ruling::Forbidden(_)));
        assert!(matches!(gate.rule(&write()), Ruling::Forbidden(_)));
        assert_eq!(gate.rule(&read()), Ruling::Ask);
    }

    #[test]
    fn bypass_allows_everything_but_what_the_host_forbids() {
        let write = Action::WriteFile {
            path: "/etc/motd".into(),
            before: None,
            after: "hi".into(),
        };
        let mut gate = Gate::new(Policy::default());
        gate.set_mode(Mode::Bypass);
        for action in [read(), run("rm -rf /tmp/x"), write.clone()] {
            assert_eq!(gate.rule(&action), Ruling::Allowed, "{action:?}");
        }
        // Back to auto-read: commands ask again.
        gate.set_mode(Mode::AutoRead);
        assert_eq!(gate.rule(&run("ls")), Ruling::Ask);

        let mut read_only = Gate::new(Policy {
            mode: Mode::Bypass,
            read_only: true,
        });
        read_only.set_mode(Mode::Bypass);
        assert!(matches!(read_only.rule(&write), Ruling::Forbidden(_)));
        assert_eq!(read_only.rule(&read()), Ruling::Allowed);
    }
}
