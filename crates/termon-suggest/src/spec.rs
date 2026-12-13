//! Completion specs: what a command accepts, declared as data.
//!
//! Built-in specs are JSON files in `specs/`; users add their own in the
//! same format (see `docs/COMPLETION.md`). A spec only *describes* a
//! command — its subcommands, options and arguments, and where an
//! argument's values come from (fixed suggestions, files, or one of the
//! allow-listed [`RemoteQuery`]s). Nothing in a spec is ever run.
//!
//! ```json
//! { "name": "git", "description": "Version control",
//!   "options": [{ "name": ["-C"], "args": { "template": "folders" }, "persistent": true }],
//!   "subcommands": [
//!     { "name": ["checkout", "co"], "args": { "generators": ["git-branches"], "template": "files" } }
//!   ] }
//! ```

use std::collections::HashMap;
use std::sync::Arc;

use serde::{Deserialize, Deserializer};

use crate::remote::RemoteQuery;

/// A command, or one of its subcommands.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spec {
    #[serde(deserialize_with = "one_or_many")]
    pub name: Vec<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub subcommands: Vec<Spec>,
    #[serde(default)]
    pub options: Vec<Opt>,
    /// Positional arguments. Absent: anything, completed as file paths,
    /// as shells do. `[]`: none.
    #[serde(default, deserialize_with = "some_one_or_many")]
    pub args: Option<Vec<Arg>>,
}

/// An option (`-v`, `--force`, `--color=WHEN`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Opt {
    #[serde(deserialize_with = "one_or_many")]
    pub name: Vec<String>,
    #[serde(default)]
    pub description: Option<String>,
    /// The option's own argument(s), as the next word or after `=`.
    #[serde(default, deserialize_with = "one_or_many")]
    pub args: Vec<Arg>,
    /// Also valid after subcommands.
    #[serde(default)]
    pub persistent: bool,
    /// May be given more than once (`-v -v`).
    #[serde(default)]
    pub repeatable: bool,
    /// Options this one can't be used with (`--gzip` and `--bzip2`): once
    /// either is on the line, the other isn't offered.
    #[serde(default, rename = "exclusiveOn")]
    pub exclusive_on: Vec<String>,
}

/// An argument and where its values come from.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Arg {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub suggestions: Vec<Suggestion>,
    #[serde(default)]
    pub template: Option<Template>,
    #[serde(default)]
    pub generators: Vec<RemoteQuery>,
    /// Takes every remaining word.
    #[serde(default)]
    pub variadic: bool,
    #[serde(default)]
    pub optional: bool,
    /// The remaining words are a command of their own (`sudo`, `watch`).
    #[serde(default)]
    pub command: bool,
}

/// Paths as values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Template {
    Files,
    Folders,
}

/// A fixed value, with an optional description.
#[derive(Debug, Clone)]
pub struct Suggestion {
    pub name: String,
    pub description: Option<String>,
}

impl<'de> Deserialize<'de> for Suggestion {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Form {
            Plain(String),
            Full {
                name: String,
                #[serde(default)]
                description: Option<String>,
            },
        }
        Ok(match Form::deserialize(d)? {
            Form::Plain(name) => Self {
                name,
                description: None,
            },
            Form::Full { name, description } => Self { name, description },
        })
    }
}

/// A list, or a single item. `Many` is tried first: serde would read `[]`
/// as a struct whose fields all have defaults.
#[derive(Deserialize)]
#[serde(untagged)]
enum OneOrMany<T> {
    Many(Vec<T>),
    One(T),
}

fn one_or_many<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Vec<T>, D::Error> {
    Ok(match OneOrMany::deserialize(d)? {
        OneOrMany::One(one) => vec![one],
        OneOrMany::Many(many) => many,
    })
}

fn some_one_or_many<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<Vec<T>>, D::Error> {
    one_or_many(d).map(Some)
}

impl Spec {
    pub fn subcommand(&self, word: &str) -> Option<&Spec> {
        self.subcommands
            .iter()
            .find(|s| s.name.iter().any(|n| n == word))
    }
}

impl Opt {
    pub fn takes_value(&self) -> bool {
        !self.args.is_empty()
    }
}

/// Why a spec file was refused.
#[derive(Debug, thiserror::Error)]
pub enum SpecError {
    #[error("not a valid completion spec: {0}")]
    Invalid(#[from] serde_json::Error),
    #[error("the spec file is larger than {} KiB", MAX_FILE / 1024)]
    TooLarge,
    #[error("a spec needs a name of letters, digits, `.`, `_`, `-` or `+`")]
    BadName,
}

/// Largest spec file read.
pub const MAX_FILE: usize = 1024 * 1024;

/// The specs completion knows, by command name.
#[derive(Debug, Clone, Default)]
pub struct Specs {
    by_name: HashMap<String, Arc<Spec>>,
}

/// The built-in specs, embedded at build time.
const BUILT_IN: &[&str] = &[
    include_str!("../specs/apt.json"),
    include_str!("../specs/cargo.json"),
    include_str!("../specs/cd.json"),
    include_str!("../specs/docker.json"),
    include_str!("../specs/git.json"),
    include_str!("../specs/journalctl.json"),
    include_str!("../specs/kill.json"),
    include_str!("../specs/kubectl.json"),
    include_str!("../specs/npm.json"),
    include_str!("../specs/packages.json"),
    include_str!("../specs/ssh.json"),
    include_str!("../specs/systemctl.json"),
    include_str!("../specs/tmux.json"),
    include_str!("../specs/tools.json"),
    include_str!("../specs/wrappers.json"),
];

impl Specs {
    /// Termon's own specs.
    pub fn built_in() -> Self {
        let mut specs = Self::default();
        for text in BUILT_IN {
            specs
                .add_json(text)
                .expect("built-in specs are checked by the tests");
        }
        specs
    }

    /// Adds the spec (or array of specs) in `text`, replacing specs of the
    /// same name. Returns the commands it covers.
    pub fn add_json(&mut self, text: &str) -> Result<Vec<String>, SpecError> {
        if text.len() > MAX_FILE {
            return Err(SpecError::TooLarge);
        }
        let specs = match serde_json::from_str::<OneOrMany<Spec>>(text)? {
            OneOrMany::One(one) => vec![one],
            OneOrMany::Many(many) => many,
        };
        let valid_name = |name: &String| {
            !name.is_empty()
                && name.len() <= 64
                && name
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-' | '+'))
        };
        if specs
            .iter()
            .any(|s| s.name.is_empty() || !s.name.iter().all(valid_name))
        {
            return Err(SpecError::BadName);
        }
        let mut names = Vec::new();
        for spec in specs {
            let spec = Arc::new(spec);
            for name in &spec.name {
                self.by_name.insert(name.clone(), spec.clone());
                names.push(name.clone());
            }
        }
        Ok(names)
    }

    /// The spec for a program, by its name or path (`/usr/bin/git`).
    pub fn get(&self, program: &str) -> Option<&Spec> {
        let name = program.rsplit('/').next().unwrap_or(program);
        self.by_name.get(name).map(Arc::as_ref)
    }

    /// Every command with a spec, and its description.
    pub fn commands(&self) -> impl Iterator<Item = (&str, Option<&str>)> {
        self.by_name
            .iter()
            .map(|(name, spec)| (name.as_str(), spec.description.as_deref()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_built_in_spec_loads() {
        let mut specs = Specs::default();
        for (i, text) in BUILT_IN.iter().enumerate() {
            if let Err(err) = specs.add_json(text) {
                panic!("built-in spec #{i}: {err}");
            }
        }
        for name in [
            "git",
            "docker",
            "ssh",
            "scp",
            "cargo",
            "systemctl",
            "sudo",
            "kill",
            "cd",
        ] {
            assert!(specs.get(name).is_some(), "{name}");
        }
        assert!(specs.get("/usr/bin/git").is_some());
    }

    #[test]
    fn custom_specs_override_and_bad_ones_are_refused() {
        let mut specs = Specs::built_in();
        let names = specs
            .add_json(r#"[{"name": "deploy", "args": {"suggestions": ["staging", {"name": "prod", "description": "careful"}]}}, {"name": ["git"], "subcommands": []}]"#)
            .unwrap();
        assert_eq!(names, ["deploy", "git"]);
        assert!(specs.get("git").unwrap().subcommands.is_empty());
        let arg = &specs.get("deploy").unwrap().args.as_ref().unwrap()[0];
        assert_eq!(arg.suggestions[1].description.as_deref(), Some("careful"));

        assert!(matches!(specs.add_json("{}"), Err(SpecError::Invalid(_))));
        assert!(matches!(
            specs.add_json(r#"{"name": "x", "run": "rm -rf /"}"#),
            Err(SpecError::Invalid(_))
        ));
        assert!(matches!(
            specs.add_json(r#"{"name": "x", "args": {"generators": ["shell"]}}"#),
            Err(SpecError::Invalid(_))
        ));
        assert!(matches!(
            specs.add_json(r#"{"name": "a b"}"#),
            Err(SpecError::BadName)
        ));
    }
}
