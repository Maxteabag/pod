//! What others made of a shared artifact, revision by revision, as it is told here.
//!
//! The owner has their own words where the others have a mark, so nothing that arrives is written
//! down as it came: what the others changed is done to the owner's version
//! ([`Said::followed`]). A revision that is this computer's own is known by what it says, and one
//! that brought back an earlier one says what that one says here. What was changed here and is
//! not there yet goes on top.

use std::collections::HashMap;

use clarp_kernel::artifacts::history::InOrg;
use clarp_kernel::artifacts::reports::Page;
use clarp_kernel::artifacts::shared::{Arrival, Linked};
use clarp_org::link::State;
use clarp_org::{OrgLink, Said};

use super::compared::Version;
use super::incoming::{self, Revision};
use super::names;
use super::settle::{Asking, Now, There, Work, written};
use crate::org::server::OrgRefusal;

/// So many versions written here are held against one that may have been sent without an answer.
const LAST_SENT: usize = 8;

/// A version written here that the organization may have without this computer knowing.
struct Sent {
    number: u64,
    own: Said,
    whole: Said,
    shared: Said,
    /// As a Host from before this one sent it, where one may have.
    before: Option<Said>,
}

impl Sent {
    fn is(&self, made: &Said) -> bool {
        self.shared == *made || self.before.as_ref() == Some(made)
    }
}

/// What is to be written down, with the pages of it. `Err`: the places where the two do not go
/// together.
type Worked = Result<(Linked, Vec<(Page, String)>), Vec<String>>;

/// What was made there, as it is worked out one revision after the other.
pub(super) struct News<'a> {
    work: &'a Work,
    now: &'a Now,
    there: &'a There,
    asking: Asking,
    /// The last one that was taken.
    pub at: Version,
    /// Somebody else had a part in it.
    others: bool,
    /// What the organization may have from here without this computer knowing.
    sent: Vec<Sent>,
    /// What the change that waits was made from. `None`: nothing waits, or not any more.
    base: Option<Said>,
    told: Linked,
    texts: Vec<(Page, String)>,
    /// The owner's words gave way in one of them.
    gave_way: bool,
}

impl<'a> News<'a> {
    pub(super) fn new(
        work: &'a Work,
        now: &'a Now,
        there: &'a There,
        asking: Asking,
    ) -> Result<Self, OrgRefusal> {
        let at = work.at_link(now, there, None)?;
        let revision = now.link.revision;
        let made_from = now
            .link
            .pending()
            .map_or(revision, |waits| waits.base_revision);
        let base = now.is_changed().then(|| {
            let before = now.row_of(made_from).filter(|_| made_from != revision);
            let before = before.and_then(|row| work.earlier(now, row.number));
            before.map_or_else(|| at.whole.clone(), |(_, whole)| whole)
        });
        let sent = match &base {
            Some(_) => work.may_be_sent(now, there, &at.shared),
            None => Vec::new(),
        };
        let others = now.row_of(revision).is_some_and(|row| row.others);
        Ok(Self {
            work,
            now,
            there,
            asking,
            at,
            others,
            sent,
            base,
            told: Linked {
                at: Some(now.number),
                ..Linked::default()
            },
            texts: Vec::new(),
            gave_way: false,
        })
    }

    /// Takes the next one. `false`: it does not go together with what the owner has of it.
    pub(super) fn takes(&mut self, made: &Revision) -> Result<bool, OrgRefusal> {
        if self.there.is_me(&made.by.user_id) && self.is_own(made)? {
            return Ok(true);
        }
        if let Some((number, own, whole)) = self.brought_back(made) {
            self.others = self.now.row(number).is_some_and(|row| row.others);
            let version = Version {
                own,
                whole,
                shared: made.said.clone(),
                by: None,
            };
            self.arrives(made, version, Some(number));
            return Ok(true);
        }
        let followed = Said::followed(&self.at.whole, &self.at.shared, &made.said);
        // Whoever has decided does not have to hear that the two are apart.
        if !followed.alike && !self.asking.has_decided() {
            return Ok(false);
        }
        self.gave_way |= followed.gave_way;
        let whole = followed.said;
        let own = names::inwards(&whole, &self.at.own, &self.at.whole, &self.now.link);
        let version = Version {
            own: own.with_makers(&self.at.own),
            whole,
            shared: made.said.clone(),
            by: None,
        };
        self.others |= !self.there.is_me(&made.by.user_id);
        self.arrives(made, version, None);
        Ok(true)
    }

    /// Whether this is what was sent from here, and the answer never came.
    fn is_own(&mut self, made: &Revision) -> Result<bool, OrgRefusal> {
        let before = &self.at.shared;
        let first = self.told.arrivals.is_empty() && self.told.same.is_none();
        let base = match first {
            true => None,
            false => Some(self.shared_base()?),
        };
        let found = self.sent.iter().position(|sent| {
            sent.is(&made.said)
                || base.as_ref().is_some_and(|base| {
                    Said::merged(base, &sent.shared, before).as_ref() == Ok(&made.said)
                })
        });
        let Some(at) = found else {
            return Ok(false);
        };
        // The server may have put it together with what somebody else had made just before.
        let sent = &self.sent[at];
        let together = (!first || !sent.is(&made.said))
            .then(|| Said::followed(&sent.whole, &sent.shared, &made.said));
        if together.as_ref().is_some_and(|together| !together.alike) {
            return Ok(false);
        }
        let sent = self.sent.swap_remove(at);
        self.sent.clear();
        self.base = (sent.number != self.now.number).then(|| sent.whole.clone());
        let Some(together) = together else {
            self.told.same = Some((sent.number, made.by.clone()));
            self.others = self.now.row(sent.number).is_some_and(|row| row.others);
            self.at = Version {
                own: sent.own,
                whole: sent.whole,
                shared: made.said.clone(),
                by: None,
            };
            return Ok(true);
        };
        self.gave_way |= together.gave_way;
        let own = names::inwards(&together.said, &sent.own, &sent.whole, &self.now.link);
        let version = Version {
            own: own.with_makers(&sent.own),
            whole: together.said,
            shared: made.said.clone(),
            by: None,
        };
        self.others = true;
        self.arrives(made, version, None);
        Ok(true)
    }

    /// The revision the link was at when this began, as the others have it.
    fn shared_base(&self) -> Result<Said, OrgRefusal> {
        let source = self.there.source(&self.now.link);
        let revision = self.now.link.revision;
        let there = source.earlier(revision)?;
        Ok(source.read(&there, &self.at.shared, &HashMap::new())?.said)
    }

    /// The revision here that somebody brought back there, where it says the same.
    fn brought_back(&self, made: &Revision) -> Option<(u64, Said, Said)> {
        let number = self.now.row_of(made.restored_from?)?.number;
        let (own, whole) = self.work.earlier(self.now, number)?;
        let out = self
            .work
            .outgoing(self.now, self.there, &whole, Some(&made.said));
        (out.said == made.said).then_some((number, own, whole))
    }

    fn arrives(&mut self, made: &Revision, version: Version, restored_from: Option<u64>) {
        // What says the same as what stands here by itself is no more than that.
        self.others = self.others && !self.work.is_own_alone(self.now, &version.whole);
        let (says, page) = incoming::shown(version.own.clone());
        self.texts.extend(page);
        let from_here = self.work.made.borrow().clone();
        let from_here = from_here.filter(|(revision, _)| *revision == made.by.revision);
        let author = from_here.map(|(_, by)| by).unwrap_or_else(|| {
            let me = self.there.org.joined().user_id;
            incoming::author(&made.by, &me)
        });
        self.told.arrivals.push(Arrival {
            says,
            org: Some(made.by.clone()),
            others: self.others,
            author,
            made_at: made.made_at,
            restored_from,
        });
        self.at = version;
    }

    /// The last revision there that says only what was written here, where others had a part in
    /// the one that was taken last.
    fn own_revision(&self, last: u64) -> Option<u64> {
        if !self.others {
            return None;
        }
        let arrived = self.told.arrivals.iter().rev();
        let arrived = arrived.filter(|made| !made.others).find_map(|made| {
            let org = made.org.as_ref()?;
            Some(org.revision)
        });
        let was_sent = || {
            let (number, org) = self.told.same.as_ref()?;
            let row = self.now.row(*number).filter(|row| !row.others);
            row.map(|_| org.revision)
        };
        let before = || self.now.own_before(&self.now.link.org_artifact_id, last);
        Some(arrived.or_else(was_sent).unwrap_or_else(before))
    }

    /// The last revision that was taken is shown again, in the place of what was made here since.
    fn stands(&mut self) {
        let (says, page) = incoming::shown(self.at.own.clone());
        self.texts.extend(page);
        let row = self.now.row_of(self.now.link.revision);
        let (org, others, author) = match (self.at.by.clone(), row) {
            (None, Some(row)) => (row.org.clone(), row.others, row.author.clone()),
            (by, _) => {
                let by = by.unwrap_or_default();
                let others = !self.there.is_me(&by.user_id);
                let author = incoming::author(&by, &self.there.org.joined().user_id);
                (Some(by), others, author)
            }
        };
        self.told.arrivals.push(Arrival {
            says,
            org,
            others,
            author,
            made_at: None,
            restored_from: None,
        });
    }

    /// Whether the others lack something that is not taken out any more, and are to get it.
    fn lacks(&self) -> bool {
        let goes_on = self.now.link.auto_push && !self.asking.ends();
        goes_on && self.at.whole.is_to_be_put_right(&self.at.shared)
    }

    /// Puts what waits here on top of the revisions up to this one.
    pub(super) fn written(mut self, to: u64) -> Result<Worked, OrgRefusal> {
        let out = self
            .work
            .outgoing(self.now, self.there, &self.at.whole, Some(&self.at.shared));
        let mut link = OrgLink {
            taken_out: out.taken_out,
            own_revision: self.own_revision(to),
            ..self.now.link.clone()
        };
        if self.gave_way {
            link.written_over = self.now.row_of(link.revision).map(|row| row.number);
        }
        let waits = match self.base.take() {
            Some(base) => match self.on_top(&base)? {
                Ok(waits) => waits,
                Err(places) => return Ok(Err(places)),
            },
            None => false,
        };
        match (&link.state, waits) {
            (State::Stopping { .. }, _) => link.revision = to,
            (_, true) => link.follows(to),
            (_, false) => link.taken(to),
        }
        self.told.link = Some(written(&link)?);
        Ok(Ok((self.told, self.texts)))
    }

    /// Whether something waits still, after it was put together with what the others made.
    fn on_top(&mut self, base: &Said) -> Result<Result<bool, Vec<String>>, OrgRefusal> {
        let (own, whole) = self.work.shown(self.now, &self.now.link)?;
        let together = match self.asking {
            Asking::Mine => Ok(whole.clone()),
            Asking::Theirs => Ok(self.at.whole.clone()),
            Asking::Itself | Asking::ByHand => Said::merged(base, &whole, &self.at.whole),
            Asking::Leaving | Asking::Without => {
                Ok(Said::merged(base, &whole, &self.at.whole).unwrap_or_else(|_| whole.clone()))
            }
        };
        let together = match together {
            Ok(together) => together,
            Err(places) => return Ok(Err(places.into_iter().map(str::to_owned).collect())),
        };
        let nothing_came = self.told.arrivals.is_empty();
        if together == self.at.whole && !self.lacks() {
            if nothing_came && together != whole {
                self.stands();
            }
            return Ok(Ok(false));
        }
        if !nothing_came || together != whole {
            let own = names::inwards(&together, &own, &whole, &self.now.link).with_makers(&own);
            let (says, page) = incoming::shown(own);
            self.texts.extend(page);
            self.told.arrivals.push(Arrival {
                says,
                org: None,
                others: self.others && !self.work.is_own_alone(self.now, &together),
                author: self.now.author(),
                made_at: None,
                restored_from: None,
            });
        }
        Ok(Ok(true))
    }
}

impl Now {
    /// The last revision there before this one that says only what was written here. `0`: none.
    pub(super) fn own_before(&self, org_artifact_id: &str, revision: u64) -> u64 {
        let own = self.rows().filter(|row| !row.others);
        let there = own.filter_map(|row| row.org.as_ref());
        let of_it = there.filter(|org| org.artifact_id == org_artifact_id);
        let before = of_it.map(|org| org.revision).filter(|own| *own < revision);
        before.max().unwrap_or(0)
    }
}

impl Work {
    /// Whether this is what was written on this side alone.
    fn is_own_alone(&self, now: &Now, whole: &Said) -> bool {
        let own = self.sides_of(now, &now.artifact.says_itself());
        own.is_ok_and(|(_, theirs)| names::outwards(&theirs, &now.link) == *whole)
    }

    /// The organization has this revision of here, as that one there: what
    /// [`OrgLink::own_revision`] is then.
    pub(super) fn own_revision(&self, now: &Now, number: u64, there: &InOrg) -> Option<u64> {
        now.row(number).filter(|row| row.others)?;
        // What both sides of it say is the agent's own as well.
        let alone = self
            .earlier(now, number)
            .is_some_and(|(_, whole)| self.is_own_alone(now, &whole));
        (!alone).then(|| now.own_before(&there.artifact_id, there.revision))
    }

    /// What was written here since the revision the link is at, the last first: any of it may
    /// have been sent before the Host was stopped.
    fn may_be_sent(&self, now: &Now, there: &There, shared: &Said) -> Vec<Sent> {
        let since = now.row_of(now.link.revision).map(|row| row.number);
        let written = now
            .rows()
            .take_while(|row| since.is_none_or(|since| row.number > since))
            .filter(|row| row.org.is_none())
            .take(LAST_SENT);
        let sent = written.filter_map(|row| {
            let (own, whole) = self.earlier(now, row.number)?;
            let out = self.outgoing(now, there, &whole, Some(shared));
            Some(Sent {
                number: row.number,
                own,
                // Only an older Host leaves it open which revision here the last one there is.
                before: since.is_none().then(|| whole.scrubbed_before()),
                whole,
                shared: out.said,
            })
        });
        sent.collect()
    }
}
