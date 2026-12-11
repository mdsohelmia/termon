use std::net::IpAddr;

use thiserror::Error;

use termon_keys::KeyId;

use crate::model::{AuthMethod, ConnectionSettings, GroupId, HostOs};

/// Maximum lengths, enforced on user input before persistence.
const MAX_NAME_CHARS: usize = 128;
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
#[derive(Debug, Clone, Default, PartialEq, Eq)]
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
}

/// Host fields that passed validation and are normalized for storage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedHost {
    pub name: String,
    pub hostname: String,
    pub port: u16,
    pub username: String,
    pub auth_method: AuthMethod,
    pub key_id: Option<KeyId>,
    pub os: HostOs,
    pub group_id: Option<GroupId>,
    pub tags: Vec<String>,
    pub notes: String,
    pub favorite: bool,
    pub connection: ConnectionSettings,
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
                forward_agent: self.forward_agent,
                ..ConnectionSettings::default()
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

fn parse_tags(input: &str) -> Result<Vec<String>, String> {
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
