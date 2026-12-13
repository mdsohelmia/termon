//! `{{name}}` and `{{name:default}}` in a snippet's body.
//!
//! Names are `[A-Za-z_][A-Za-z0-9_-]{0,31}`; spaces around the name and the
//! default are ignored (`{{ host }}`, `{{ port : 22 }}`). The same name used twice is
//! asked for once. Text between `{{` and `}}` that isn't a valid placeholder
//! is refused when saving, so a filled body never has surprises left in it.
//!
//! Go templates (`docker ps --format '{{.Names}}'`, `kubectl -o
//! go-template`) are typed as they are: `{{` followed by `.` is never a
//! placeholder, and `\{{` is a literal `{{` for any other template
//! (`\{{range .items}}`); the backslash isn't typed.

use thiserror::Error;

pub(crate) const MAX_PLACEHOLDERS: usize = 16;
const MAX_NAME_CHARS: usize = 32;
const MAX_DEFAULT_CHARS: usize = 256;
const MAX_VALUE_CHARS: usize = 1024;

/// One value a snippet asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placeholder {
    pub name: String,
    /// What the field starts with; the first default given wins.
    pub default: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum FillError {
    #[error("No value for {0}.")]
    Missing(String),
    /// Newlines or escape sequences would run or alter the command.
    #[error("{0} can't contain line breaks or control characters.")]
    Control(String),
    #[error("{0} is too long.")]
    TooLong(String),
}

/// A piece of the body: plain text or a placeholder.
enum Part<'a> {
    Text(&'a str),
    Slot { name: &'a str, default: &'a str },
}

/// Splits `body` into parts; `Err` names the first malformed `{{…}}`.
fn parse(body: &str) -> Result<Vec<Part<'_>>, String> {
    let mut parts = Vec::new();
    let mut rest = body;
    while let Some(start) = rest.find("{{") {
        // `\{{`: a literal `{{`, without the backslash.
        if rest[..start].ends_with('\\') {
            parts.push(Part::Text(&rest[..start - 1]));
            parts.push(Part::Text("{{"));
            rest = &rest[start + 2..];
            continue;
        }
        parts.push(Part::Text(&rest[..start]));
        let after = &rest[start + 2..];
        // `{{.Names}}`, `{{ .Status }}`: a Go template, typed as it is.
        if after.trim_start().starts_with('.') {
            let end = after.find("}}").map_or(after.len(), |end| end + 2);
            parts.push(Part::Text(&rest[start..start + 2 + end]));
            rest = &after[end..];
            continue;
        }
        let Some(end) = after.find("}}") else {
            return Err("Close each {{placeholder}} with }}.".into());
        };
        let inner = &after[..end];
        let (name, default) = inner.split_once(':').unwrap_or((inner, ""));
        let (name, default) = (name.trim(), default.trim());
        if !valid_name(name) {
            return Err(format!(
                "\"{{{{{inner}}}}}\" isn't a placeholder: use letters, digits, _ or -, starting with a letter."
            ));
        }
        if default.chars().count() > MAX_DEFAULT_CHARS
            || default.chars().any(char::is_control)
            || default.contains("{{")
        {
            return Err(format!(
                "The default for {name} is too long or not plain text."
            ));
        }
        parts.push(Part::Slot { name, default });
        rest = &after[end + 2..];
    }
    parts.push(Part::Text(rest));
    Ok(parts)
}

fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        && name.len() <= MAX_NAME_CHARS
}

/// What's wrong with `body`'s placeholders, said for the form; `None` when
/// they're fine. The same check runs when saving.
pub fn problem(body: &str) -> Option<String> {
    check(body).err()
}

/// Whether `body`'s placeholders are well formed; the message is for the form.
pub(crate) fn check(body: &str) -> Result<(), String> {
    parse(body)?;
    if placeholders(body).len() > MAX_PLACEHOLDERS {
        return Err(format!("Use {MAX_PLACEHOLDERS} placeholders or fewer."));
    }
    Ok(())
}

/// The values `body` asks for, in order of first use. Empty when the body
/// has none (or is malformed, which saved snippets never are).
pub fn placeholders(body: &str) -> Vec<Placeholder> {
    let mut found: Vec<Placeholder> = Vec::new();
    for part in parse(body).unwrap_or_default() {
        if let Part::Slot { name, default } = part
            && !found.iter().any(|p| p.name == name)
        {
            found.push(Placeholder {
                name: name.to_owned(),
                default: default.to_owned(),
            });
        }
    }
    found
}

/// `body` with each placeholder replaced by `value(name)`. Values are typed
/// at a shell prompt, so line breaks and control characters are refused:
/// they'd run the command early or send escape sequences.
pub fn fill(body: &str, value: impl Fn(&str) -> Option<String>) -> Result<String, FillError> {
    let Ok(parts) = parse(body) else {
        return Ok(body.to_owned());
    };
    let mut out = String::with_capacity(body.len());
    for part in parts {
        match part {
            Part::Text(text) => out.push_str(text),
            Part::Slot { name, .. } => {
                let value = value(name).ok_or_else(|| FillError::Missing(name.to_owned()))?;
                if value.chars().any(char::is_control) {
                    return Err(FillError::Control(name.to_owned()));
                }
                if value.chars().count() > MAX_VALUE_CHARS {
                    return Err(FillError::TooLong(name.to_owned()));
                }
                out.push_str(&value);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_are_found_once_with_their_first_default() {
        assert!(check("grep {{two words}}").is_err(), "spaces inside a name");
        let body = "tail -n {{lines:50}} {{path}} && echo {{lines}}";
        assert_eq!(
            placeholders(body),
            [
                Placeholder {
                    name: "lines".into(),
                    default: "50".into()
                },
                Placeholder {
                    name: "path".into(),
                    default: String::new()
                },
            ]
        );
        assert!(placeholders("ls -la").is_empty());
        assert!(check("echo {{unclosed").is_err());
        assert!(check("echo {{1abc}}").is_err());
        assert!(check("echo '}}' {{ok_name-2:a b}}").is_ok());
    }

    #[test]
    fn spaces_around_names_and_defaults_are_allowed() {
        let body = "ssh {{ user : root }}@{{ host }} -p {{port: 22}}";
        assert_eq!(check(body), Ok(()));
        assert_eq!(
            placeholders(body),
            [
                Placeholder {
                    name: "user".into(),
                    default: "root".into()
                },
                Placeholder {
                    name: "host".into(),
                    default: String::new()
                },
                Placeholder {
                    name: "port".into(),
                    default: "22".into()
                },
            ]
        );
        let filled = fill(body, |name| Some(format!("<{name}>"))).unwrap();
        assert_eq!(filled, "ssh <user>@<host> -p <port>");
    }

    #[test]
    fn problems_are_named_for_the_form() {
        assert_eq!(problem("tail -n {{lines:100}} {{ path }}"), None);
        assert_eq!(problem("ls"), None);
        assert_eq!(
            problem("echo {{unclosed").as_deref(),
            Some("Close each {{placeholder}} with }}.")
        );
        assert!(problem("echo {{1abc}}").is_some());
    }

    #[test]
    fn go_templates_are_typed_as_they_are() {
        let body = "docker ps --format 'table {{.Names}}\t{{ .Status }}' -f name={{name}}";
        assert_eq!(
            placeholders(body),
            [Placeholder {
                name: "name".into(),
                default: String::new()
            }]
        );
        assert_eq!(
            fill(body, |_| Some("web".into())).unwrap(),
            "docker ps --format 'table {{.Names}}\t{{ .Status }}' -f name=web"
        );
        // Any other template: `\{{`, typed without the backslash.
        let body =
            r"kubectl get pods -o go-template='\{{range .items}}\{{.metadata.name}} \{{end}}'";
        assert!(check(body).is_ok());
        assert!(placeholders(body).is_empty());
        assert_eq!(
            fill(body, |_| None).unwrap(),
            "kubectl get pods -o go-template='{{range .items}}{{.metadata.name}} {{end}}'"
        );
    }

    #[test]
    fn filling_replaces_every_use_and_refuses_unsafe_values() {
        let body = "tail -n {{lines:50}} {{path}} && echo {{lines}}";
        let filled = fill(body, |name| {
            Some(match name {
                "lines" => "20".into(),
                _ => "/var/log/{{x}}".into(),
            })
        })
        .unwrap();
        assert_eq!(filled, "tail -n 20 /var/log/{{x}} && echo 20");

        assert_eq!(
            fill(body, |_| Some("1\nreboot".into())),
            Err(FillError::Control("lines".into()))
        );
        assert_eq!(
            fill(body, |_| Some("\x1b[201~".into())),
            Err(FillError::Control("lines".into()))
        );
        assert_eq!(
            fill(body, |n| (n == "lines").then(|| "1".into())),
            Err(FillError::Missing("path".into()))
        );
        assert_eq!(fill("uptime", |_| None).unwrap(), "uptime");
    }
}
