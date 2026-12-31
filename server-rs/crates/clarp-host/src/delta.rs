//! Row-hash delta tracker for `/agents/snapshot?after_revision=N` and
//! `/background-jobs?after_revision=N` (issue 890).
//!
//! Tracks each row's SHA-256 content digest across observations so every mutation — whether
//! driven by a hub event, background quota read, disk config change, or clock transition —
//! advances a single monotonic revision per list key. Clients passing `after_revision=N` receive
//! only rows whose digest changed after `N` plus IDs removed after `N`, or a `full: true`
//! fallback when `N` is outside the retained history window.
//!
//! A number counts for one list of one process. Each begins at a random one, so that a number
//! from before a restart, of another list or of another Host is outside the window.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::Mutex;

use sha2::{Digest, Sha256};

const MAX_HISTORY: usize = 256;
/// The revisions begin below this, and so stay exact in every JSON reader.
const FIRST_BELOW: usize = 1 << 52;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeltaOutcome {
    /// Incremental delta: only indices in `changed` plus IDs in `removed` need updating.
    Delta {
        revision: u64,
        changed: Vec<usize>,
        removed: Vec<String>,
    },
    /// Caller's `after_revision` is too old, ahead of the Host, or 0: send the full list.
    Full { revision: u64 },
}

struct Row {
    digest: [u8; 32],
    /// The revision at which this row last changed.
    changed: u64,
    /// The last observation that named it.
    observed: u64,
}

#[derive(Default)]
struct State {
    revision: u64,
    rows: HashMap<String, Row>,
    /// Counts the observations, to tell which rows the last one named.
    observed: u64,
    /// History of `(revision, removed_ids)` for the last `MAX_HISTORY` revisions.
    removals: VecDeque<(u64, Vec<String>)>,
    /// Oldest `after_revision` we can still answer incrementally.
    base_revision: u64,
}

impl State {
    fn observe(&mut self, items: &[(&str, [u8; 32])]) -> u64 {
        self.observed += 1;
        let observed = self.observed;
        let next = self.revision.saturating_add(1);
        let mut any_changed = false;
        let mut named = 0;
        for &(id, digest) in items {
            let Some(row) = self.rows.get_mut(id) else {
                let row = Row {
                    digest,
                    changed: next,
                    observed,
                };
                self.rows.insert(id.to_owned(), row);
                any_changed = true;
                named += 1;
                continue;
            };
            if row.observed != observed {
                row.observed = observed;
                named += 1;
            }
            if row.digest != digest {
                row.digest = digest;
                row.changed = next;
                any_changed = true;
            }
        }
        let mut removed = Vec::new();
        if named < self.rows.len() {
            self.rows.retain(|id, row| {
                let stays = row.observed == observed;
                if !stays {
                    removed.push(id.clone());
                }
                stays
            });
            removed.sort();
        }

        if self.revision == 0 {
            // The rows just named are marked 1, older than any revision a client is given.
            self.revision = crate::ids::below(FIRST_BELOW).unwrap_or_default() as u64 + 2;
            self.base_revision = self.revision;
            return self.revision;
        }
        if !any_changed && removed.is_empty() {
            return self.revision;
        }
        self.revision = next;
        self.removals.push_back((next, removed));
        while self.removals.len() > MAX_HISTORY {
            if let Some((dropped_rev, _)) = self.removals.pop_front() {
                self.base_revision = self.base_revision.max(dropped_rev);
            }
        }
        self.revision
    }

    fn diff(&mut self, items: &[(&str, [u8; 32])], after_revision: u64) -> DeltaOutcome {
        let current = self.observe(items);
        if after_revision == 0 || after_revision < self.base_revision || after_revision > current {
            return DeltaOutcome::Full { revision: current };
        }
        let mut changed = Vec::new();
        for (idx, &(id, _)) in items.iter().enumerate() {
            if self
                .rows
                .get(id)
                .is_some_and(|row| row.changed > after_revision)
            {
                changed.push(idx);
            }
        }
        let mut removed_set = BTreeSet::new();
        for (rev, ids) in &self.removals {
            if *rev > after_revision {
                for id in ids {
                    if !self.rows.contains_key(id) {
                        removed_set.insert(id.clone());
                    }
                }
            }
        }
        DeltaOutcome::Delta {
            revision: current,
            changed,
            removed: removed_set.into_iter().collect(),
        }
    }
}

/// Delta log partitioned by list view key (e.g. `(limited, without_archived)`).
#[derive(Default)]
pub struct KeyedDeltaLog {
    states: Mutex<BTreeMap<String, State>>,
}

impl KeyedDeltaLog {
    pub fn observe(&self, key: &str, items: &[(&str, [u8; 32])]) -> u64 {
        let mut guard = self
            .states
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.entry(key.to_owned()).or_default().observe(items)
    }

    pub fn diff(&self, key: &str, items: &[(&str, [u8; 32])], after_revision: u64) -> DeltaOutcome {
        let mut guard = self
            .states
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .entry(key.to_owned())
            .or_default()
            .diff(items, after_revision)
    }
}

/// Computes a deterministic SHA-256 digest of a serialized row.
pub fn digest_bytes(bytes: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher.finalize().into()
}

/// Computes a SHA-256 digest of a JSON job row, ignoring clock-derived fields (`elapsed_ms`,
/// `heartbeat_age_ms`) so ticks alone do not produce spurious delta rows.
pub fn digest_job_value(value: &serde_json::Value) -> [u8; 32] {
    let mut cloned = value.clone();
    if let Some(obj) = cloned.as_object_mut() {
        obj.remove("elapsed_ms");
        obj.remove("heartbeat_age_ms");
    }
    let bytes = serde_json::to_vec(&cloned).unwrap_or_default();
    digest_bytes(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delta_tracks_changes_removals_and_fallback() {
        let log = KeyedDeltaLog::default();
        let a1 = digest_bytes(b"a-v1");
        let b1 = digest_bytes(b"b-v1");
        let r1 = log.observe("default", &[("a", a1), ("b", b1)]);
        assert!((2..1 << 53).contains(&r1));

        // No change keeps the same revision and yields an empty delta.
        assert_eq!(
            log.diff("default", &[("a", a1), ("b", b1)], r1),
            DeltaOutcome::Delta {
                revision: r1,
                changed: vec![],
                removed: vec![],
            }
        );

        // Mutate `b` and remove `a`, add `c`.
        let b2 = digest_bytes(b"b-v2");
        let c1 = digest_bytes(b"c-v1");
        assert_eq!(
            log.diff("default", &[("b", b2), ("c", c1)], r1),
            DeltaOutcome::Delta {
                revision: r1 + 1,
                changed: vec![0, 1],
                removed: vec!["a".to_owned()],
            }
        );

        // Invalid / future / zero revision falls back to Full.
        assert_eq!(
            log.diff("default", &[("b", b2), ("c", c1)], 0),
            DeltaOutcome::Full { revision: r1 + 1 }
        );
        assert_eq!(
            log.diff("default", &[("b", b2), ("c", c1)], r1 + 2),
            DeltaOutcome::Full { revision: r1 + 1 }
        );
    }

    #[test]
    fn a_revision_of_another_list_or_process_is_answered_in_full() {
        let rows = [("a", digest_bytes(b"a-v1"))];
        let log = KeyedDeltaLog::default();
        let own = log.observe("one", &rows);
        let next_process = KeyedDeltaLog::default();
        // Both have changed as often as the first: not at all.
        for (log, list) in [(&log, "other"), (&next_process, "one")] {
            log.observe(list, &rows);
            assert!(matches!(
                log.diff(list, &rows, own),
                DeltaOutcome::Full { .. }
            ));
        }
    }

    #[test]
    fn a_revision_older_than_the_kept_history_is_answered_in_full() {
        let log = KeyedDeltaLog::default();
        let at = |n: usize| [("a", digest_bytes(&n.to_le_bytes()))];
        let oldest = log.observe("one", &at(0));
        for n in 1..=MAX_HISTORY {
            log.observe("one", &at(n));
        }
        let outcome = log.diff("one", &at(MAX_HISTORY), oldest);
        assert!(matches!(outcome, DeltaOutcome::Delta { .. }));
        let outcome = log.diff("one", &at(MAX_HISTORY + 1), oldest);
        assert!(matches!(outcome, DeltaOutcome::Full { .. }));
    }
}
