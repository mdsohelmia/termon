use std::ops::RangeInclusive;

use serde::{Deserialize, Serialize};
use termon_keys::KeyId;
use time::OffsetDateTime;

termon_keys::uuid_id!(
    /// Stable identity of a [`Host`].
    HostId
);

termon_keys::uuid_id!(
    /// Stable identity of a [`HostGroup`].
    GroupId
);

/// How Termon authenticates to a host.
///
/// The method only records the user's intent. Secrets never live on the host
/// record: passwords and private keys are held by the OS credential store and
/// referenced through an identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthMethod {
    /// Ask for a password when connecting.
    #[default]
    Password,
    /// Use a private key from the key manager.
    PublicKey,
    /// Use the running SSH agent.
    Agent,
    /// Server-driven prompts (for example one-time codes).
    KeyboardInteractive,
}

impl AuthMethod {
    pub const ALL: [AuthMethod; 4] = [
        AuthMethod::Password,
        AuthMethod::PublicKey,
        AuthMethod::Agent,
        AuthMethod::KeyboardInteractive,
    ];

    /// Stable storage key. Never change an existing value.
    pub fn as_key(self) -> &'static str {
        match self {
            AuthMethod::Password => "password",
            AuthMethod::PublicKey => "public_key",
            AuthMethod::Agent => "agent",
            AuthMethod::KeyboardInteractive => "keyboard_interactive",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|method| method.as_key() == key)
    }

    /// Short user-facing label.
    pub fn label(self) -> &'static str {
        match self {
            AuthMethod::Password => "Password",
            AuthMethod::PublicKey => "Private key",
            AuthMethod::Agent => "SSH agent",
            AuthMethod::KeyboardInteractive => "Keyboard-interactive",
        }
    }
}

/// The operating system a host runs, shown as its icon.
///
/// Chosen by the user, or detected from the server on first connect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostOs {
    #[default]
    Unknown,
    Linux,
    Ubuntu,
    Debian,
    Fedora,
    CentOs,
    RedHat,
    Rocky,
    Alpine,
    Arch,
    OpenSuse,
    Kali,
    RaspberryPi,
    FreeBsd,
    MacOs,
    Windows,
}

impl HostOs {
    pub const ALL: [HostOs; 16] = [
        HostOs::Unknown,
        HostOs::Linux,
        HostOs::Ubuntu,
        HostOs::Debian,
        HostOs::Fedora,
        HostOs::CentOs,
        HostOs::RedHat,
        HostOs::Rocky,
        HostOs::Alpine,
        HostOs::Arch,
        HostOs::OpenSuse,
        HostOs::Kali,
        HostOs::RaspberryPi,
        HostOs::FreeBsd,
        HostOs::MacOs,
        HostOs::Windows,
    ];

    /// Stable storage key. Never change an existing value.
    pub fn as_key(self) -> &'static str {
        match self {
            HostOs::Unknown => "unknown",
            HostOs::Linux => "linux",
            HostOs::Ubuntu => "ubuntu",
            HostOs::Debian => "debian",
            HostOs::Fedora => "fedora",
            HostOs::CentOs => "centos",
            HostOs::RedHat => "redhat",
            HostOs::Rocky => "rocky",
            HostOs::Alpine => "alpine",
            HostOs::Arch => "arch",
            HostOs::OpenSuse => "opensuse",
            HostOs::Kali => "kali",
            HostOs::RaspberryPi => "raspberry_pi",
            HostOs::FreeBsd => "freebsd",
            HostOs::MacOs => "macos",
            HostOs::Windows => "windows",
        }
    }

    /// Unknown keys (for example from a newer version) read as [`HostOs::Unknown`].
    pub fn from_key(key: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|os| os.as_key() == key)
            .unwrap_or_default()
    }

    /// Identifies the OS from the output of
    /// `cat /etc/os-release 2>/dev/null || uname -s`. Uses `ID`, then
    /// `ID_LIKE`; anything else Linux-like is [`HostOs::Linux`].
    pub fn detect(output: &str) -> Self {
        let field = |name: &str| {
            output.lines().find_map(|line| {
                let value = line.trim().strip_prefix(name)?.strip_prefix('=')?;
                Some(value.trim().trim_matches(['"', '\'']).to_ascii_lowercase())
            })
        };
        let from_id = |id: &str| match id {
            "ubuntu" => Some(HostOs::Ubuntu),
            "debian" => Some(HostOs::Debian),
            "raspbian" => Some(HostOs::RaspberryPi),
            "fedora" => Some(HostOs::Fedora),
            "centos" => Some(HostOs::CentOs),
            "rhel" => Some(HostOs::RedHat),
            "rocky" => Some(HostOs::Rocky),
            "alpine" => Some(HostOs::Alpine),
            "arch" | "archarm" => Some(HostOs::Arch),
            "kali" => Some(HostOs::Kali),
            "freebsd" => Some(HostOs::FreeBsd),
            id if id.starts_with("opensuse") || id == "sles" || id == "suse" => {
                Some(HostOs::OpenSuse)
            }
            _ => None,
        };
        if let Some(id) = field("ID") {
            if let Some(os) = from_id(&id) {
                return os;
            }
            if let Some(os) =
                field("ID_LIKE").and_then(|like| like.split_whitespace().find_map(from_id))
            {
                return os;
            }
            return HostOs::Linux;
        }
        match output.trim() {
            "Darwin" => HostOs::MacOs,
            "FreeBSD" => HostOs::FreeBsd,
            "Linux" => HostOs::Linux,
            _ => HostOs::Unknown,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            HostOs::Unknown => "Not set",
            HostOs::Linux => "Linux",
            HostOs::Ubuntu => "Ubuntu",
            HostOs::Debian => "Debian",
            HostOs::Fedora => "Fedora",
            HostOs::CentOs => "CentOS",
            HostOs::RedHat => "Red Hat Enterprise Linux",
            HostOs::Rocky => "Rocky Linux",
            HostOs::Alpine => "Alpine Linux",
            HostOs::Arch => "Arch Linux",
            HostOs::OpenSuse => "openSUSE",
            HostOs::Kali => "Kali Linux",
            HostOs::RaspberryPi => "Raspberry Pi OS",
            HostOs::FreeBsd => "FreeBSD",
            HostOs::MacOs => "macOS",
            HostOs::Windows => "Windows",
        }
    }
}

/// Per-host connection tuning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionSettings {
    /// TCP connect + handshake timeout, in seconds.
    pub connect_timeout_secs: u16,
    /// SSH keepalive interval in seconds; `0` disables keepalives.
    pub keepalive_interval_secs: u16,
    /// Forward the local SSH agent to shells on this host. Off by default:
    /// anyone with root on the server can use the agent while connected.
    #[serde(default)]
    pub forward_agent: bool,
}

impl ConnectionSettings {
    pub const DEFAULT_CONNECT_TIMEOUT_SECS: u16 = 15;
    pub const DEFAULT_KEEPALIVE_INTERVAL_SECS: u16 = 30;
    /// Accepted connect timeouts, in seconds.
    pub const CONNECT_TIMEOUT_SECS: RangeInclusive<u16> = 1..=600;
    /// Accepted keepalive intervals, in seconds.
    pub const KEEPALIVE_INTERVAL_SECS: RangeInclusive<u16> = 0..=3600;

    /// Settings from elsewhere (another device): a value out of range is
    /// replaced by its default rather than refused.
    pub fn or_defaults(
        connect_timeout_secs: u16,
        keepalive_interval_secs: u16,
        forward_agent: bool,
    ) -> Self {
        let defaults = Self::default();
        Self {
            connect_timeout_secs: if Self::CONNECT_TIMEOUT_SECS.contains(&connect_timeout_secs) {
                connect_timeout_secs
            } else {
                defaults.connect_timeout_secs
            },
            keepalive_interval_secs: if Self::KEEPALIVE_INTERVAL_SECS
                .contains(&keepalive_interval_secs)
            {
                keepalive_interval_secs
            } else {
                defaults.keepalive_interval_secs
            },
            forward_agent,
        }
    }
}

impl Default for ConnectionSettings {
    fn default() -> Self {
        Self {
            connect_timeout_secs: Self::DEFAULT_CONNECT_TIMEOUT_SECS,
            keepalive_interval_secs: Self::DEFAULT_KEEPALIVE_INTERVAL_SECS,
            forward_agent: false,
        }
    }
}

/// A saved server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Host {
    pub id: HostId,
    /// Display name. Always non-empty after validation.
    pub name: String,
    pub hostname: String,
    pub port: u16,
    /// Empty means "use the local account name when connecting".
    pub username: String,
    pub auth_method: AuthMethod,
    /// The saved key used with [`AuthMethod::PublicKey`].
    pub key_id: Option<KeyId>,
    /// A password for this host is in the OS credential store.
    pub password_saved: bool,
    pub os: HostOs,
    pub group_id: Option<GroupId>,
    /// Normalized: trimmed, unique (case-insensitive), in user order.
    pub tags: Vec<String>,
    pub notes: String,
    pub favorite: bool,
    pub connection: ConnectionSettings,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_connected_at: Option<OffsetDateTime>,
}

impl Host {
    /// `user@host:port`, omitting the user when empty and the port when 22.
    pub fn address(&self) -> String {
        let mut address = String::new();
        if !self.username.is_empty() {
            address.push_str(&self.username);
            address.push('@');
        }
        if self.hostname.contains(':') {
            // IPv6 literal: bracket it so the port separator stays unambiguous.
            address.push('[');
            address.push_str(&self.hostname);
            address.push(']');
        } else {
            address.push_str(&self.hostname);
        }
        if self.port != 22 {
            address.push(':');
            address.push_str(&self.port.to_string());
        }
        address
    }
}

/// A named folder of hosts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostGroup {
    pub id: GroupId,
    pub name: String,
}

impl HostGroup {
    pub const MAX_NAME_CHARS: usize = 64;

    /// Trims and validates a group name, returning a display-ready message on failure.
    pub fn validate_name(name: &str) -> Result<String, String> {
        let name = name.trim();
        if name.is_empty() {
            Err("Enter a group name.".into())
        } else if name.chars().count() > Self::MAX_NAME_CHARS {
            Err(format!("Use {} characters or fewer.", Self::MAX_NAME_CHARS))
        } else if name.chars().any(char::is_control) {
            Err("Remove control characters.".into())
        } else {
            Ok(name.to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(username: &str, hostname: &str, port: u16) -> Host {
        let now = OffsetDateTime::UNIX_EPOCH;
        Host {
            id: HostId::new(),
            name: "n".into(),
            hostname: hostname.into(),
            port,
            username: username.into(),
            auth_method: AuthMethod::Password,
            key_id: None,
            password_saved: false,
            os: HostOs::Unknown,
            group_id: None,
            tags: vec![],
            notes: String::new(),
            favorite: false,
            connection: ConnectionSettings::default(),
            created_at: now,
            updated_at: now,
            last_connected_at: None,
        }
    }

    #[test]
    fn address_omits_default_port_and_empty_user() {
        assert_eq!(host("", "example.com", 22).address(), "example.com");
        assert_eq!(
            host("deploy", "example.com", 2222).address(),
            "deploy@example.com:2222"
        );
    }

    #[test]
    fn address_brackets_ipv6() {
        assert_eq!(host("root", "::1", 22).address(), "root@[::1]");
        assert_eq!(host("", "fe80::1", 2200).address(), "[fe80::1]:2200");
    }

    #[test]
    fn auth_method_keys_round_trip() {
        for method in AuthMethod::ALL {
            assert_eq!(AuthMethod::from_key(method.as_key()), Some(method));
        }
        assert_eq!(AuthMethod::from_key("bogus"), None);
    }

    #[test]
    fn os_keys_round_trip_and_unknown_is_lenient() {
        for os in HostOs::ALL {
            assert_eq!(HostOs::from_key(os.as_key()), os);
        }
        assert_eq!(HostOs::from_key("plan9"), HostOs::Unknown);
    }

    #[test]
    fn os_is_detected_from_os_release_or_uname() {
        let ubuntu = "PRETTY_NAME=\"Ubuntu 24.04.2 LTS\"\nNAME=\"Ubuntu\"\nVERSION_ID=\"24.04\"\nID=ubuntu\nID_LIKE=debian\n";
        assert_eq!(HostOs::detect(ubuntu), HostOs::Ubuntu);
        assert_eq!(
            HostOs::detect("ID=\"rhel\"\nID_LIKE=\"fedora\""),
            HostOs::RedHat
        );
        assert_eq!(HostOs::detect("ID=opensuse-leap\n"), HostOs::OpenSuse);
        assert_eq!(
            HostOs::detect("ID=linuxmint\nID_LIKE=\"ubuntu debian\""),
            HostOs::Ubuntu
        );
        assert_eq!(HostOs::detect("ID=nixos\n"), HostOs::Linux);
        assert_eq!(HostOs::detect("Darwin\n"), HostOs::MacOs);
        assert_eq!(HostOs::detect("FreeBSD\n"), HostOs::FreeBsd);
        assert_eq!(HostOs::detect(""), HostOs::Unknown);
    }
}
