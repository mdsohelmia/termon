use std::fmt;

use termon_hosts::{GroupId, HostId};
use time::OffsetDateTime;
use uuid::Uuid;

/// Stable identity of a [`Snippet`]. UUIDv7, so ids sort by creation time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SnippetId(Uuid);

impl SnippetId {
    pub fn new() -> Self {
        Self(Uuid::now_v7())
    }

    pub fn from_uuid(uuid: Uuid) -> Self {
        Self(uuid)
    }

    pub fn as_uuid(&self) -> Uuid {
        self.0
    }
}

impl Default for SnippetId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for SnippetId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A saved command.
#[derive(Debug, Clone, PartialEq)]
pub struct Snippet {
    pub id: SnippetId,
    pub name: String,
    /// What's typed into the terminal; may hold `{{placeholders}}` and
    /// several lines. Never contains control characters other than newline
    /// and tab.
    pub body: String,
    /// Normalized: trimmed, unique (case-insensitive), in user order.
    pub tags: Vec<String>,
    /// Press Return after pasting. Off: the text waits at the prompt.
    pub run_immediately: bool,
    /// Hosts this snippet is for. With `groups`, empty means every host.
    pub hosts: Vec<HostId>,
    /// Groups this snippet is for.
    pub groups: Vec<GroupId>,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

/// How a snippet relates to a host; the order is the order they're listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Relevance {
    /// Saved for this host.
    Host,
    /// Saved for the host's group.
    Group,
    /// Saved for every host.
    Global,
    /// Saved for other hosts only.
    Other,
}

impl Snippet {
    pub fn is_global(&self) -> bool {
        self.hosts.is_empty() && self.groups.is_empty()
    }

    pub fn relevance(&self, host: Option<HostId>, group: Option<GroupId>) -> Relevance {
        if host.is_some_and(|h| self.hosts.contains(&h)) {
            Relevance::Host
        } else if group.is_some_and(|g| self.groups.contains(&g)) {
            Relevance::Group
        } else if self.is_global() {
            Relevance::Global
        } else {
            Relevance::Other
        }
    }
}

/// The snippets that apply to a host (or, with `None`, the global ones):
/// the host's own first, then its group's, then global ones, each by name.
pub fn for_host(
    snippets: &[Snippet],
    host: Option<HostId>,
    group: Option<GroupId>,
) -> Vec<&Snippet> {
    let mut kept: Vec<(Relevance, &Snippet)> = snippets
        .iter()
        .map(|s| (s.relevance(host, group), s))
        .filter(|(relevance, _)| *relevance != Relevance::Other)
        .collect();
    kept.sort_by(|(ra, a), (rb, b)| {
        ra.cmp(rb)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    kept.into_iter().map(|(_, s)| s).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snippet(name: &str, hosts: Vec<HostId>, groups: Vec<GroupId>) -> Snippet {
        Snippet {
            id: SnippetId::new(),
            name: name.into(),
            body: "uptime".into(),
            tags: Vec::new(),
            run_immediately: false,
            hosts,
            groups,
            created_at: OffsetDateTime::UNIX_EPOCH,
            updated_at: OffsetDateTime::UNIX_EPOCH,
        }
    }

    #[test]
    fn a_hosts_own_snippets_come_first_and_others_are_hidden() {
        let (web, db) = (HostId::new(), HostId::new());
        let prod = GroupId::new();
        let all = vec![
            snippet("b global", vec![], vec![]),
            snippet("a global", vec![], vec![]),
            snippet("prod group", vec![], vec![prod]),
            snippet("web only", vec![web], vec![]),
            snippet("db only", vec![db], vec![]),
        ];
        let names = |list: Vec<&Snippet>| list.iter().map(|s| s.name.clone()).collect::<Vec<_>>();
        assert_eq!(
            names(for_host(&all, Some(web), Some(prod))),
            ["web only", "prod group", "a global", "b global"]
        );
        assert_eq!(names(for_host(&all, None, None)), ["a global", "b global"]);
        assert_eq!(all[4].relevance(Some(web), None), Relevance::Other);
    }
}
