//! Who can read the artifact whose sheet is open: asked where that is decided,
//! and changed there once the person says so.
//!
//! There is one at a time. Whoever opens another lets go of the last, and an
//! answer about that one which comes later is dropped.

use std::sync::Arc;

use clarp_core::chat_key::UserId;
use clarp_core::org_client::{ArtifactRole, OrgKey, Sharing, SharingChange};
use clarp_core::own_host::HostMembership;
use clarp_core::own_sharing::{OwnShare, ShareState, can_share};
use clarp_net::sharing::OwnSharing;
pub use clarp_net::sharing::{Ended, Shared, SharingProblem, SharingSource};
use clarp_net::{HostRefusal, OwnHost};
use serde_json::Value;
use tokio::runtime::Handle;

use crate::Engine;
use crate::answers::Answers;

/// An organization, and who the person is there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub org: OrgKey,
    pub me: UserId,
}

/// The one of `places` that has this ID, which is all that a computer says of
/// the organization it shares something in. None where two of them have it, as
/// two copies of one server do: one would be taken for the other.
pub fn only_place<'a>(places: &'a [Place], org_id: &str) -> Option<&'a Place> {
    let mut same = places.iter().filter(|place| place.org.org_id == org_id);
    same.next().filter(|_| same.next().is_none())
}

/// An artifact of one's own, and the computer that shares it.
pub struct OwnArtifact {
    id: String,
    host: OwnHost,
    /// How it stands with the organization it is shared with.
    pub share: Option<OwnShare>,
}

impl Engine {
    /// The computer itself, for what it does in organizations.
    pub(crate) fn own_host(&self) -> Option<OwnHost> {
        Some(self.api.own_host()?.hearing_agents(self.control_by_agent))
    }

    /// None for what cannot be shared, or not by its computer, and for what no
    /// computer has.
    pub fn own_artifact(&self, id: &str) -> Option<OwnArtifact> {
        let (row, owner) = self.artifact_with_owner(id)?;
        let share = OwnShare::of(&row);
        // Nobody reads it there any more, so whoever it belongs to can share
        // it anew. What somebody else took back is not the person's to hand on.
        let over = share.as_ref().filter(|share| share.state == ShareState::Revoked).map(|share| share.role);
        let able = match over {
            Some(role) => role == ArtifactRole::Owner && can_share(&row),
            None => share.is_some() || can_share(&row),
        };
        let host = owner.own_host().filter(|_| able && owner.host_mode_info().org_sharing)?;
        Some(OwnArtifact { id: id.to_owned(), host, share: share.filter(|_| over.is_none()) })
    }

    /// The person's own artifact that `org` calls `id`, if one of their
    /// computers shares it there. That one is asked about it then, so that it
    /// knows how it stands.
    pub fn own_artifact_at(&self, org: &OrgKey, id: &str) -> Option<String> {
        let shared = |row: &&Value| {
            OwnShare::of(row).is_some_and(|share| share.role == ArtifactRole::Owner && share.org_id == org.org_id && share.artifact_id == id)
        };
        let own = self.update_artifacts().iter().find(shared)?["artifact_id"].as_str()?;
        self.own_artifact(own).map(|artifact| artifact.id)
    }
}

/// The artifact whose readers are shown.
#[derive(Default)]
pub struct Open {
    source: Option<Arc<dyn SharingSource>>,
    /// One's own that nobody else can read yet.
    own: Option<(OwnHost, String)>,
    /// Where the person is signed in.
    mine: Vec<Place>,
    /// Where it is shared, or will be. None while that is not known, and where
    /// the person is not signed in to that organization.
    pub place: Option<Place>,
    /// Everywhere it can be shared, for what nobody else can read yet.
    pub places: Vec<Place>,
    /// It is being asked who can read it, or where it could be shared.
    pub reading: bool,
    /// Who can read it. None, once that was read: nobody else.
    pub now: Option<Sharing>,
    /// It is on its way to its organization, which does not have it yet.
    pub waits: bool,
    /// The person took it back, and its organization, which has it, does not
    /// know yet.
    pub ends: bool,
    /// Why that could not be read.
    pub problem: Option<SharingProblem>,
    /// Something is being changed.
    pub busy: bool,
    /// What there is to tell the person.
    pub outcome: Option<Outcome>,
}

/// What became of what the person did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Shared(Shared),
    /// Nobody else can read it any more.
    Stopped,
    /// It is still shared, and stops when its organization is reached.
    WillStop,
    /// It was still on its way there, and nobody will read it.
    Unsent,
    /// Somebody else changed it first, and nothing was done. `now` says how it
    /// is since.
    Outrun,
    Failed(SharingProblem),
}

pub struct Readers {
    answers: Answers<Readers>,
    open: Option<Open>,
}

impl Readers {
    pub fn new(runtime: Handle, wake: impl Fn() + Send + Sync + 'static) -> Self {
        Self { answers: Answers::new(runtime, wake), open: None }
    }

    /// Asks `source` who can read what it knows in `place`.
    pub fn open(&mut self, place: Place, source: Arc<dyn SharingSource>) {
        self.show(Open { place: Some(place), source: Some(source), ..Open::default() });
        self.read();
    }

    /// An artifact of one's own. `mine`: where the person is signed in. What
    /// nobody else can read yet is shared where its computer belongs to too,
    /// as the same person.
    pub fn open_own(&mut self, artifact: OwnArtifact, mine: Vec<Place>) {
        let OwnArtifact { id, host, share } = artifact;
        let Some(share) = share else {
            self.show(Open { own: Some((host.clone(), id)), mine, ..Open::default() });
            return self.look_around(host);
        };
        let place = only_place(&mine, &share.org_id).cloned();
        let org = place.as_ref().map_or_else(|| OrgKey::new(&share.org_id, ""), |place| place.org.clone());
        let source: Arc<dyn SharingSource> = Arc::new(OwnSharing::new(host, &id, &org, &share.artifact_id));
        let waits = share.artifact_id.is_empty() && matches!(share.state, ShareState::Sending { .. });
        self.show(Open { place, source: Some(source), waits, ends: share.ends(), ..Open::default() });
        self.read();
    }

    /// Who could read it when that was asked last. It stands there until it is
    /// read, and for as long as it can't be.
    pub fn knows(&mut self, before: Sharing) {
        if let Some(open) = self.open.as_mut().filter(|open| open.reading && open.now.is_none()) {
            open.now = Some(before);
        }
    }

    fn show(&mut self, open: Open) {
        self.answers.turn();
        self.open = Some(open);
    }

    fn take_places(&mut self, answer: Result<Vec<HostMembership>, HostRefusal>) {
        let Some(open) = &mut self.open else { return };
        open.reading = false;
        match answer {
            Ok(said) => {
                let there = |place: &&Place| said.iter().any(|row| row.org == place.org && row.user.as_ref() == Some(&place.me));
                open.places = open.mine.iter().filter(there).cloned().collect();
                if let Some(first) = open.places.first().map(|place| place.org.clone()) {
                    self.choose(&first);
                }
            }
            Err(_) => open.problem = Some(SharingProblem::Away),
        }
    }

    /// What is done next goes this way to where it is decided: who acts can be
    /// somebody else than who opened it.
    pub fn through(&mut self, source: Arc<dyn SharingSource>) {
        if let Some(open) = self.open.as_mut().filter(|open| !open.busy && open.source.is_some()) {
            open.source = Some(source);
        }
    }

    /// The same for what one of the person's computers decides: it is told
    /// whether an agent asks for what is done next, or they do.
    pub fn asked_by(&mut self, agent: bool) {
        let Some(open) = self.open.as_mut().filter(|open| !open.busy) else { return };
        if let Some(source) = open.source.as_ref().and_then(|source| source.asked_by(agent)) {
            open.source = Some(source);
        }
    }

    /// Where it is to be shared, of its `places`.
    pub fn choose(&mut self, org: &OrgKey) {
        let Some(open) = self.open.as_mut().filter(|open| !open.busy) else { return };
        let Some((host, id)) = &open.own else { return };
        let Some(place) = open.places.iter().find(|place| place.org == *org) else { return };
        open.source = Some(Arc::new(OwnSharing::new(host.clone(), id, org, "")));
        open.place = Some(place.clone());
    }

    pub fn close(&mut self) {
        self.answers.turn();
        self.open = None;
    }

    pub fn sheet(&self) -> Option<&Open> {
        self.open.as_ref()
    }

    /// Takes in what has arrived. True when something changed.
    pub fn pump(&mut self) -> bool {
        let mut changed = false;
        while let Some(take) = self.answers.next() {
            take(self);
            changed = true;
        }
        changed
    }

    pub fn take_outcome(&mut self) -> Option<Outcome> {
        self.open.as_mut()?.outcome.take()
    }

    /// Asks once more who can read it, or where it could be shared.
    pub fn again(&mut self) {
        let Some(open) = self.open.as_mut().filter(|open| !open.reading && !open.busy) else { return };
        match open.own.clone().filter(|_| open.source.is_none()) {
            Some((host, _)) => self.look_around(host),
            None => self.read(),
        }
    }

    /// Where the computer that keeps it works for the same person.
    fn look_around(&mut self, host: OwnHost) {
        let Some(open) = &mut self.open else { return };
        (open.reading, open.problem) = (true, None);
        self.answers.ask(async move { host.memberships().await }, Self::take_places);
    }

    fn read(&mut self) {
        let Some(open) = &mut self.open else { return };
        let Some(source) = open.source.clone() else { return };
        open.reading = true;
        self.answers.ask(async move { source.read().await }, |readers, answer| {
            let Some(open) = &mut readers.open else { return };
            open.reading = false;
            open.problem = None;
            match answer {
                Ok(now) => open.now = now,
                Err(why) => readers.trouble(why),
            }
        });
    }

    /// Lets exactly these people read it.
    pub fn write(&mut self, change: SharingChange) {
        let Some(source) = self.begin() else { return };
        self.answers.ask(async move { source.write(&change).await }, |readers, answer| match answer {
            Ok(shared) => {
                let sharing = shared.sharing.clone();
                readers.done(Outcome::Shared(shared), sharing.map(Some));
            }
            Err(why) => readers.failed(why),
        });
    }

    /// Lets nobody else read it.
    pub fn stop(&mut self) {
        let Some(source) = self.begin() else { return };
        self.answers.ask(async move { source.stop().await }, |readers, answer| match answer {
            Ok(Ended::Now) => readers.done(Outcome::Stopped, Some(None)),
            Ok(Ended::Unsent) => readers.done(Outcome::Unsent, Some(None)),
            Ok(Ended::Later) => readers.done(Outcome::WillStop, None),
            Err(why) => readers.failed(why),
        });
    }

    /// One thing at a time is done to it. What was asked before says nothing of
    /// how it is then.
    fn begin(&mut self) -> Option<Arc<dyn SharingSource>> {
        let open = self.open.as_mut().filter(|open| !open.busy)?;
        let source = open.source.clone()?;
        self.answers.turn();
        (open.busy, open.reading) = (true, false);
        open.outcome = None;
        Some(source)
    }

    /// `now`: who can read it since, where that is known.
    fn done(&mut self, outcome: Outcome, now: Option<Option<Sharing>>) {
        let Some(open) = &mut self.open else { return };
        open.busy = false;
        match &outcome {
            // It belongs to that organization now, and to no other.
            Outcome::Shared(shared) => {
                open.waits = shared.waits;
                open.own = None;
                open.places.retain(|place| Some(place) == open.place.as_ref());
            }
            // Whoever wants to share it once more opens it once more.
            Outcome::Stopped | Outcome::Unsent => (open.source, open.waits) = (None, false),
            _ => {}
        }
        open.outcome = Some(outcome);
        if let Some(now) = now {
            (open.now, open.problem) = (now, None);
        }
    }

    fn failed(&mut self, why: SharingProblem) {
        let Some(open) = &mut self.open else { return };
        open.busy = false;
        match why {
            SharingProblem::Closed => self.trouble(why),
            SharingProblem::Outrun(now) => self.done(Outcome::Outrun, Some(Some(*now))),
            why => open.outcome = Some(Outcome::Failed(why)),
        }
    }

    fn trouble(&mut self, why: SharingProblem) {
        let Some(open) = &mut self.open else { return };
        if why == SharingProblem::Closed {
            // Nothing stays of what the person may not read.
            open.now = None;
        }
        open.problem = Some(why);
    }
}
