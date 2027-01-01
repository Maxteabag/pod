//! What a shared artifact's two sides last had in common.
//!
//! Most often that is known here: the artifact's history says which of its revisions is which one
//! there. A Host from before this one wrote down only the number of what it had sent last, and it
//! took more out of that than is taken out now. So its link is compared first ([`Work::compare`]),
//! and where nobody here knows what an earlier revision said, that is worked out from what the
//! others have, with the owner's words wherever their mark stands.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::HashMap;

use clarp_kernel::artifacts::history::{InOrg, REVISION_CONFLICT};
use clarp_org::{OrgLink, Said, TakenOut};
use serde_json::Value;

use super::incoming::{self, Revision};
use super::names;
use super::settle::{Asking, Now, Step, There, Work};
use crate::org::server::OrgRefusal;

/// One revision, as each side has it.
pub(super) struct Version {
    /// As it is written here.
    pub own: Said,
    /// The same, its files by the names the organization has for them.
    pub whole: Said,
    /// As the others have it.
    pub shared: Said,
    /// Who made it, where no revision here says what this one says.
    pub by: Option<InOrg>,
}

impl Work {
    /// The revision the link is at, as both have it. `current`: what the server has now, where
    /// that is this one.
    pub(super) fn at_link(
        &self,
        now: &Now,
        there: &There,
        current: Option<&Value>,
    ) -> Result<Version, OrgRefusal> {
        let (source, revision) = (there.source(&now.link), now.link.revision);
        let known = match now.is_changed() {
            false => Some(self.shown(now, &now.link)?),
            true => now
                .row_of(revision)
                .and_then(|row| self.earlier(now, row.number)),
        };
        let asked = match current {
            Some(current) => Cow::Borrowed(current),
            None => Cow::Owned(source.earlier(revision)?),
        };
        let is_known = known.is_some();
        let (own, whole) = match known {
            Some(known) => known,
            None => self.shown(now, &now.link)?,
        };
        let rows = match current {
            None if !is_known => source.rows()?,
            _ => HashMap::new(),
        };
        let made = self.read_as_sent(now, there, &asked, &whole, &rows)?;
        let shared = made.said;
        // What could not be shown here as what it is, is known by what it is there.
        if incoming::shown_plainly(&shared) {
            let nothing = Said::default();
            return Ok(Version {
                own: names::inwards(&shared, &nothing, &nothing, &now.link),
                whole: shared.clone(),
                shared,
                by: (!is_known).then_some(made.by),
            });
        }
        if is_known && self.as_there(now, there, &whole, &shared).is_some() {
            return Ok(Version {
                own,
                whole,
                shared,
                by: None,
            });
        }
        let was = Said::followed(&whole, &whole.scrubbed_before(), &shared).said;
        Ok(Version {
            own: names::inwards(&was, &own, &whole, &now.link).with_makers(&own),
            by: (!is_known || was != whole).then_some(made.by),
            whole: was,
            shared,
        })
    }

    /// Reads a revision there that may be this one of here, as it went out: by the rules of now,
    /// or by those of a Host from before this one. A server that keeps no kind and no fields of an
    /// artifact does not say all of it, and has the rest as it was sent.
    fn read_as_sent(
        &self,
        now: &Now,
        there: &There,
        asked: &Value,
        whole: &Said,
        rows: &HashMap<u64, Value>,
    ) -> Result<Revision, OrgRefusal> {
        let mut sent = self.outgoing(now, there, whole, None).said;
        if !sent.is_told_by(asked) {
            let before = whole.scrubbed_before();
            if before.is_told_by(asked) {
                sent = before;
            }
        }
        there.source(&now.link).read(asked, &sent, rows)
    }

    /// What was taken out of this, where it is what the others have: by the rules of now, or by
    /// those of a Host from before this one.
    fn as_there(&self, now: &Now, there: &There, whole: &Said, theirs: &Said) -> Option<TakenOut> {
        let out = self.outgoing(now, there, whole, Some(theirs));
        let same = out.over(theirs, there.card).is_empty() || whole.scrubbed_before() == *theirs;
        same.then_some(out.taken_out)
    }

    /// Finds out how the two stand where nobody knows: an older Host wrote the link, or the server
    /// was set back to an earlier time. Nothing is sent by it, and nothing is taken.
    ///
    /// Where nobody changed anything here since the last one that was sent, the two go on as any
    /// others. What was changed here is a change that waits on that one. Only where the server
    /// does not have it does a person say which of the two stands.
    pub(super) fn compare(&self, now: &Now, asking: Asking) -> Result<Step, OrgRefusal> {
        let there = self.there(&now.link.org_id)?;
        let current = match there.source(&now.link).current() {
            Err(why) if why.no_access() => return self.lost(now, &there),
            current => current?,
        };
        let (_, whole) = self.shown(now, &now.link)?;
        let current = self.read_as_sent(now, &there, &current, &whole, &HashMap::new())?;
        let latest = current.by.revision;
        if let Some(taken_out) = self.as_there(now, &there, &whole, &current.said) {
            return self.goes_on(now, &whole, current, Some(taken_out));
        }
        let sent = match now.link.revision.cmp(&latest) {
            Ordering::Equal => Some(current),
            Ordering::Less => self.sent_last(now, &there, &whole)?,
            Ordering::Greater => None,
        };
        let sent = sent.filter(|sent| self.may_be_the_last(now, &there, sent));
        if let Some(sent) = sent {
            let same = self.as_there(now, &there, &whole, &sent.said);
            return self.goes_on(now, &whole, sent, same);
        }
        let link = OrgLink {
            revision: now.link.revision.min(latest),
            ..now.link.clone()
        };
        match self.apart(now, &link, latest, Vec::new()) {
            // Whoever has decided does not have to hear that the two are apart.
            Err(why) if why.code == REVISION_CONFLICT && asking.has_decided() => Ok(Step::Again),
            apart => apart,
        }
    }

    /// The revision the link names, which is not the last one there. `None`: there is none.
    fn sent_last(
        &self,
        now: &Now,
        there: &There,
        whole: &Said,
    ) -> Result<Option<Revision>, OrgRefusal> {
        let source = there.source(&now.link);
        let sent = match source.earlier(now.link.revision) {
            Err(why) if why.status == 404 => return Ok(None),
            sent => sent?,
        };
        let rows = source.rows()?;
        self.read_as_sent(now, there, &sent, whole, &rows).map(Some)
    }

    /// Whether this is the revision the link names, as far as this computer knows what it said.
    /// After a server was set back, somebody else may have made one with that number: where
    /// nothing here says what it said, it is known by who made it.
    fn may_be_the_last(&self, now: &Now, there: &There, sent: &Revision) -> bool {
        let known = now.row_of(now.link.revision);
        match known.and_then(|row| self.earlier(now, row.number)) {
            Some((_, was)) => self.as_there(now, there, &was, &sent.said).is_some(),
            None => there.is_me(&sent.by.user_id),
        }
    }

    /// What is shown here was made from this revision there, and `same`, if it is there, is what
    /// was taken out on its way: then the two say the same.
    fn goes_on(
        &self,
        now: &Now,
        whole: &Said,
        from: Revision,
        same: Option<TakenOut>,
    ) -> Result<Step, OrgRefusal> {
        // Where the others lack what is not taken out any more, they get it.
        let lacks = now.link.auto_push && whole.is_to_be_put_right(&from.said);
        match same {
            Some(taken_out) if !lacks => {
                self.accepted(now.number, from.by, &now.link, taken_out)?;
            }
            _ => {
                let mut link = now.link.clone();
                link.taken(from.by.revision);
                link.edited(&now.author().to_string(), self.clock());
                self.keep(now, Some(&link))?;
            }
        }
        Ok(Step::Again)
    }
}
