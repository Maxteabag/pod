//! What a Host from before this one left out of an artifact that others had a part in.
//!
//! Should its owner go back to such a Host, that one shows and keeps the artifact's own text alone,
//! and writes that without what others had made of it. All of it is in the history here. So once
//! this Host is back, what was shown before is shown again, with what was changed meanwhile on
//! top. That is the arithmetic of a change by the artifact's agent, who has the same text to go on
//! from ([`crate::library::sides`]), and it waits for no server.

use clarp_kernel::artifacts::history::{Author, Revision};
use clarp_kernel::artifacts::reports::Page;
use clarp_kernel::artifacts::shared::{Arrival, Linked};
use clarp_org::{LinkState as State, OrgLink, Said};

use super::settle::{Now, Work, written};
use crate::library::{self, sides};
use crate::org::server::OrgRefusal;

/// What is written of an artifact, with the texts that are kept beside it.
type Writes = (Linked, Vec<(Page, String)>);

impl Work {
    /// Goes on from what a Host from before this one wrote last. `false`: none has, or there is
    /// nothing more to be done about it.
    ///
    /// Where what it left out cannot be put back, its text was made from the last revision there
    /// that its agent has all of. What others made since comes on top of that like any news.
    pub(super) fn takes_over(&self, now: &Now) -> Result<bool, OrgRefusal> {
        if !now.books.artifacts.is_unwritten(&self.artifact_id) {
            return Ok(false);
        }
        // Where something else is shown by now, the next look begins with that.
        if let Some((linked, texts)) = self.put_back(now)? {
            self.write(linked, texts)?;
            return Ok(true);
        }
        let Some(link) = now.link.left_behind() else {
            return Ok(false);
        };
        self.keep(now, Some(&link))?;
        Ok(true)
    }

    /// `None`: it left nothing out, it has sent its own over that, or the two do not go together.
    fn put_back(&self, now: &Now) -> Result<Option<Writes>, OrgRefusal> {
        let Some(shown) = now.rows().next().filter(|row| row.others) else {
            return Ok(None);
        };
        let Some((known, others)) = now.last_from_there() else {
            return Ok(None);
        };
        let goes_on = !matches!(now.link.state, State::Beginning(_) | State::Revoked);
        if !goes_on || now.link.revision > known {
            return Ok(None);
        }
        let own = now.rows().find(|row| !row.others);
        let (Some(before), Some(was_shown)) = (
            own.and_then(|row| self.says(now, row)),
            self.says(now, shown),
        ) else {
            return Ok(None);
        };
        let Ok((itself, _)) = self.sides_of(now, &now.artifact.says_itself()) else {
            return Ok(None);
        };
        let itself = itself.for_others();
        let Ok(together) = Said::merged(&before.for_others(), &itself, &was_shown) else {
            return Ok(None);
        };
        // Nothing was changed: then it is what it was, by whoever made it.
        let (org, author) = match together == was_shown {
            true => (shown.org.clone(), shown.author.clone()),
            false => (None, Author::Unknown),
        };
        let link = OrgLink {
            revision: known,
            own_revision: others.then(|| now.own_before(&now.link.org_artifact_id, known)),
            state: match now.link.state {
                State::Stopping { private } => State::Stopping { private },
                _ => State::Uncompared { conflict: None },
            },
            ..now.link.clone()
        };
        // What says the same as what stands here by itself is no more than that.
        let apart = together.clone().for_others() != itself;
        let (says, page) = sides::says(together);
        let linked = Linked {
            at: Some(now.number),
            link: Some(written(&link)?),
            arrivals: vec![Arrival {
                says,
                org,
                others: apart,
                author,
                made_at: None,
                restored_from: None,
            }],
            ..Linked::default()
        };
        Ok(Some((linked, page.into_iter().collect())))
    }

    /// What this revision here says, as it is written here.
    fn says(&self, now: &Now, row: &Revision) -> Option<Said> {
        let body = |body: &_| library::kept_body(self.app.blobs.as_ref(), body);
        let book = &now.books.artifacts;
        let says = book.said_at(&self.artifact_id, row.number, &body)?;
        self.sides_of(now, &says).ok().map(|(own, _)| own)
    }
}

impl Now {
    /// The last revision there that this computer knows of, and whether others had a part in it.
    fn last_from_there(&self) -> Option<(u64, bool)> {
        self.rows().find_map(|row| {
            let org = row.org.as_ref()?;
            let is_it = org.artifact_id == self.link.org_artifact_id;
            is_it.then_some((org.revision, row.others))
        })
    }
}
