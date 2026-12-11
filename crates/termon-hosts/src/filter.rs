use crate::model::{Host, HostGroup};

/// Search and filter criteria shared by every host list.
///
/// The query is split on whitespace; every term must match (case-insensitive
/// substring) at least one of: name, hostname, username, a tag, or the name of
/// the host's group. A term of the form `tag:x` only matches tags.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostFilter {
    query: String,
    favorites_only: bool,
}

impl HostFilter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_query(mut self, query: impl Into<String>) -> Self {
        self.query = query.into();
        self
    }

    pub fn with_favorites_only(mut self, favorites_only: bool) -> Self {
        self.favorites_only = favorites_only;
        self
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn is_favorites_only(&self) -> bool {
        self.favorites_only
    }

    /// True when the filter has no effect.
    pub fn is_empty(&self) -> bool {
        self.query.trim().is_empty() && !self.favorites_only
    }

    pub fn matches(&self, host: &Host, groups: &[HostGroup]) -> bool {
        if self.favorites_only && !host.favorite {
            return false;
        }
        let group_name = host
            .group_id
            .and_then(|id| groups.iter().find(|group| group.id == id))
            .map(|group| group.name.as_str());

        self.query.split_whitespace().all(|term| {
            let term = term.to_lowercase();
            if let Some(tag) = term.strip_prefix("tag:") {
                return host.tags.iter().any(|t| t.to_lowercase().contains(tag));
            }
            let contains = |field: &str| field.to_lowercase().contains(&term);
            contains(&host.name)
                || contains(&host.hostname)
                || contains(&host.username)
                || host.tags.iter().any(|tag| contains(tag))
                || group_name.is_some_and(contains)
        })
    }

    /// Filters `hosts` and sorts the result by name, then hostname.
    pub fn apply<'a>(&self, hosts: &'a [Host], groups: &[HostGroup]) -> Vec<&'a Host> {
        let mut matched: Vec<&Host> = hosts
            .iter()
            .filter(|host| self.matches(host, groups))
            .collect();
        matched.sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then_with(|| a.hostname.cmp(&b.hostname))
        });
        matched
    }
}

#[cfg(test)]
mod tests {
    use time::OffsetDateTime;

    use super::*;
    use crate::model::{AuthMethod, ConnectionSettings, GroupId, HostId};

    fn host(name: &str, hostname: &str, tags: &[&str], favorite: bool) -> Host {
        Host {
            id: HostId::new(),
            name: name.into(),
            hostname: hostname.into(),
            port: 22,
            username: "deploy".into(),
            auth_method: AuthMethod::Agent,
            key_id: None,
            password_saved: false,
            os: crate::HostOs::Unknown,
            group_id: None,
            tags: tags.iter().map(|t| t.to_string()).collect(),
            notes: String::new(),
            favorite,
            connection: ConnectionSettings::default(),
            created_at: OffsetDateTime::UNIX_EPOCH,
            updated_at: OffsetDateTime::UNIX_EPOCH,
            last_connected_at: None,
        }
    }

    fn names<'a>(hosts: &[&'a Host]) -> Vec<&'a str> {
        hosts.iter().map(|h| h.name.as_str()).collect()
    }

    #[test]
    fn empty_filter_returns_everything_sorted() {
        let hosts = vec![
            host("web", "w", &[], false),
            host("Api", "a", &[], false),
            host("db", "d", &[], false),
        ];
        assert_eq!(
            names(&HostFilter::new().apply(&hosts, &[])),
            ["Api", "db", "web"]
        );
    }

    #[test]
    fn all_terms_must_match() {
        let hosts = vec![
            host("web-1", "10.0.0.1", &["prod"], false),
            host("web-2", "10.0.0.2", &["staging"], false),
        ];
        let filter = HostFilter::new().with_query("WEB prod");
        assert_eq!(names(&filter.apply(&hosts, &[])), ["web-1"]);
    }

    #[test]
    fn tag_prefix_only_matches_tags() {
        let hosts = vec![
            host("prod-box", "p", &[], false),
            host("other", "o", &["prod"], false),
        ];
        let filter = HostFilter::new().with_query("tag:prod");
        assert_eq!(names(&filter.apply(&hosts, &[])), ["other"]);
    }

    #[test]
    fn matches_group_name() {
        let group = HostGroup {
            id: GroupId::new(),
            name: "Customers".into(),
        };
        let mut grouped = host("a", "a", &[], false);
        grouped.group_id = Some(group.id);
        let hosts = vec![grouped, host("b", "b", &[], false)];
        let filter = HostFilter::new().with_query("custom");
        assert_eq!(names(&filter.apply(&hosts, &[group])), ["a"]);
    }

    #[test]
    fn favorites_only() {
        let hosts = vec![host("a", "a", &[], true), host("b", "b", &[], false)];
        let filter = HostFilter::new().with_favorites_only(true);
        assert_eq!(names(&filter.apply(&hosts, &[])), ["a"]);
        assert!(!filter.is_empty());
    }
}
