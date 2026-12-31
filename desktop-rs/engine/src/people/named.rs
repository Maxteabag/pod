//! What a page of an organization names, such as the artifacts that came with
//! the messages of a group room: they have only their IDs.

use std::collections::HashMap;

use clarp_core::org_client::{OrgArtifactSummary, OrgFailure, OrgKey};

use super::People;

#[derive(Default)]
pub(super) struct Named {
    ids: Vec<String>,
    known: HashMap<String, OrgArtifactSummary>,
    /// Those to be read, the next one last.
    due: Vec<String>,
    asking: bool,
}

impl Named {
    pub fn known(&self, id: &str) -> Option<&OrgArtifactSummary> {
        self.known.get(id)
    }

    /// The person may not read it any more.
    pub fn end(&mut self, id: &str) {
        self.known.remove(id);
        self.due.retain(|due| due != id);
    }

    fn want(&mut self, id: &str) {
        if self.ids.iter().any(|named| named == id) && !self.due.iter().any(|due| due == id) {
            self.due.push(id.to_owned());
        }
    }
}

impl People {
    /// The page of `org` names these artifacts from now on, and no others.
    /// Each is read once, the last one first, and again whenever it changes.
    pub fn look_at_named(&mut self, org: &OrgKey, ids: impl IntoIterator<Item = String>) {
        let Some(at) = self.at(org) else { return };
        let named = &mut self.orgs[at].named;
        let mut now = Vec::<String>::new();
        for id in ids {
            if !now.contains(&id) {
                now.push(id);
            }
        }
        let before = std::mem::replace(&mut named.ids, now.clone());
        let ids = now;
        named.known.retain(|id, _| ids.contains(id));
        named.due.retain(|id| ids.contains(id));
        for id in ids.iter().filter(|id| !before.contains(id)) {
            named.want(id);
        }
        self.read_next_named(at);
    }

    /// It changed, or may be read again.
    pub(super) fn named_changed(&mut self, at: usize, id: &str) {
        self.orgs[at].named.want(id);
        self.read_next_named(at);
    }

    /// The connection is there again, and something may have been missed.
    pub(super) fn read_all_named(&mut self, at: usize) {
        let named = &mut self.orgs[at].named;
        named.due.clone_from(&named.ids);
        self.read_next_named(at);
    }

    fn read_next_named(&mut self, at: usize) {
        let org = &mut self.orgs[at];
        if org.named.asking {
            return;
        }
        let Some(id) = org.named.due.pop() else { return };
        let (asked, was_closed) = (id.clone(), org.closed.contains(&id));
        let begun = self.ask(at, |client| async move { client.artifact_of(&asked).await }, move |people, at, answer| {
            let org = &mut people.orgs[at];
            org.named.asking = false;
            let ended_since = org.closed.contains(&id) && !was_closed;
            match answer {
                _ if ended_since || !org.named.ids.contains(&id) => {}
                Ok(detail) => {
                    org.closed.remove(&id);
                    org.named.known.insert(id.clone(), detail.summary);
                    people.artifact_told(at, &id);
                }
                Err(failure) if failure.closes_artifact() => people.artifact_over(at, &id),
                // The next connection asks for all of them.
                Err(OrgFailure::Unreachable | OrgFailure::SignedOut) => org.named.due.clear(),
                Err(_) => {}
            }
            people.read_next_named(at);
        });
        self.orgs[at].named.asking = begun;
    }
}
