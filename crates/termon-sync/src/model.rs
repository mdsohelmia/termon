//! What a device publishes: its library at one moment, without secrets.
//!
//! Records use plain types (ids as UUIDs, enums as their stored keys) so the
//! format doesn't change when the app's own types do. Everything read from
//! another device is validated again before it's saved.

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

/// The snapshot format written by this version.
pub const FORMAT: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    pub id: Uuid,
    /// As the user named it, e.g. “Work MacBook”.
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub format: u32,
    pub device: Device,
    #[serde(with = "time::serde::rfc3339")]
    pub written_at: OffsetDateTime,
    #[serde(default)]
    pub groups: Vec<GroupRecord>,
    #[serde(default)]
    pub hosts: Vec<HostRecord>,
    #[serde(default)]
    pub snippets: Vec<SnippetRecord>,
    #[serde(default)]
    pub known_hosts: Vec<KnownHostRecord>,
    #[serde(default)]
    pub tombstones: Vec<Tombstone>,
}

impl Snapshot {
    pub fn empty(device: Device, written_at: OffsetDateTime) -> Self {
        Self {
            format: FORMAT,
            device,
            written_at,
            groups: Vec::new(),
            hosts: Vec::new(),
            snippets: Vec::new(),
            known_hosts: Vec::new(),
            tombstones: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupRecord {
    pub id: Uuid,
    pub name: String,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

/// A host without its secrets. The key is named by fingerprint, since key ids
/// differ between devices (and the private key never syncs).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostRecord {
    pub id: Uuid,
    pub name: String,
    pub hostname: String,
    pub port: u16,
    pub username: String,
    /// `password`, `public_key`, `agent` or `keyboard_interactive`.
    pub auth_method: String,
    pub key_fingerprint: Option<String>,
    pub os: String,
    pub group_id: Option<Uuid>,
    pub tags: Vec<String>,
    pub notes: String,
    pub favorite: bool,
    pub connect_timeout_secs: u16,
    pub keepalive_interval_secs: u16,
    pub forward_agent: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnippetRecord {
    pub id: Uuid,
    pub name: String,
    pub body: String,
    pub tags: Vec<String>,
    pub run_immediately: bool,
    pub hosts: Vec<Uuid>,
    pub groups: Vec<Uuid>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

/// A trusted host key. Only ever added where none is saved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownHostRecord {
    pub host: String,
    pub port: u16,
    pub algorithm: String,
    pub public_key: String,
    pub fingerprint: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Host,
    Group,
    Snippet,
}

impl Kind {
    pub fn as_key(self) -> &'static str {
        match self {
            Kind::Host => "host",
            Kind::Group => "group",
            Kind::Snippet => "snippet",
        }
    }

    pub fn from_key(key: &str) -> Option<Kind> {
        match key {
            "host" => Some(Kind::Host),
            "group" => Some(Kind::Group),
            "snippet" => Some(Kind::Snippet),
            _ => None,
        }
    }
}

/// A deletion, kept so it reaches the other devices.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tombstone {
    pub kind: Kind,
    pub id: Uuid,
    #[serde(with = "time::serde::rfc3339")]
    pub deleted_at: OffsetDateTime,
}
