//! Server (host) domain model for Termon.
//!
//! This crate is deliberately independent of GPUI, SQLite and SSH. It owns:
//! - the [`Host`] and [`HostGroup`] records,
//! - [`HostDraft`], the unvalidated form input, and its validation rules,
//! - [`HostFilter`], the search and filter semantics used by every host list,
//! - [`SshTarget`], a typed `user@host[:port]` destination,
//! - reading `~/.ssh/config` and `known_hosts` for import.

mod draft;
mod filter;
mod model;
mod openssh;
mod target;

pub use draft::{FieldError, HostDraft, HostField, ValidatedHost, parse_tags};
pub use filter::HostFilter;
pub use model::{AuthMethod, ConnectionSettings, GroupId, Host, HostGroup, HostId, HostOs};
pub use openssh::{
    ConfigHost, KnownHostEntry, KnownHostsScan, key_rank, parse_known_hosts, parse_ssh_config,
};
pub use target::SshTarget;
pub use termon_keys::{KeyId, normalize_host, uuid_id};
