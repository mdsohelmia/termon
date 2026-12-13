//! Plans: the only way the fleet agent changes more than one host. Claude
//! submits a [`Plan`]; [`review`] checks it against the hosts' levels, the
//! forbidden list and the user's limits and splits it into batches; [`run`]
//! runs it: the canary host first, a wait and a re-check, then batches,
//! with a check after every step and the batch rolled back on any failure.
//!
//! Nothing here connects anywhere: commands go through a [`Runner`].

mod engine;
mod plan;
mod report;
mod review;
#[cfg(test)]
mod tests;

pub use engine::{BoxFuture, CommandKind, HostState, Progress, Ran, Runner, run};
pub use plan::{Check, Expect, Plan, Step, Strategy};
pub use report::{Ending, HostOutcome, HostReport, Report};
pub use review::{
    Limits, MAX_ATTEMPTS, MAX_BATCH, MAX_INTERVAL_SECS, MAX_PLAN_HOSTS, MAX_STEPS, MAX_WAIT_SECS,
    PlanHost, Reviewed, review,
};
