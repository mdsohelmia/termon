//! Rules for the fleet agent, kept free of I/O so they're easy to trust:
//! which hosts a target names ([`resolve`]), how much the agent may do on
//! each ([`Level`]), and which commands are read-only checks
//! ([`read_only`]) or never allowed ([`forbidden`]).

mod check;
mod target;
mod words;

pub use check::{forbidden, read_only};
pub use target::{HostGroupInfo, HostInfo, Level, Levels, Target, resolve};
