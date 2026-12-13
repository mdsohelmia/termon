//! Merging snapshots: per record, the newest change wins; a deletion wins a
//! tie with an edit; equal times fall back to comparing the content, so every
//! device picks the same winner. Trusted host keys are only ever added.

use std::collections::{HashMap, HashSet};

use serde::Serialize;
use termon_keys::normalize_host;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::model::{
    GroupRecord, HostRecord, Kind, KnownHostRecord, Snapshot, SnippetRecord, Tombstone,
};

/// What to change locally so this device matches the merge.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Plan {
    /// Insert or replace.
    pub groups: Vec<GroupRecord>,
    pub hosts: Vec<HostRecord>,
    pub snippets: Vec<SnippetRecord>,
    /// Add (only where no key is saved for that host and port).
    pub known_hosts: Vec<KnownHostRecord>,
    /// Delete, and remember as deleted at the original time.
    pub tombstones: Vec<Tombstone>,
    /// Host keys left out because devices disagree about them.
    pub conflicting_host_keys: usize,
}

impl Plan {
    pub fn is_empty(&self) -> bool {
        self.groups.is_empty()
            && self.hosts.is_empty()
            && self.snippets.is_empty()
            && self.known_hosts.is_empty()
            && self.tombstones.is_empty()
    }

    /// Records changed or deleted.
    pub fn changes(&self) -> usize {
        self.groups.len()
            + self.hosts.len()
            + self.snippets.len()
            + self.known_hosts.len()
            + self.tombstones.len()
    }
}

trait Record: Clone + Serialize {
    const KIND: Kind;
    fn id(&self) -> Uuid;
    fn stamp(&self) -> OffsetDateTime;
    /// The content compared when two versions have the same time.
    fn tie_key(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

impl Record for GroupRecord {
    const KIND: Kind = Kind::Group;
    fn id(&self) -> Uuid {
        self.id
    }
    fn stamp(&self) -> OffsetDateTime {
        self.updated_at
    }
}

impl Record for HostRecord {
    const KIND: Kind = Kind::Host;
    fn id(&self) -> Uuid {
        self.id
    }
    fn stamp(&self) -> OffsetDateTime {
        self.updated_at
    }
    /// Without what differs between devices by nature: a device without the
    /// private key names none, and the detected OS isn't an edit.
    fn tie_key(&self) -> String {
        let mut plain = self.clone();
        plain.key_fingerprint = None;
        plain.os = String::new();
        serde_json::to_string(&plain).unwrap_or_default()
    }
}

impl Record for SnippetRecord {
    const KIND: Kind = Kind::Snippet;
    fn id(&self) -> Uuid {
        self.id
    }
    fn stamp(&self) -> OffsetDateTime {
        self.updated_at
    }
}

/// `a` beats `b`: later, or the same time and greater content.
fn beats<R: Record>(a: &R, b: &R) -> bool {
    match a.stamp().cmp(&b.stamp()) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => a.tie_key() > b.tie_key(),
    }
}

/// Upserts and deletions for one kind of record.
fn merge_kind<R: Record>(
    local: &[R],
    remote: impl Iterator<Item = R>,
    deaths: &HashMap<(Kind, Uuid), OffsetDateTime>,
    local_deaths: &HashMap<(Kind, Uuid), OffsetDateTime>,
    upserts: &mut Vec<R>,
    tombstones: &mut Vec<Tombstone>,
) {
    let local: HashMap<Uuid, &R> = local.iter().map(|r| (r.id(), r)).collect();
    let mut best: HashMap<Uuid, R> = HashMap::new();
    for record in remote {
        match best.get(&record.id()) {
            Some(held) if !beats(&record, held) => {}
            _ => {
                best.insert(record.id(), record);
            }
        }
    }
    let mut ids: HashSet<Uuid> = best.keys().copied().collect();
    ids.extend(local.keys().copied());
    ids.extend(
        deaths
            .keys()
            .filter(|(kind, _)| *kind == R::KIND)
            .map(|(_, id)| *id),
    );
    let mut ids: Vec<Uuid> = ids.into_iter().collect();
    ids.sort();
    for id in ids {
        let mine = local.get(&id).copied();
        let theirs = best.get(&id);
        // The newest version of the record anywhere.
        let newest = match (mine, theirs) {
            (Some(m), Some(t)) => Some(if beats(t, m) { t } else { m }),
            (Some(m), None) => Some(m),
            (None, Some(t)) => Some(t),
            (None, None) => None,
        };
        let death = deaths.get(&(R::KIND, id)).copied();
        // Deleted at or after its last edit: the deletion goes everywhere.
        let dead = death.filter(|deleted_at| newest.is_none_or(|r| r.stamp() <= *deleted_at));
        if let Some(deleted_at) = dead {
            let known_here = local_deaths.get(&(R::KIND, id)) == Some(&deleted_at);
            if mine.is_some() || !known_here {
                tombstones.push(Tombstone {
                    kind: R::KIND,
                    id,
                    deleted_at,
                });
            }
        } else if let Some(record) = newest {
            let is_mine = mine.is_some_and(|m| !beats(record, m) && !beats(m, record));
            if !is_mine {
                upserts.push(record.clone());
            }
        }
    }
}

/// What `local` must change to take in `remotes`.
pub fn plan(local: &Snapshot, remotes: &[Snapshot]) -> Plan {
    let mut deaths: HashMap<(Kind, Uuid), OffsetDateTime> = HashMap::new();
    let note = |t: &Tombstone, deaths: &mut HashMap<(Kind, Uuid), OffsetDateTime>| {
        let at = deaths.entry((t.kind, t.id)).or_insert(t.deleted_at);
        if t.deleted_at > *at {
            *at = t.deleted_at;
        }
    };
    let mut local_deaths = HashMap::new();
    for t in &local.tombstones {
        note(t, &mut local_deaths);
        note(t, &mut deaths);
    }
    for t in remotes.iter().flat_map(|s| &s.tombstones) {
        note(t, &mut deaths);
    }

    let mut plan = Plan::default();
    merge_kind(
        &local.groups,
        remotes.iter().flat_map(|s| s.groups.iter().cloned()),
        &deaths,
        &local_deaths,
        &mut plan.groups,
        &mut plan.tombstones,
    );
    merge_kind(
        &local.hosts,
        remotes.iter().flat_map(|s| s.hosts.iter().cloned()),
        &deaths,
        &local_deaths,
        &mut plan.hosts,
        &mut plan.tombstones,
    );
    merge_kind(
        &local.snippets,
        remotes.iter().flat_map(|s| s.snippets.iter().cloned()),
        &deaths,
        &local_deaths,
        &mut plan.snippets,
        &mut plan.tombstones,
    );

    // Host keys: add one only where this device has none, and only when
    // every device that has one agrees.
    let mine: HashSet<(String, u16)> = local
        .known_hosts
        .iter()
        .map(|k| (normalize_host(&k.host), k.port))
        .collect();
    let mut offered: HashMap<(String, u16), Vec<&KnownHostRecord>> = HashMap::new();
    for key in remotes.iter().flat_map(|s| &s.known_hosts) {
        let at = (normalize_host(&key.host), key.port);
        if !mine.contains(&at) {
            offered.entry(at).or_default().push(key);
        }
    }
    let mut offered: Vec<_> = offered.into_iter().collect();
    offered.sort_by(|a, b| a.0.cmp(&b.0));
    for (_, keys) in offered {
        let first = keys[0];
        if keys.iter().all(|k| k.public_key == first.public_key) {
            plan.known_hosts.push(first.clone());
        } else {
            plan.conflicting_host_keys += 1;
        }
    }
    plan
}

#[cfg(test)]
mod tests {
    use time::macros::datetime;

    use super::*;
    use crate::model::Device;

    fn snapshot(name: &str) -> Snapshot {
        Snapshot::empty(
            Device {
                id: Uuid::now_v7(),
                name: name.into(),
            },
            datetime!(2026-12-11 12:00 UTC),
        )
    }

    fn host(id: Uuid, name: &str, at: OffsetDateTime) -> HostRecord {
        HostRecord {
            id,
            name: name.into(),
            hostname: "10.0.0.1".into(),
            port: 22,
            username: "root".into(),
            auth_method: "password".into(),
            key_fingerprint: None,
            os: "unknown".into(),
            group_id: None,
            tags: vec![],
            notes: String::new(),
            favorite: false,
            connect_timeout_secs: 15,
            keepalive_interval_secs: 30,
            forward_agent: false,
            created_at: at,
            updated_at: at,
        }
    }

    fn known(host: &str, key: &str) -> KnownHostRecord {
        KnownHostRecord {
            host: host.into(),
            port: 22,
            algorithm: "ssh-ed25519".into(),
            public_key: key.into(),
            fingerprint: format!("SHA256:{key}"),
        }
    }

    #[test]
    fn the_newest_edit_wins_and_new_records_arrive() {
        let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
        let mut mine = snapshot("mine");
        mine.hosts = vec![
            host(a, "web (old)", datetime!(2026-12-11 10:00 UTC)),
            host(b, "db (mine, newer)", datetime!(2026-12-11 11:00 UTC)),
        ];
        let mut theirs = snapshot("theirs");
        let c = Uuid::now_v7();
        theirs.hosts = vec![
            host(a, "web (new)", datetime!(2026-12-11 10:30 UTC)),
            host(b, "db (theirs, older)", datetime!(2026-12-11 10:30 UTC)),
            host(c, "cache", datetime!(2026-12-11 09:00 UTC)),
        ];
        let plan = plan(&mine, &[theirs.clone()]);
        let names: Vec<&str> = plan.hosts.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(names.len(), 2);
        assert!(names.contains(&"web (new)") && names.contains(&"cache"));
        assert!(plan.tombstones.is_empty());

        // Once applied, nothing more to do: no ping-pong.
        let mut merged = mine.clone();
        merged.hosts = vec![
            theirs.hosts[0].clone(),
            mine.hosts[1].clone(),
            theirs.hosts[2].clone(),
        ];
        assert!(super::plan(&merged, &[theirs]).is_empty());
    }

    #[test]
    fn deletions_travel_unless_an_edit_came_later() {
        let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
        let mut mine = snapshot("mine");
        mine.hosts = vec![
            host(a, "gone", datetime!(2026-12-11 10:00 UTC)),
            host(b, "edited after", datetime!(2026-12-11 12:00 UTC)),
        ];
        let mut theirs = snapshot("theirs");
        theirs.tombstones = vec![
            Tombstone {
                kind: Kind::Host,
                id: a,
                deleted_at: datetime!(2026-12-11 11:00 UTC),
            },
            Tombstone {
                kind: Kind::Host,
                id: b,
                deleted_at: datetime!(2026-12-11 11:00 UTC),
            },
        ];
        let plan = plan(&mine, &[theirs.clone()]);
        assert_eq!(plan.tombstones.len(), 1);
        assert_eq!(plan.tombstones[0].id, a);
        assert_eq!(
            plan.tombstones[0].deleted_at,
            datetime!(2026-12-11 11:00 UTC)
        );
        assert!(plan.hosts.is_empty());

        // The other side: my later edit brings it back there.
        let back = super::plan(&theirs, &[mine]);
        assert_eq!(back.hosts.len(), 1);
        assert_eq!(back.hosts[0].id, b);

        // A deletion I already have isn't planned again.
        let mut done = snapshot("done");
        done.tombstones = theirs.tombstones.clone();
        assert!(super::plan(&done, &[theirs]).is_empty());
    }

    #[test]
    fn equal_times_pick_the_same_winner_everywhere() {
        let id = Uuid::now_v7();
        let at = datetime!(2026-12-11 10:00 UTC);
        let mut one = snapshot("one");
        one.hosts = vec![host(id, "alpha", at)];
        let mut two = snapshot("two");
        two.hosts = vec![host(id, "beta", at)];
        let a = plan(&one, &[two.clone()]);
        let b = plan(&two, &[one]);
        // "beta" > "alpha": one takes beta; two keeps it.
        assert_eq!(a.hosts.len(), 1);
        assert_eq!(a.hosts[0].name, "beta");
        assert!(b.is_empty());
    }

    #[test]
    fn a_missing_key_or_os_on_another_device_is_not_an_edit() {
        let id = Uuid::now_v7();
        let at = datetime!(2026-12-11 10:00 UTC);
        let mut mine = snapshot("mine");
        let mut record = host(id, "web", at);
        record.key_fingerprint = Some("SHA256:mine".into());
        record.os = "ubuntu".into();
        mine.hosts = vec![record.clone()];
        let mut theirs = snapshot("theirs");
        record.key_fingerprint = None;
        record.os = "unknown".into();
        theirs.hosts = vec![record];
        assert!(plan(&mine, &[theirs.clone()]).is_empty());
        assert!(plan(&theirs, &[mine]).is_empty());
    }

    #[test]
    fn host_keys_are_only_added_and_never_when_devices_disagree() {
        let mut mine = snapshot("mine");
        mine.known_hosts = vec![known("web", "MINE")];
        let mut one = snapshot("one");
        one.known_hosts = vec![known("web", "OTHER"), known("db", "DB"), known("x", "X1")];
        let mut two = snapshot("two");
        two.known_hosts = vec![known("DB", "DB"), known("x", "X2")];
        let plan = plan(&mine, &[one, two]);
        assert_eq!(plan.known_hosts, vec![known("db", "DB")]);
        assert_eq!(plan.conflicting_host_keys, 1, "x is disputed");
    }
}
