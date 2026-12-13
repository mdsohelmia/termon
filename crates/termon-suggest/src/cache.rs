//! Fetched completion data, kept for a while so typing doesn't fetch the
//! same folder or query again on every key.
//!
//! The cache doesn't fetch anything: [`Cache::to_fetch`] says which of an
//! engine's needs to fetch, and the caller hands results back with
//! [`Cache::fill`]. Stale data is still served while it's fetched again.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::remote::{Entry, MAX_ENTRIES, Source};

/// Most sources kept; the least recently fetched go first.
const MAX_SOURCES: usize = 64;
/// A fetch that hasn't answered after this long is asked again.
const GIVE_UP: Duration = Duration::from_secs(10);

#[derive(Debug, Default)]
struct Slot {
    entries: Option<Vec<Entry>>,
    fetched: Option<Instant>,
    loading: Option<Instant>,
}

/// Completion data by source. Implements [`crate::Data`].
#[derive(Debug, Default)]
pub struct Cache {
    slots: HashMap<Source, Slot>,
}

impl Cache {
    /// Which of `needs` to fetch now: those missing or stale and not
    /// already being fetched. They're marked as being fetched.
    pub fn to_fetch(&mut self, needs: &[Source], now: Instant) -> Vec<Source> {
        let mut fetch = Vec::new();
        for source in needs {
            let fresh_for = Duration::from_secs(source.fresh_for());
            let slot = self.slots.entry(source.clone()).or_default();
            let fresh = slot
                .fetched
                .is_some_and(|at| now.saturating_duration_since(at) < fresh_for);
            let loading = slot
                .loading
                .is_some_and(|at| now.saturating_duration_since(at) < GIVE_UP);
            if !fresh && !loading {
                slot.loading = Some(now);
                fetch.push(source.clone());
            }
        }
        self.evict();
        fetch
    }

    /// The result of fetching `source`; an empty list for a failure, so it
    /// isn't asked again until it goes stale.
    pub fn fill(&mut self, source: Source, mut entries: Vec<Entry>, now: Instant) {
        entries.truncate(MAX_ENTRIES);
        let slot = self.slots.entry(source).or_default();
        slot.entries = Some(entries);
        slot.fetched = Some(now);
        slot.loading = None;
        self.evict();
    }

    /// Drops what commands change (files, branches, containers), after one
    /// ran.
    pub fn forget_volatile(&mut self) {
        self.slots
            .retain(|source, slot| !source.volatile() || slot.loading.is_some());
        for slot in self.slots.values_mut() {
            if slot.loading.is_some() {
                // Whatever arrives may predate the command: refetch after.
                slot.fetched = None;
            }
        }
    }

    /// Drops everything (a new connection).
    pub fn clear(&mut self) {
        self.slots.clear();
    }

    fn evict(&mut self) {
        while self.slots.len() > MAX_SOURCES {
            let oldest = self
                .slots
                .iter()
                .filter(|(_, slot)| slot.loading.is_none())
                .min_by_key(|(_, slot)| slot.fetched)
                .map(|(source, _)| source.clone());
            match oldest {
                Some(source) => self.slots.remove(&source),
                None => break,
            };
        }
    }
}

impl crate::Data for Cache {
    fn get(&self, source: &Source) -> Option<&[Entry]> {
        self.slots.get(source)?.entries.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Data;
    use crate::remote::RemoteQuery;

    fn folder(path: &str) -> Source {
        Source::Folder(path.into())
    }

    #[test]
    fn fetches_once_until_stale() {
        let mut cache = Cache::default();
        let start = Instant::now();
        let needs = [folder("/etc/")];
        assert_eq!(cache.to_fetch(&needs, start), needs);
        // Asked again while loading: not fetched twice.
        assert!(cache.to_fetch(&needs, start).is_empty());
        cache.fill(folder("/etc/"), vec![Entry::plain("hosts")], start);
        assert_eq!(cache.get(&folder("/etc/")).unwrap().len(), 1);
        assert!(
            cache
                .to_fetch(&needs, start + Duration::from_secs(5))
                .is_empty()
        );
        // Stale: fetched again, the old entries served meanwhile.
        let later = start + Duration::from_secs(11);
        assert_eq!(cache.to_fetch(&needs, later), needs);
        assert!(cache.get(&folder("/etc/")).is_some());
    }

    #[test]
    fn a_lost_fetch_is_retried_and_commands_drop_volatile_data() {
        let mut cache = Cache::default();
        let start = Instant::now();
        let users = Source::Query {
            query: RemoteQuery::Users,
            cwd: None,
        };
        let needs = [folder("/"), users.clone()];
        assert_eq!(cache.to_fetch(&needs, start).len(), 2);
        assert_eq!(cache.to_fetch(&needs, start + GIVE_UP).len(), 2);
        cache.fill(folder("/"), vec![], start);
        cache.fill(users.clone(), vec![Entry::plain("root")], start);
        cache.forget_volatile();
        assert!(cache.get(&folder("/")).is_none());
        assert!(cache.get(&users).is_some());
    }

    #[test]
    fn keeps_a_bounded_number_of_sources() {
        let mut cache = Cache::default();
        let start = Instant::now();
        for i in 0..MAX_SOURCES + 10 {
            let source = folder(&format!("/{i}/"));
            cache.to_fetch(std::slice::from_ref(&source), start);
            cache.fill(source, vec![], start + Duration::from_millis(i as u64));
        }
        assert_eq!(cache.slots.len(), MAX_SOURCES);
        assert!(cache.get(&folder("/0/")).is_none());
    }
}
