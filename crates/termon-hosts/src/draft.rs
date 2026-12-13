use std::net::IpAddr;

use thiserror::Error;

use termon_keys::KeyId;

use crate::model::{AuthMethod, ConnectionSettings, GroupId, Host, HostOs};

/// Maximum lengths, enforced on user input before persistence.
pub(crate) const MAX_NAME_CHARS: usize = 128;
const MAX_HOSTNAME_CHARS: usize = 253;
const MAX_USERNAME_CHARS: usize = 64;
const MAX_TAG_CHARS: usize = 32;
const MAX_TAGS: usize = 16;
const MAX_NOTES_CHARS: usize = 4000;

/// The form field a validation error belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HostField {
    Name,
    Hostname,
    Port,
    Username,
    Tags,
    Notes,
    ConnectTimeout,
    KeepaliveInterval,
}

/// A validation failure for one field, phrased for display next to that field.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{message}")]
pub struct FieldError {
    pub field: HostField,
    pub message: String,
}

impl FieldError {
    fn new(field: HostField, message: impl Into<String>) -> Self {
        Self {
            field,
            message: message.into(),
        }
    }
}

/// Unvalidated host input exactly as typed into a form.
///
/// Text fields are raw strings so validation can report the user's own input
/// back to them. [`HostDraft::validate`] is the only way to obtain a
/// [`ValidatedHost`] that storage accepts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostDraft {
    pub name: String,
    pub hostname: String,
    pub port: String,
    pub username: String,
    pub auth_method: AuthMethod,
    /// Only kept with [`AuthMethod::PublicKey`].
    pub key_id: Option<KeyId>,
    pub os: HostOs,
    pub group_id: Option<GroupId>,
    /// Comma-separated.
    pub tags: String,
    pub notes: String,
    pub favorite: bool,
    /// Forward the local SSH agent to this host's shells.
    pub forward_agent: bool,
    /// See [`ConnectionSettings`]; new hosts start with its defaults.
    pub connect_timeout_secs: u16,
    pub keepalive_interval_secs: u16,
}

impl Default for HostDraft {
    fn default() -> Self {
        let connection = ConnectionSettings::default();
        Self {
            name: String::new(),
            hostname: String::new(),
            port: String::new(),
            username: String::new(),
            auth_method: AuthMethod::default(),
            key_id: None,
            os: HostOs::default(),
            group_id: None,
            tags: String::new(),
            notes: String::new(),
            favorite: false,
            forward_agent: connection.forward_agent,
            connect_timeout_secs: connection.connect_timeout_secs,
            keepalive_interval_secs: connection.keepalive_interval_secs,
        }
    }
}

/// An edit form for an existing host: every field as saved, so what the
/// form doesn't show is kept.
impl From<&Host> for HostDraft {
    fn from(host: &Host) -> Self {
        Self {
            name: host.name.clone(),
            hostname: host.hostname.clone(),
            port: host.port.to_string(),
            username: host.username.clone(),
            auth_method: host.auth_method,
            key_id: host.key_id,
            os: host.os,
            group_id: host.group_id,
            tags: host.tags.join(", "),
            notes: host.notes.clone(),
            favorite: host.favorite,
            forward_agent: host.connection.forward_agent,
            connect_timeout_secs: host.connection.connect_timeout_secs,
            keepalive_interval_secs: host.connection.keepalive_interval_secs,
        }
    }
}

/// Host fields that passed validation and are normalized for storage.
///
/// Fields are private so that [`HostDraft::validate`] (or
/// [`ValidatedHost::copy_of`], from an already saved host) is the only way
/// to obtain one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedHost {
    name: String,
    hostname: String,
    port: u16,
    username: String,
    auth_method: AuthMethod,
    key_id: Option<KeyId>,
    os: HostOs,
    group_id: Option<GroupId>,
    tags: Vec<String>,
    notes: String,
    favorite: bool,
    connection: ConnectionSettings,
}

impl ValidatedHost {
    /// A copy of a saved host named “<name> copy”, not a favorite.
    pub fn copy_of(host: &Host) -> Self {
        let name: String = format!("{} copy", host.name)
            .chars()
            .take(MAX_NAME_CHARS)
            .collect();
        Self {
            name,
            hostname: host.hostname.clone(),
            port: host.port,
            username: host.username.clone(),
            auth_method: host.auth_method,
            key_id: host.key_id,
            os: host.os,
            group_id: host.group_id,
            tags: host.tags.clone(),
            notes: host.notes.clone(),
            favorite: false,
            connection: host.connection,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn hostname(&self) -> &str {
        &self.hostname
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn username(&self) -> &str {
        &self.username
    }

    pub fn auth_method(&self) -> AuthMethod {
        self.auth_method
    }

    pub fn key_id(&self) -> Option<KeyId> {
        self.key_id
    }

    pub fn os(&self) -> HostOs {
        self.os
    }

    pub fn group_id(&self) -> Option<GroupId> {
        self.group_id
    }

    pub fn tags(&self) -> &[String] {
        &self.tags
    }

    pub fn notes(&self) -> &str {
        &self.notes
    }

    pub fn favorite(&self) -> bool {
        self.favorite
    }

    pub fn connection(&self) -> ConnectionSettings {
        self.connection
    }
}

impl HostDraft {
    /// Validates every field and returns all errors at once, in field order.
    pub fn validate(&self) -> Result<ValidatedHost, Vec<FieldError>> {
        let mut errors = Vec::new();

        let hostname = self.hostname.trim();
        match validate_hostname(hostname) {
            Ok(()) => {}
            Err(message) => errors.push(FieldError::new(HostField::Hostname, message)),
        }

        let name = self.name.trim();
        if name.chars().count() > MAX_NAME_CHARS {
            errors.push(FieldError::new(
                HostField::Name,
                format!("Use {MAX_NAME_CHARS} characters or fewer."),
            ));
        } else if name.chars().any(char::is_control) {
            errors.push(FieldError::new(
                HostField::Name,
                "Remove control characters.",
            ));
        }

        let port = match parse_port(&self.port) {
            Ok(port) => port,
            Err(message) => {
                errors.push(FieldError::new(HostField::Port, message));
                0
            }
        };

        let username = self.username.trim();
        if username.chars().count() > MAX_USERNAME_CHARS {
            errors.push(FieldError::new(
                HostField::Username,
                format!("Use {MAX_USERNAME_CHARS} characters or fewer."),
            ));
        } else if username
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '@')
        {
            errors.push(FieldError::new(
                HostField::Username,
                "Usernames can’t contain spaces or “@”.",
            ));
        }

        let tags = match parse_tags(&self.tags) {
            Ok(tags) => tags,
            Err(message) => {
                errors.push(FieldError::new(HostField::Tags, message));
                Vec::new()
            }
        };

        if self.notes.chars().count() > MAX_NOTES_CHARS {
            errors.push(FieldError::new(
                HostField::Notes,
                format!("Use {MAX_NOTES_CHARS} characters or fewer."),
            ));
        }

        if !ConnectionSettings::CONNECT_TIMEOUT_SECS.contains(&self.connect_timeout_secs) {
            let range = ConnectionSettings::CONNECT_TIMEOUT_SECS;
            errors.push(FieldError::new(
                HostField::ConnectTimeout,
                format!(
                    "Use a timeout from {} to {} seconds.",
                    range.start(),
                    range.end()
                ),
            ));
        }
        if !ConnectionSettings::KEEPALIVE_INTERVAL_SECS.contains(&self.keepalive_interval_secs) {
            errors.push(FieldError::new(
                HostField::KeepaliveInterval,
                format!(
                    "Use an interval of {} seconds or less (0 turns keepalives off).",
                    ConnectionSettings::KEEPALIVE_INTERVAL_SECS.end()
                ),
            ));
        }

        if !errors.is_empty() {
            return Err(errors);
        }

        Ok(ValidatedHost {
            name: if name.is_empty() {
                hostname.to_string()
            } else {
                name.to_string()
            },
            hostname: hostname.to_string(),
            port,
            username: username.to_string(),
            auth_method: self.auth_method,
            // A key reference only means something with key authentication.
            key_id: self
                .key_id
                .filter(|_| self.auth_method == AuthMethod::PublicKey),
            os: self.os,
            group_id: self.group_id,
            tags,
            notes: self.notes.trim_end().to_string(),
            favorite: self.favorite,
            connection: ConnectionSettings {
                connect_timeout_secs: self.connect_timeout_secs,
                keepalive_interval_secs: self.keepalive_interval_secs,
                forward_agent: self.forward_agent,
            },
        })
    }
}

pub(crate) fn validate_hostname(hostname: &str) -> Result<(), String> {
    if hostname.is_empty() {
        return Err("Enter a hostname or IP address.".into());
    }
    // Accept a bracketed IPv6 literal as typed in many tools, but store it bare.
    let bare = hostname
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(hostname);
    if bare.parse::<IpAddr>().is_ok() {
        return if bare == hostname {
            Ok(())
        } else {
            Err("Enter the IPv6 address without brackets.".into())
        };
    }
    if hostname.chars().count() > MAX_HOSTNAME_CHARS {
        return Err(format!("Use {MAX_HOSTNAME_CHARS} characters or fewer."));
    }
    if hostname.contains(':') {
        return Err("Enter the port in the Port field.".into());
    }
    if hostname.contains('@') {
        return Err("Enter the user in the Username field.".into());
    }
    let labels_valid = hostname.trim_end_matches('.').split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            // Underscores are not valid DNS, but appear in internal names and SSH aliases.
            && label
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    });
    if labels_valid {
        Ok(())
    } else {
        Err("Use letters, digits, hyphens and dots only.".into())
    }
}

fn parse_port(input: &str) -> Result<u16, String> {
    let input = input.trim();
    if input.is_empty() {
        return Ok(22);
    }
    match input.parse::<u32>() {
        Ok(port @ 1..=65535) => Ok(port as u16),
        _ => Err("Enter a port from 1 to 65535.".into()),
    }
}

/// Parses comma-separated tags: trimmed, empty ones dropped, duplicates
/// (ignoring ASCII case) removed keeping the first spelling. The error is
/// phrased for display next to the tags field. Shared with snippets.
pub fn parse_tags(input: &str) -> Result<Vec<String>, String> {
    let mut tags: Vec<String> = Vec::new();
    for tag in input
        .split(',')
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
    {
        if tag.chars().count() > MAX_TAG_CHARS {
            return Err(format!(
                "Keep each tag to {MAX_TAG_CHARS} characters or fewer."
            ));
        }
        if tag.chars().any(char::is_control) {
            return Err("Remove control characters from tags.".into());
        }
        if !tags
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(tag))
        {
            tags.push(tag.to_string());
        }
    }
    if tags.len() > MAX_TAGS {
        return Err(format!("Use {MAX_TAGS} tags or fewer."));
    }
    Ok(tags)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(hostname: &str) -> HostDraft {
        HostDraft {
            hostname: hostname.into(),
            ..HostDraft::default()
        }
    }

    fn fields(errors: &[FieldError]) -> Vec<HostField> {
        errors.iter().map(|error| error.field).collect()
    }

    #[test]
    fn minimal_draft_defaults_name_and_port() {
        let host = draft("  example.com ").validate().unwrap();
        assert_eq!(host.name, "example.com");
        assert_eq!(host.hostname, "example.com");
        assert_eq!(host.port, 22);
        assert!(host.tags.is_empty());
    }

    #[test]
    fn accepts_ip_addresses_and_internal_names() {
        for hostname in [
            "10.0.0.5",
            "::1",
            "fe80::1",
            "db_primary.internal",
            "host-1.",
        ] {
            assert!(draft(hostname).validate().is_ok(), "{hostname}");
        }
    }

    #[test]
    fn rejects_invalid_hostnames() {
        for hostname in [
            "",
            "   ",
            "user@example.com",
            "example.com:22",
            "-bad.example.com",
            "bad..example",
            "has space",
            "[::1]",
        ] {
            let errors = draft(hostname).validate().unwrap_err();
            assert_eq!(fields(&errors), vec![HostField::Hostname], "{hostname:?}");
        }
    }

    #[test]
    fn port_must_be_in_range() {
        for port in ["0", "65536", "-1", "ssh", "22.5"] {
            let mut input = draft("example.com");
            input.port = port.into();
            let errors = input.validate().unwrap_err();
            assert_eq!(fields(&errors), vec![HostField::Port], "{port}");
        }
        let mut input = draft("example.com");
        input.port = " 2222 ".into();
        assert_eq!(input.validate().unwrap().port, 2222);
    }

    #[test]
    fn username_rejects_whitespace_and_at() {
        for username in ["two words", "a@b"] {
            let mut input = draft("example.com");
            input.username = username.into();
            assert_eq!(
                fields(&input.validate().unwrap_err()),
                vec![HostField::Username]
            );
        }
    }

    #[test]
    fn tags_are_trimmed_and_deduplicated_case_insensitively() {
        let mut input = draft("example.com");
        input.tags = " prod, web ,, Prod,db ".into();
        assert_eq!(input.validate().unwrap().tags, vec!["prod", "web", "db"]);
    }

    #[test]
    fn reports_every_invalid_field() {
        let input = HostDraft {
            hostname: String::new(),
            port: "99999".into(),
            username: "a b".into(),
            ..HostDraft::default()
        };
        assert_eq!(
            fields(&input.validate().unwrap_err()),
            vec![HostField::Hostname, HostField::Port, HostField::Username]
        );
    }

    #[test]
    fn timeouts_are_bounded_and_kept() {
        let mut input = draft("example.com");
        input.connect_timeout_secs = 0;
        input.keepalive_interval_secs = 3601;
        assert_eq!(
            fields(&input.validate().unwrap_err()),
            vec![HostField::ConnectTimeout, HostField::KeepaliveInterval]
        );
        input.connect_timeout_secs = 600;
        input.keepalive_interval_secs = 0;
        let host = input.validate().unwrap();
        assert_eq!(host.connection.connect_timeout_secs, 600);
        assert_eq!(host.connection.keepalive_interval_secs, 0);
        assert_eq!(
            draft("example.com").validate().unwrap().connection,
            ConnectionSettings::default()
        );
    }

    #[test]
    fn a_copy_is_named_within_the_limit_and_not_a_favorite() {
        let mut input = draft("example.com");
        input.name = "n".repeat(MAX_NAME_CHARS);
        input.favorite = true;
        input.connect_timeout_secs = 45;
        let saved = input.validate().unwrap();
        let now = time::OffsetDateTime::UNIX_EPOCH;
        let host = Host {
            id: crate::HostId::new(),
            name: saved.name.clone(),
            hostname: saved.hostname.clone(),
            port: saved.port,
            username: saved.username.clone(),
            auth_method: saved.auth_method,
            key_id: saved.key_id,
            password_saved: true,
            os: saved.os,
            group_id: saved.group_id,
            tags: saved.tags.clone(),
            notes: saved.notes.clone(),
            favorite: saved.favorite,
            connection: saved.connection,
            created_at: now,
            updated_at: now,
            last_connected_at: None,
        };
        let copy = ValidatedHost::copy_of(&host);
        assert_eq!(copy.name.chars().count(), MAX_NAME_CHARS);
        assert_eq!(copy.name, "n".repeat(MAX_NAME_CHARS));
        assert!(!copy.favorite);
        assert_eq!(copy.connection.connect_timeout_secs, 45);
        // An edit form starts from what's saved, timeouts included.
        let mut edit = HostDraft::from(&host);
        edit.name = "renamed".into();
        assert_eq!(edit.validate().unwrap().connection, host.connection);
    }

    #[test]
    fn key_reference_is_dropped_unless_key_auth() {
        let key = termon_keys::KeyId::new();
        let mut input = draft("example.com");
        input.key_id = Some(key);
        input.auth_method = AuthMethod::Password;
        assert_eq!(input.validate().unwrap().key_id, None);
        input.auth_method = AuthMethod::PublicKey;
        assert_eq!(input.validate().unwrap().key_id, Some(key));
    }
}
