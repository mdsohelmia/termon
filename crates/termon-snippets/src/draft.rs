use termon_hosts::{GroupId, HostId};
use thiserror::Error;

use crate::placeholder;

pub(crate) const MAX_NAME_CHARS: usize = 128;
pub(crate) const MAX_BODY_BYTES: usize = 8192;
const MAX_TAG_CHARS: usize = 32;
const MAX_TAGS: usize = 16;
const MAX_TARGETS: usize = 256;

/// A field of the snippet form.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SnippetField {
    Name,
    Body,
    Tags,
    Scope,
}

/// A validation failure for one field, phrased for display next to it.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{message}")]
pub struct FieldError {
    pub field: SnippetField,
    pub message: String,
}

impl FieldError {
    fn new(field: SnippetField, message: impl Into<String>) -> Self {
        Self {
            field,
            message: message.into(),
        }
    }
}

/// What the form holds, unvalidated.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SnippetDraft {
    pub name: String,
    pub body: String,
    /// Comma-separated.
    pub tags: String,
    pub run_immediately: bool,
    pub hosts: Vec<HostId>,
    pub groups: Vec<GroupId>,
}

/// A draft that passed validation, normalized for saving.
#[derive(Debug, Clone, PartialEq)]
pub struct ValidatedSnippet {
    pub name: String,
    pub body: String,
    pub tags: Vec<String>,
    pub run_immediately: bool,
    pub hosts: Vec<HostId>,
    pub groups: Vec<GroupId>,
}

impl SnippetDraft {
    pub fn validate(&self) -> Result<ValidatedSnippet, Vec<FieldError>> {
        let mut errors = Vec::new();

        let name = self.name.trim();
        if name.is_empty() {
            errors.push(FieldError::new(
                SnippetField::Name,
                "Give the snippet a name.",
            ));
        } else if name.chars().count() > MAX_NAME_CHARS {
            errors.push(FieldError::new(
                SnippetField::Name,
                format!("Use {MAX_NAME_CHARS} characters or fewer."),
            ));
        } else if name.chars().any(char::is_control) {
            errors.push(FieldError::new(
                SnippetField::Name,
                "Remove control characters from the name.",
            ));
        }

        // Windows line endings become plain newlines; trailing blank lines go
        // (Return is "run immediately"'s job).
        let body = self.body.replace("\r\n", "\n");
        let body = body.trim_end_matches(['\n', ' ', '\t']).to_owned();
        if body.trim().is_empty() {
            errors.push(FieldError::new(SnippetField::Body, "Enter a command."));
        } else if body.len() > MAX_BODY_BYTES {
            errors.push(FieldError::new(
                SnippetField::Body,
                format!("Keep the command under {} KB.", MAX_BODY_BYTES / 1024),
            ));
        } else if body
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\t')
        {
            // Escape sequences could end a bracketed paste and run text early.
            errors.push(FieldError::new(
                SnippetField::Body,
                "Remove control characters (like Escape) from the command.",
            ));
        } else if let Err(message) = placeholder::check(&body) {
            errors.push(FieldError::new(SnippetField::Body, message));
        }

        let tags = match parse_tags(&self.tags) {
            Ok(tags) => tags,
            Err(message) => {
                errors.push(FieldError::new(SnippetField::Tags, message));
                Vec::new()
            }
        };

        let mut hosts = self.hosts.clone();
        hosts.sort();
        hosts.dedup();
        let mut groups = self.groups.clone();
        groups.sort();
        groups.dedup();
        if hosts.len() + groups.len() > MAX_TARGETS {
            errors.push(FieldError::new(
                SnippetField::Scope,
                format!("Pick {MAX_TARGETS} hosts and groups or fewer."),
            ));
        }

        if !errors.is_empty() {
            return Err(errors);
        }
        Ok(ValidatedSnippet {
            name: name.to_owned(),
            body,
            tags,
            run_immediately: self.run_immediately,
            hosts,
            groups,
        })
    }
}

fn parse_tags(input: &str) -> Result<Vec<String>, String> {
    let mut tags: Vec<String> = Vec::new();
    for tag in input.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        if tag.chars().count() > MAX_TAG_CHARS {
            return Err(format!(
                "Keep each tag to {MAX_TAG_CHARS} characters or fewer."
            ));
        }
        if tag.chars().any(char::is_control) {
            return Err("Remove control characters from tags.".into());
        }
        if !tags.iter().any(|t| t.eq_ignore_ascii_case(tag)) {
            tags.push(tag.to_owned());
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

    fn draft(name: &str, body: &str) -> SnippetDraft {
        SnippetDraft {
            name: name.into(),
            body: body.into(),
            ..SnippetDraft::default()
        }
    }

    fn fields(draft: &SnippetDraft) -> Vec<SnippetField> {
        draft
            .validate()
            .unwrap_err()
            .into_iter()
            .map(|e| e.field)
            .collect()
    }

    #[test]
    fn a_good_draft_is_normalized() {
        let mut input = draft("  Tail log ", "tail -f {{path:/var/log/syslog}}\r\n\n");
        input.tags = " logs, Logs ,ops".into();
        let host = HostId::new();
        input.hosts = vec![host, host];
        let snippet = input.validate().unwrap();
        assert_eq!(snippet.name, "Tail log");
        assert_eq!(snippet.body, "tail -f {{path:/var/log/syslog}}");
        assert_eq!(snippet.tags, ["logs", "ops"]);
        assert_eq!(snippet.hosts, [host]);
    }

    #[test]
    fn bad_drafts_say_which_field() {
        assert_eq!(fields(&draft("", "ls")), [SnippetField::Name]);
        assert_eq!(fields(&draft("x", " \n ")), [SnippetField::Body]);
        assert_eq!(
            fields(&draft("x", "echo \x1b[201~rm")),
            [SnippetField::Body]
        );
        assert_eq!(fields(&draft("x", "a\0b")), [SnippetField::Body]);
        assert_eq!(fields(&draft("x", &"y".repeat(9000))), [SnippetField::Body]);
        assert_eq!(
            fields(&draft("x", "echo {{bad name}}")),
            [SnippetField::Body]
        );
        let mut tags = draft("x", "ls");
        tags.tags = "a".repeat(40);
        assert_eq!(fields(&tags), [SnippetField::Tags]);
        // Multi-line scripts and tabs are fine.
        assert!(draft("x", "cd /tmp\n\tls -la").validate().is_ok());
    }
}
