//! An artifact of an organization that somebody looks at. It is read again
//! whenever it changes, for as long as they do.

use std::sync::Arc;

use clarp_core::org_client::{OrgArtifactAccess, OrgArtifactDetail, OrgArtifactSummary, OrgFailure, OrgKey};
use clarp_net::history::{HistorySource, SharedHistory};
use clarp_net::org_media::OrgMediaError;

use super::{Link, Organization, People, PeopleChange, Reading};

#[derive(Default)]
pub struct Opened {
    /// What was read last.
    pub detail: Option<OrgArtifactDetail>,
    /// This person may not read it any more.
    pub gone: bool,
    /// Its text lies in a file of its own, which could not be read.
    pub unread: bool,
    /// Why there is nothing to show, or nothing newer.
    pub problem: Option<String>,
    asking: Reading,
}

impl People {
    /// What is known of an artifact that was opened.
    pub fn opened_artifact(&self, org: &OrgKey, id: &str) -> Option<&Opened> {
        self.orgs[self.at(org)?].opened.get(id)
    }

    /// What was read of an artifact last, wherever it was read.
    pub fn known_artifact(&self, org: &OrgKey, id: &str) -> Option<&OrgArtifactSummary> {
        let org = &self.orgs[self.at(org)?];
        let read = org.opened.get(id).and_then(|open| open.detail.as_ref()).map(|detail| &detail.summary);
        // The last of the newest: whoever opened it knows most of it.
        org.talks.values().filter_map(|open| open.shelf.known(id)).chain(org.named.known(id)).chain(read).max_by_key(|artifact| artifact.revision)
    }

    /// Whether this person may not read it any more.
    pub fn artifact_closed(&self, org: &OrgKey, id: &str) -> bool {
        let open = |org: &Organization| org.link != Link::Removed && !org.closed.contains(id);
        !self.at(org).is_some_and(|at| open(&self.orgs[at]))
    }

    /// Where an organization keeps what an artifact was. None while nobody is
    /// signed in there, where it keeps none, and for one that this person may
    /// not read any more.
    pub fn history_of(&self, org: &OrgKey, id: &str) -> Option<Arc<dyn HistorySource>> {
        let org = &self.orgs[self.at(org)?];
        let client = org.client.clone().filter(|_| org.abilities.artifact_refs && !org.closed.contains(id))?;
        Some(Arc::new(SharedHistory::new(client, org.me().clone(), id)))
    }

    /// Reads an artifact for somebody who looks at it, until they leave it.
    /// Opening it once more reads it again.
    pub fn open_artifact(&mut self, org: &OrgKey, id: &str) {
        let Some(at) = self.at(org) else { return };
        self.orgs[at].opened.entry(id.to_owned()).or_default();
        self.read_opened(at, id);
    }

    pub fn leave_artifact(&mut self, org: &OrgKey, id: &str) {
        if let Some(at) = self.at(org) {
            self.orgs[at].opened.remove(id);
        }
    }

    /// The connection is there again, and something may have been missed.
    pub(super) fn read_all_opened(&mut self, at: usize) {
        for id in self.orgs[at].opened.keys().cloned().collect::<Vec<_>>() {
            self.read_opened(at, &id);
        }
    }

    pub(super) fn read_opened(&mut self, at: usize, id: &str) {
        let Some(open) = self.orgs[at].opened.get_mut(id) else { return };
        let Some(turn) = open.asking.begin() else { return };
        let (asked, name) = (id.to_owned(), id.to_owned());
        let begun = self.ask(at, |client| async move { client.artifact_to_read(&asked).await }, move |people, at, answer| {
            let open = people.orgs[at].opened.get_mut(&name);
            let Some(open) = open.filter(|open| open.asking.waits_for(turn)) else { return };
            let again = open.asking.end();
            match answer {
                Ok((detail, text)) => {
                    people.orgs[at].closed.remove(&name);
                    let Some(open) = people.orgs[at].opened.get_mut(&name) else { return };
                    open.problem = None;
                    // Answers can overtake each other.
                    if open.detail.as_ref().is_none_or(|known| known.summary.revision <= detail.summary.revision) {
                        open.gone = false;
                        open.unread = text.is_err();
                        open.problem = text.err().map(OrgMediaError::sentence);
                        open.detail = Some(detail);
                    }
                }
                Err(failure) if failure.closes_artifact() => people.artifact_ended(at, &name),
                Err(failure) => open.problem = Some(failure.sentence()),
            }
            people.artifact_told(at, &name);
            if again {
                people.read_opened(at, &name);
            }
        });
        if !begun {
            let signed_out = self.orgs[at].link == Link::SignedOut;
            if let Some(open) = self.orgs[at].opened.get_mut(id) {
                open.asking.end();
                open.problem = signed_out.then(|| OrgFailure::SignedOut.sentence());
            }
            self.artifact_told(at, id);
        }
    }

    /// What this person may do with it is another matter now.
    pub(super) fn access_changed(&mut self, at: usize, change: &OrgArtifactAccess) {
        if change.role.is_none() {
            self.artifact_over(at, &change.artifact_id);
        } else {
            self.orgs[at].closed.remove(&change.artifact_id);
            self.on_the_shelves_again(at, &change.artifact_id);
            self.named_changed(at, &change.artifact_id);
            self.read_opened(at, &change.artifact_id);
        }
    }

    /// It was deleted, or is not for this person any more.
    pub(super) fn artifact_over(&mut self, at: usize, id: &str) {
        self.artifact_ended(at, id);
        self.artifact_told(at, id);
    }

    /// This person may not read it any more, so nothing of it is held.
    fn artifact_ended(&mut self, at: usize, id: &str) {
        if let Some(open) = self.orgs[at].opened.get_mut(id) {
            open.detail = None;
            open.unread = false;
            open.problem = None;
            open.gone = true;
            open.asking.drop_answer();
        }
        self.orgs[at].closed.insert(id.to_owned());
        self.orgs[at].close_files_of(id);
        self.orgs[at].named.end(id);
        self.orgs[at].circles.end(id);
        self.off_the_shelves(at, id);
    }

    /// The organization has taken the person out.
    pub(super) fn close_all_opened(&mut self, at: usize) {
        self.orgs[at].named = Default::default();
        self.orgs[at].circles = Default::default();
        for id in std::mem::take(&mut self.orgs[at].opened).into_keys() {
            self.artifact_told(at, &id);
        }
    }

    pub(super) fn artifact_told(&mut self, at: usize, id: &str) {
        self.tell(PeopleChange::Artifact(self.orgs[at].key.clone(), id.to_owned()));
    }
}
