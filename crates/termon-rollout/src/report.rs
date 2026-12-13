//! What a plan did, per host, for Claude and the user.

/// Where a host ended up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostOutcome {
    /// Every step, check and verify passed.
    Done,
    /// Something failed (`why`) and its rollbacks ran.
    RolledBack {
        why: String,
    },
    /// Something failed and a rollback failed too: needs a person.
    RollbackFailed {
        why: String,
    },
    /// Something failed before anything needed undoing.
    Failed {
        why: String,
    },
    /// Stopped mid-way: its state is unknown.
    Interrupted,
    NotStarted,
}

impl HostOutcome {
    /// A few words for the grid and the rollout view.
    pub fn label(&self) -> &'static str {
        match self {
            HostOutcome::Done => "done",
            HostOutcome::RolledBack { .. } => "rolled back",
            HostOutcome::RollbackFailed { .. } => "rollback failed",
            HostOutcome::Failed { .. } => "failed",
            HostOutcome::Interrupted => "interrupted (state unknown)",
            HostOutcome::NotStarted => "not started",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostReport {
    pub id: String,
    pub name: String,
    pub outcome: HostOutcome,
}

/// Why the plan ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Ending {
    /// Every host is done.
    Completed,
    /// A host failed; its batch was rolled back.
    Failed,
    /// The user pressed Stop.
    Stopped,
    /// The agent's turn ended; the current batch finished first.
    WoundDown,
    /// A host of batch `batch` (from 0; the canary is 0) may no longer be
    /// changed (Settings changed its level or scope), so that batch didn't
    /// start.
    SettingsChanged { batch: usize },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub title: String,
    pub ending: Ending,
    /// In the order the hosts were to run.
    pub hosts: Vec<HostReport>,
}

impl Report {
    pub fn ok(&self) -> bool {
        self.ending == Ending::Completed
    }

    /// The report as Claude gets it: failed rollbacks first and loud.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for h in &self.hosts {
            if let HostOutcome::RollbackFailed { why } = &h.outcome {
                out.push_str(&format!(
                    "ROLLBACK FAILED on {}: {why}. Tell the user first: this host needs a \
                     person to look at it. Nothing more was run.\n",
                    h.name
                ));
            }
        }
        let n = self.hosts.len();
        out.push_str(&match self.ending {
            Ending::Completed => format!("Plan “{}”: done on all {n} hosts.\n", self.title),
            Ending::Failed => format!(
                "Plan “{}”: stopped after a failure; the failing batch was rolled back, \
                 earlier batches stay changed.\n",
                self.title
            ),
            Ending::Stopped => format!(
                "Plan “{}”: stopped by the user. Interrupted hosts weren't rolled back: \
                 their state is unknown.\n",
                self.title
            ),
            Ending::WoundDown => format!(
                "Plan “{}”: stopped after the current batch because the turn ended.\n",
                self.title
            ),
            Ending::SettingsChanged { batch } => format!(
                "Plan “{}”: stopped before batch {batch} because a host's level changed in \
                 Settings; earlier batches stay changed.\n",
                self.title
            ),
        });
        for h in &self.hosts {
            let detail = match &h.outcome {
                HostOutcome::RolledBack { why }
                | HostOutcome::RollbackFailed { why }
                | HostOutcome::Failed { why } => format!(": {why}"),
                _ => String::new(),
            };
            out.push_str(&format!("- {}: {}{detail}\n", h.name, h.outcome.label()));
        }
        out
    }
}
