//! Which hosts a target names, and what the agent may do on each.

use std::collections::BTreeMap;

/// How much the agent may do on a host, from least to most.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    /// Not in any fleet scope.
    Off,
    /// Read-only checks and file reads only.
    ReadOnly,
    /// Anything else asks the user first.
    Ask,
    /// Runs without asking, inside the fleet's limits.
    Autonomous,
}

/// What a fleet tool is pointed at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    All,
    /// A tag, lower-cased.
    Tag(String),
    /// A host's name (any case) or id.
    Host(String),
    Any(Vec<Target>),
}

impl Target {
    /// `all`, `tag:NAME`, `host:NAME`, a bare host name, or several of these
    /// separated by commas.
    pub fn parse(text: &str) -> Result<Target, String> {
        let parts: Vec<&str> = text.split(',').map(str::trim).collect();
        if parts.iter().any(|p| p.is_empty()) {
            return Err(format!(
                "“{}” isn’t a target: use all, tag:NAME, or a host name.",
                text.trim()
            ));
        }
        let mut targets = parts
            .into_iter()
            .map(|part| {
                let lower = part.to_lowercase();
                if lower == "all" {
                    Ok(Target::All)
                } else if let Some(tag) = lower.strip_prefix("tag:") {
                    match tag.trim() {
                        "" => Err(format!("“{part}” names no tag.")),
                        tag => Ok(Target::Tag(tag.to_owned())),
                    }
                } else if let Some(name) = part
                    .get(.."host:".len())
                    .filter(|prefix| prefix.eq_ignore_ascii_case("host:"))
                    .map(|prefix| &part[prefix.len()..])
                {
                    match name.trim() {
                        "" => Err(format!("“{part}” names no host.")),
                        name => Ok(Target::Host(name.to_owned())),
                    }
                } else {
                    Ok(Target::Host(part.to_owned()))
                }
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(match targets.len() {
            1 => targets.remove(0),
            _ => Target::Any(targets),
        })
    }

    fn matches(&self, host: &HostInfo) -> bool {
        match self {
            Target::All => true,
            Target::Tag(tag) => host.tags.iter().any(|t| t.to_lowercase() == *tag),
            Target::Host(name) => {
                host.id == *name || host.name.to_lowercase() == name.to_lowercase()
            }
            Target::Any(targets) => targets.iter().any(|t| t.matches(host)),
        }
    }
}

/// What resolving needs to know about a saved host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostInfo {
    pub id: String,
    pub name: String,
    pub tags: Vec<String>,
}

/// The user's autonomy settings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Levels {
    /// By host id.
    pub hosts: BTreeMap<String, Level>,
    /// By lower-cased tag.
    pub tags: BTreeMap<String, Level>,
}

impl Levels {
    /// The host's own level; else the strictest of its tags'; else `Ask`.
    pub fn level(&self, host: &HostInfo) -> Level {
        if let Some(level) = self.hosts.get(&host.id) {
            return *level;
        }
        host.tags
            .iter()
            .filter_map(|tag| self.tags.get(&tag.to_lowercase()))
            .min()
            .copied()
            .unwrap_or(Level::Ask)
    }
}

/// The hosts `target` names, in `hosts` order, each once, with its level.
/// Hosts at [`Level::Off`] are left out.
pub fn resolve<'a>(
    target: &Target,
    hosts: &'a [HostInfo],
    levels: &Levels,
) -> Vec<(&'a HostInfo, Level)> {
    hosts
        .iter()
        .filter(|host| target.matches(host))
        .map(|host| (host, levels.level(host)))
        .filter(|(_, level)| *level != Level::Off)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(id: &str, name: &str, tags: &[&str]) -> HostInfo {
        HostInfo {
            id: id.into(),
            name: name.into(),
            tags: tags.iter().map(|t| t.to_string()).collect(),
        }
    }

    fn fleet() -> Vec<HostInfo> {
        vec![
            host("1", "web-01", &["web", "prod"]),
            host("2", "web-02", &["web"]),
            host("3", "db-01", &["db", "prod"]),
        ]
    }

    #[test]
    fn targets_parse() {
        assert_eq!(Target::parse("all"), Ok(Target::All));
        assert_eq!(Target::parse(" tag:Web "), Ok(Target::Tag("web".into())));
        assert_eq!(
            Target::parse("host:web-01"),
            Ok(Target::Host("web-01".into()))
        );
        assert_eq!(Target::parse("web-01"), Ok(Target::Host("web-01".into())));
        assert_eq!(
            Target::parse("tag:db, web-02"),
            Ok(Target::Any(vec![
                Target::Tag("db".into()),
                Target::Host("web-02".into())
            ]))
        );
        assert!(Target::parse("").is_err());
        assert!(Target::parse("tag:").is_err());
        // Prefixes in any case.
        assert_eq!(
            Target::parse("HOST:web-01"),
            Ok(Target::Host("web-01".into()))
        );
        assert!(Target::parse("Host:").is_err());
    }

    #[test]
    fn host_names_match_in_any_case_beyond_ascii() {
        let hosts = vec![host("1", "Ünïcode-Box", &["Straße"])];
        let levels = Levels::default();
        let found = |t: &str| resolve(&Target::parse(t).unwrap(), &hosts, &levels).len();
        assert_eq!(found("ünïcode-box"), 1);
        assert_eq!(found("host:ÜNÏCODE-BOX"), 1);
        assert_eq!(
            found("tag:STRASSE"),
            0,
            "folding is lower-casing, not full folding"
        );
        assert_eq!(found("tag:straße"), 1);
    }

    #[test]
    fn a_hosts_own_level_beats_its_tags_and_the_strictest_tag_wins() {
        let mut levels = Levels::default();
        levels.tags.insert("web".into(), Level::Autonomous);
        levels.tags.insert("prod".into(), Level::ReadOnly);
        let hosts = fleet();
        assert_eq!(levels.level(&hosts[0]), Level::ReadOnly, "web + prod");
        assert_eq!(levels.level(&hosts[1]), Level::Autonomous);
        levels.hosts.insert("1".into(), Level::Ask);
        assert_eq!(levels.level(&hosts[0]), Level::Ask, "host entry wins");
        assert_eq!(Levels::default().level(&hosts[2]), Level::Ask, "default");
    }

    #[test]
    fn resolving_keeps_order_drops_duplicates_and_off_hosts() {
        let hosts = fleet();
        let mut levels = Levels::default();
        levels.hosts.insert("3".into(), Level::Off);
        let names = |t: &str| -> Vec<String> {
            resolve(&Target::parse(t).unwrap(), &hosts, &levels)
                .into_iter()
                .map(|(h, _)| h.name.clone())
                .collect()
        };
        assert_eq!(names("all"), ["web-01", "web-02"]);
        assert_eq!(names("tag:prod"), ["web-01"]);
        assert_eq!(names("WEB-02, tag:web"), ["web-01", "web-02"]);
        assert_eq!(names("db-01"), Vec::<String>::new());
        assert_eq!(names("nope"), Vec::<String>::new());
    }
}
