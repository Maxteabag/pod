//! An artifact of an organization that somebody looks at. It is read again
//! whenever it changes, for as long as they do.

use clarp_core::org_client::{OrgArtifactAccess, OrgArtifactDetail, OrgFailure, OrgKey};

use super::{Link, People, PeopleChange, Reading};

#[derive(Default)]
pub struct Opened {
    /// What was read last.
    pub detail: Option<OrgArtifactDetail>,
    /// This person may not read it any more.
    pub gone: bool,
    /// Why there is nothing to show, or nothing newer.
    pub problem: Option<String>,
    asking: Reading,
}

impl People {
    /// What is known of an artifact that was opened.
    pub fn opened_artifact(&self, org: &OrgKey, id: &str) -> Option<&Opened> {
        self.orgs[self.at(org)?].opened.get(id)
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
        let begun = self.ask(at, |client| async move { client.artifact_of(&asked).await }, move |people, at, answer| {
            let open = people.orgs[at].opened.get_mut(&name);
            let Some(open) = open.filter(|open| open.asking.waits_for(turn)) else { return };
            let again = open.asking.end();
            match answer {
                Ok(detail) => {
                    open.problem = None;
                    // Answers can overtake each other.
                    if open.detail.as_ref().is_none_or(|known| known.summary.revision <= detail.summary.revision) {
                        open.gone = false;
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
            self.on_the_shelves_again(at, &change.artifact_id);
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
            open.problem = None;
            open.gone = true;
            open.asking.drop_answer();
        }
        self.off_the_shelves(at, id);
    }

    /// The organization has taken the person out.
    pub(super) fn close_all_opened(&mut self, at: usize) {
        for id in std::mem::take(&mut self.orgs[at].opened).into_keys() {
            self.artifact_told(at, &id);
        }
    }

    fn artifact_told(&mut self, at: usize, id: &str) {
        self.tell(PeopleChange::Artifact(self.orgs[at].key.clone(), id.to_owned()));
    }
}
