//! A getopt-style reader for allow-listed options: every flag must be on the
//! tool's list, and the list says which flags take a value, so a value is
//! never mistaken for a verb or a file (and the other way round).

/// The options one tool accepts. Case matters: `-o` and `-O` differ.
#[derive(Debug, Clone, Copy)]
pub(super) struct Spec {
    /// Short flags that take no value.
    pub short: &'static str,
    /// Short flags that take a value: the rest of the cluster, or the next word.
    pub short_value: &'static str,
    /// Short flags whose value may only be attached (`-b-1`).
    pub short_optional: &'static str,
    /// Long flags that take no value.
    pub long: &'static [&'static str],
    /// Long flags that take a value: `--x=V` or `--x V`.
    pub long_value: &'static [&'static str],
    /// Long flags whose value may only follow `=`.
    pub long_optional: &'static [&'static str],
    /// `-20` reads as `-n 20` (head, tail, grep context).
    pub digits: bool,
}

pub(super) const NONE: Spec = Spec {
    short: "",
    short_value: "",
    short_optional: "",
    long: &[],
    long_value: &[],
    long_optional: &[],
    digits: false,
};

/// A command line read against a [`Spec`].
#[derive(Debug, Default)]
pub(super) struct Parsed {
    /// `-x` or `--name`, with the value if it took one.
    pub flags: Vec<(String, Option<String>)>,
    /// Everything that isn't a flag, in order.
    pub args: Vec<String>,
}

impl Parsed {
    pub fn has(&self, names: &[&str]) -> bool {
        self.flags.iter().any(|(f, _)| names.contains(&f.as_str()))
    }

    /// The values given to any of `names`.
    pub fn values<'a>(&'a self, names: &'a [&str]) -> impl Iterator<Item = &'a str> + 'a {
        self.flags
            .iter()
            .filter(|(f, _)| names.contains(&f.as_str()))
            .filter_map(|(_, v)| v.as_deref())
    }
}

/// Read `words` (the arguments, without the command name). Options and
/// arguments may mix, as with GNU getopt; `--` ends the options.
pub(super) fn parse(spec: &Spec, words: &[String]) -> Result<Parsed, String> {
    let mut out = Parsed::default();
    let mut rest = words.iter();
    let mut ended = false;
    while let Some(word) = rest.next() {
        if ended || word == "-" || !word.starts_with('-') {
            out.args.push(word.clone());
            continue;
        }
        if word == "--" {
            ended = true;
            continue;
        }
        if let Some(long) = word.strip_prefix("--") {
            let (name, inline) = match long.split_once('=') {
                Some((n, v)) => (n, Some(v.to_owned())),
                None => (long, None),
            };
            let value = if spec.long_value.contains(&name) {
                match inline {
                    Some(v) => Some(v),
                    None => Some(
                        rest.next()
                            .ok_or_else(|| format!("`--{name}` needs a value."))?
                            .clone(),
                    ),
                }
            } else if spec.long_optional.contains(&name) {
                inline
            } else if spec.long.contains(&name) && inline.is_none() {
                None
            } else {
                return Err(format!("`--{name}` isn’t allowed here."));
            };
            out.flags.push((format!("--{name}"), value));
            continue;
        }
        let cluster = &word[1..];
        if spec.digits && cluster.chars().all(|c| c.is_ascii_digit()) {
            out.flags.push(("-n".into(), Some(cluster.to_owned())));
            continue;
        }
        for (at, c) in cluster.char_indices() {
            let after = &cluster[at + c.len_utf8()..];
            if spec.short.contains(c) {
                out.flags.push((format!("-{c}"), None));
            } else if spec.short_value.contains(c) {
                let value = if after.is_empty() {
                    rest.next()
                        .ok_or_else(|| format!("`-{c}` needs a value."))?
                        .clone()
                } else {
                    after.to_owned()
                };
                out.flags.push((format!("-{c}"), Some(value)));
                break;
            } else if spec.short_optional.contains(c) {
                let value = (!after.is_empty()).then(|| after.to_owned());
                out.flags.push((format!("-{c}"), value));
                break;
            } else {
                return Err(format!("`-{c}` isn’t allowed here."));
            }
        }
    }
    Ok(out)
}

/// Skip a wrapper's own options (it stops at its first argument, as with
/// `+` in a getopt string) and return what follows. A long option takes a
/// value if any of `long_value` starts with it, since getopt accepts
/// unambiguous prefixes.
pub(super) fn skip_options<'a>(
    words: &'a [String],
    short_value: &str,
    long_value: &[&str],
) -> &'a [String] {
    let mut i = 0;
    while let Some(word) = words.get(i) {
        if word == "--" {
            return &words[i + 1..];
        }
        if word == "-" || !word.starts_with('-') {
            break;
        }
        i += 1;
        if let Some(long) = word.strip_prefix("--") {
            if !long.contains('=')
                && !long.is_empty()
                && long_value.iter().any(|l| l.starts_with(long))
            {
                i += 1;
            }
            continue;
        }
        let cluster = &word[1..];
        for (at, c) in cluster.char_indices() {
            if short_value.contains(c) {
                if cluster[at + c.len_utf8()..].is_empty() {
                    i += 1;
                }
                break;
            }
        }
    }
    words.get(i..).unwrap_or(&[])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(s: &str) -> Vec<String> {
        s.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn values_are_read_with_their_flags() {
        let spec = Spec {
            short: "ab",
            short_value: "n",
            long: &["all"],
            long_value: &["lines"],
            ..NONE
        };
        let p = parse(&spec, &w("-ab -n5 x --lines 3 -an 7 -- -z")).unwrap();
        assert_eq!(p.args, ["x", "-z"]);
        assert_eq!(
            p.values(&["-n", "--lines"]).collect::<Vec<_>>(),
            ["5", "3", "7"]
        );
        assert!(parse(&spec, &w("-c")).is_err());
        assert!(parse(&spec, &w("--al")).is_err());
        assert!(parse(&spec, &w("--all=1")).is_err());
        assert!(parse(&spec, &w("-n")).is_err());
    }

    #[test]
    fn wrappers_skip_their_values() {
        assert_eq!(skip_options(&w("-u root reboot"), "u", &[]), ["reboot"]);
        assert_eq!(skip_options(&w("-nu root reboot"), "u", &[]), ["reboot"]);
        assert_eq!(skip_options(&w("-uroot reboot"), "u", &[]), ["reboot"]);
        assert_eq!(
            skip_options(&w("--us root reboot"), "", &["user"]),
            ["reboot"]
        );
        assert_eq!(
            skip_options(&w("--user=root reboot"), "", &["user"]),
            ["reboot"]
        );
        assert_eq!(skip_options(&w("-- reboot"), "", &[]), ["reboot"]);
        assert!(skip_options(&w("-u"), "u", &[]).is_empty());
    }
}
