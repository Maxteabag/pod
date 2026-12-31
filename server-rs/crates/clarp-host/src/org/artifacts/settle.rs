//! Brings a shared artifact here and the organization's record of it together.
//!
//! First comes what others made there: each revision is told in the artifact's own history, with
//! the owner's words where the others have a mark. Then goes what was changed here, on top of
//! that. All of it is arithmetic ([`clarp_org::Said`]): no agent is asked, and none is told.
//!
//! Each step is worked out from what is shown here when it begins, and is written only while that
//! is still shown. Whatever stops the Host in between, the link says how far it came. What was
//! sent and never answered is known by what it says: it is taken for this computer's own, and not
//! sent again.

use std::collections::HashMap;
use std::sync::Arc;

use clarp_kernel::artifacts::Artifact;
use clarp_kernel::artifacts::Why;
use clarp_kernel::artifacts::history::{self as revisions, Author, InOrg, REVISION_CONFLICT};
use clarp_kernel::artifacts::reports::Page;
use clarp_kernel::artifacts::shared::{Linked, Says};
use clarp_org::link::{Conflict, State};
use clarp_org::{OrgLink, Said, Scrub, TakenOut};
use serde_json::{Value, json};
use tokio::runtime::Handle;
use tokio::sync::OwnedMutexGuard;

use super::incoming::{self, Source};
use super::media::Files;
use super::news::News;
use super::outgoing::{self, Outgoing, Way};
use super::{crosses, names, no_such_artifact};
use crate::edge::App;
use crate::fleet::Member;
use crate::library::sides;
use crate::library::{self, Books, Want};
use crate::org::members::Membership;
use crate::org::routes::{beside, org_of};
use crate::org::server::{Card, OrgRefusal, Server};

/// So many revisions are written down in one go.
const AT_ONCE: u64 = 20;
/// So often what is worked out may turn out to be of before, until it is left for another time.
const ROUNDS: usize = 200;
/// The longest name an organization's server takes for an agent.
const AGENT_NAME_MOST: usize = 80;

/// For whom, and to what end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Asking {
    /// It is kept up to date.
    Itself,
    /// Somebody wants what was changed here to be there now.
    ByHand,
    /// What is shown here stands, over what others made.
    Mine,
    /// What the others made stands.
    Theirs,
    /// It is to be shared no more: all of it is kept here, and what is shown here stands where the
    /// two do not go together.
    Leaving,
}

/// How the two stand after that.
#[derive(Debug, Clone, Default)]
pub(super) struct Settled {
    pub link: Option<OrgLink>,
    /// Something of this computer's went there.
    pub sent: bool,
}

/// What one step came to.
pub(super) enum Step {
    /// Something was written down: there may be more.
    Again,
    Sent,
    Done,
}

/// A shared artifact, and what is needed to work on it. Only for a thread that may wait: it asks
/// the organization's server, reads the disk and has the artifact's agent write.
pub(super) struct Work {
    pub app: App,
    pub runtime: Handle,
    pub holder: Arc<Member>,
    pub artifact_id: String,
}

/// The artifact and its link as they stand when a step begins.
pub(super) struct Now {
    pub books: Arc<Books>,
    pub artifact: Artifact,
    /// As its owner is shown it.
    pub shown: Artifact,
    /// The number of the revision that is shown.
    pub number: u64,
    pub link: OrgLink,
}

/// The organization, as this artifact's work reaches it.
pub(super) struct There {
    pub org: Arc<Membership>,
    pub server: Server,
    pub card: Card,
    pub files: Files,
}

/// One revision, as each side has it.
pub(super) struct Version {
    /// As it is written here.
    pub own: Said,
    /// The same, its files by the names the organization has for them.
    pub whole: Said,
    /// As the others have it.
    pub shared: Said,
}

impl Now {
    /// The revisions here, the last first.
    pub(super) fn rows(&self) -> impl Iterator<Item = &revisions::Revision> {
        self.books
            .artifacts
            .rows(&self.artifact.artifact_id)
            .iter()
            .rev()
    }

    pub(super) fn row(&self, number: u64) -> Option<&revisions::Revision> {
        self.rows().find(|row| row.number == number)
    }

    /// Who wrote what is shown.
    pub(super) fn author(&self) -> Author {
        self.row(self.number)
            .map(|row| row.author.clone())
            .unwrap_or_default()
    }

    /// The last revision here that is this one there.
    pub(super) fn row_of(&self, revision: u64) -> Option<&revisions::Revision> {
        let is =
            |org: &InOrg| org.artifact_id == self.link.org_artifact_id && org.revision == revision;
        self.rows().find(|row| row.org.as_ref().is_some_and(is))
    }

    /// Whether what is shown was changed here since the revision the link is at.
    pub(super) fn is_changed(&self) -> bool {
        match self.link.state {
            State::Live | State::Revoked | State::Beginning(_) => false,
            State::Sending(_) | State::Conflict(..) | State::Uncompared { .. } => true,
            State::Stopping { .. } => {
                let row = self.row_of(self.link.revision);
                row.is_none_or(|row| row.number != self.number)
            }
        }
    }
}

impl There {
    pub(super) fn source<'a>(&'a self, link: &'a OrgLink) -> Source<'a> {
        Source {
            server: &self.server,
            files: &self.files,
            artifact_id: &link.org_artifact_id,
        }
    }

    pub(super) fn is_me(&self, user_id: &str) -> bool {
        self.org.joined().user_id == user_id
    }
}

impl Work {
    pub(super) fn clock(&self) -> i64 {
        self.app.clock.now_ms()
    }

    /// The artifact as it is now. `None`: it is gone, or not shared.
    pub(super) fn now(&self) -> Result<Option<Now>, OrgRefusal> {
        let mut view = self.holder.agent.view();
        if view.books.history_unread {
            self.runtime.block_on(self.holder.agent.queue())?;
            view = self.holder.agent.view();
        }
        let books = view.books.clone();
        let Some(artifact) = books.artifacts.get(&self.artifact_id).cloned() else {
            return Ok(None);
        };
        let link = artifact.org_sync.clone();
        let Some(link) = link.and_then(|link| serde_json::from_value(link).ok()) else {
            return Ok(None);
        };
        let shown = artifact.as_shown().into_owned();
        let number = books.artifacts.current_revision(&shown);
        Ok(Some(Now {
            books,
            artifact,
            shown,
            number,
            link,
        }))
    }

    /// Does this on a thread that may wait, and lets nobody else at how the artifact is shared
    /// until it is through, also where whoever asked for it is gone by then.
    pub(super) async fn on_its_own<T: Send + 'static>(
        self,
        one: OwnedMutexGuard<()>,
        work: impl FnOnce(&Self) -> Result<T, OrgRefusal> + Send + 'static,
    ) -> Result<T, OrgRefusal> {
        beside(move || {
            let _one = one;
            work(&self)
        })
        .await
    }

    /// The way to the organization of a link, while this artifact may go there.
    pub(super) fn there(&self, org_id: &str) -> Result<There, OrgRefusal> {
        // The agent may have come to work for somebody else since.
        if let Some(refused) = crosses(&self.holder.record, org_id) {
            return Err(refused);
        }
        self.reaches(org_id)
    }

    /// The way to an organization, whoever the artifact's agent works for by now: what was shared
    /// there can always be taken back.
    pub(super) fn reaches(&self, org_id: &str) -> Result<There, OrgRefusal> {
        let org = org_of(&self.app, org_id)?;
        Ok(There {
            server: org.server(),
            card: org.card()?,
            files: Files::of(&self.app.org, org_id)?,
            org,
        })
    }

    /// Writes down what became of it. `false`: something else is shown by now than `linked` was
    /// worked out from, and nothing was written.
    pub(super) fn write(
        &self,
        linked: Linked,
        texts: Vec<(Page, String)>,
    ) -> Result<bool, OrgRefusal> {
        let want = Want::Linked {
            artifact_id: self.artifact_id.clone(),
            linked: Box::new(linked),
            texts,
        };
        match self.runtime.block_on(self.holder.agent.artifact(want))? {
            Ok(_) => Ok(true),
            Err(refused) => match refused.why {
                Why::Revision { code, .. } if code == REVISION_CONFLICT => Ok(false),
                _ => Err(no_such_artifact()),
            },
        }
    }

    /// Writes down how the two stand, and nothing else. `false`: nothing was written, for something
    /// else is shown by now than `now` shows. Whoever changed it has marked the link by that, and
    /// one that was worked out before would take the mark away.
    pub(super) fn keep(&self, now: &Now, link: Option<&OrgLink>) -> Result<bool, OrgRefusal> {
        let linked = Linked {
            at: Some(now.number),
            link: link.map(written).transpose()?,
            ..Linked::default()
        };
        self.write(linked, Vec::new())
    }

    /// Changes something about how the two stand, whatever is shown by then.
    pub(super) fn relink(
        &self,
        change: impl Fn(&Now) -> Option<OrgLink>,
    ) -> Result<(), OrgRefusal> {
        for _ in 0..ROUNDS {
            let Some(now) = self.now()? else {
                return Ok(());
            };
            let link = change(&now);
            if link.as_ref() == Some(&now.link) || self.keep(&now, link.as_ref())? {
                return Ok(());
            }
        }
        Err(too_fast())
    }

    /// Goes on until there is nothing left to do, and writes down why where it cannot.
    pub(super) fn settle(&self, asking: Asking) -> Result<Settled, OrgRefusal> {
        let done = self.settle_on(asking);
        let failed = done.as_ref().err().map(|why| why.code.clone());
        if failed.as_deref() != Some(REVISION_CONFLICT) {
            self.relink(|now| {
                let failed = failed.clone();
                Some(OrgLink {
                    failed,
                    ..now.link.clone()
                })
            })?;
        }
        done
    }

    fn settle_on(&self, asking: Asking) -> Result<Settled, OrgRefusal> {
        let mut sent = false;
        for _ in 0..ROUNDS {
            let Some(now) = self.now()? else {
                return Ok(Settled { link: None, sent });
            };
            let step = match &now.link.state {
                State::Revoked => Step::Done,
                State::Beginning(begun) => self.begin(&now, begun)?,
                State::Stopping { private } => self.stop(&now, *private)?,
                State::Uncompared { .. } => self.compare(&now)?,
                State::Live | State::Sending(_) | State::Conflict(..) => {
                    // What was decided is done once: then it is as any other change.
                    let asking = if sent { Asking::Itself } else { asking };
                    self.further(&now, asking)?
                }
            };
            match step {
                Step::Again => {}
                Step::Sent => {
                    sent = true;
                    let now = self.now()?.map(|now| now.link);
                    if let Some(link) = now.filter(|link| link.state == State::Live) {
                        let link = Some(link);
                        return Ok(Settled { link, sent });
                    }
                }
                Step::Done => {
                    let link = Some(now.link);
                    return Ok(Settled { link, sent });
                }
            }
        }
        Err(too_fast())
    }

    fn further(&self, now: &Now, asking: Asking) -> Result<Step, OrgRefusal> {
        let there = self.there(&now.link.org_id)?;
        let current = match there.source(&now.link).current() {
            Err(why) if why.no_access() => return self.lost(now, &there),
            current => current?,
        };
        let latest = current["revision"].as_u64();
        let latest = latest.ok_or_else(|| OrgRefusal::unreadable(there.server.base()))?;
        if latest < now.link.revision {
            // The server was set back to an earlier time. What the two say is compared anew.
            let link = OrgLink {
                state: State::Uncompared { conflict: None },
                ..now.link.clone()
            };
            self.keep(now, Some(&link))?;
            return Ok(Step::Again);
        }
        let waits = now.link.pending();
        let decided = match asking {
            Asking::Mine => matches!(now.link.state, State::Conflict(..)),
            Asking::Theirs => waits.is_some(),
            Asking::Itself | Asking::ByHand | Asking::Leaving => false,
        };
        // An agent goes on from what it wrote itself, whatever others made of that since.
        let from_before = waits.is_some_and(|waits| waits.base_revision != now.link.revision);
        if latest > now.link.revision || decided || from_before {
            return self.news(now, &there, &current, asking);
        }
        match now.link.state {
            State::Sending(_) if now.link.auto_push || asking != Asking::Itself => {
                self.send(now, &there, &current)
            }
            State::Conflict(..) => Err(apart_from(&self.artifact_id, &now.link)),
            _ => Ok(Step::Done),
        }
    }

    /// This member cannot read it any more. What is written here stays, and nothing of what was
    /// fetched from there does.
    pub(super) fn lost(&self, now: &Now, there: &There) -> Result<Step, OrgRefusal> {
        there.files.forget(&now.link.org_artifact_id)?;
        let link = OrgLink {
            state: State::Revoked,
            failed: None,
            ..now.link.clone()
        };
        self.keep(now, Some(&link))?;
        Ok(Step::Again)
    }

    // ---- what the two say ----------------------------------------------------------------------

    fn page(&self, says: &Says) -> Result<Option<String>, OrgRefusal> {
        let Some(page) = &says.page else {
            return Ok(None);
        };
        let kept = library::kept_page(self.app.blobs.as_ref(), page);
        kept.map(Some).ok_or_else(|| {
            let why = "The report's page is no longer on this computer.";
            OrgRefusal::new(409, "file_gone", why)
        })
    }

    /// What this says, as it is written here, and what of it is for others.
    pub(super) fn sides_of(&self, now: &Now, says: &Says) -> Result<(Said, Said), OrgRefusal> {
        let page = self.page(says)?;
        let own = sides::said(says, page.clone());
        let theirs = outgoing::for_others(says, page, &now.books.media);
        Ok((own, theirs))
    }

    /// What is shown here: as it is written, and by the names the organization has for its files.
    pub(super) fn shown(&self, now: &Now, link: &OrgLink) -> Result<(Said, Said), OrgRefusal> {
        let (own, theirs) = self.sides_of(now, &now.shown.says_itself())?;
        Ok((own, names::outwards(&theirs, link)))
    }

    /// What a revision here says, both ways. `None`: this computer does not have it any more.
    pub(super) fn earlier(&self, now: &Now, number: u64) -> Option<(Said, Said)> {
        let body = |body: &_| library::kept_body(self.app.blobs.as_ref(), body);
        let says = now
            .books
            .artifacts
            .said_at(&self.artifact_id, number, &body)?;
        let (own, theirs) = self.sides_of(now, &says).ok()?;
        Some((own, names::outwards(&theirs, &now.link)))
    }

    /// The revision the link is at, as both have it. `current`: what the server has now, where
    /// that is this one.
    pub(super) fn at_link(
        &self,
        now: &Now,
        there: &There,
        current: Option<&Value>,
    ) -> Result<Version, OrgRefusal> {
        let revision = now.link.revision;
        let kept = match now.is_changed() {
            false => Some(self.shown(now, &now.link)?),
            true => now
                .row_of(revision)
                .and_then(|row| self.earlier(now, row.number)),
        };
        let source = there.source(&now.link);
        let before = match &kept {
            Some((_, whole)) => self.outgoing(now, there, whole, None).said,
            None => Said::default(),
        };
        let asked = match current {
            Some(_) => None,
            None => Some(source.earlier(revision)?),
        };
        let asked = current.or(asked.as_ref()).unwrap_or(&Value::Null);
        let shared = source.read(asked, &before, &HashMap::new())?.said;
        // What could not be shown here as what it is, is known by what it is there.
        let kept = kept.filter(|_| !incoming::shown_plainly(&shared));
        let (own, whole) = kept.unwrap_or_else(|| {
            let own = names::inwards(&shared, &Said::default(), &Said::default(), &now.link);
            (own, shared.clone())
        });
        Ok(Version { own, whole, shared })
    }

    pub(super) fn scrub(&self, now: &Now, there: &There) -> Scrub {
        if now.link.by_owner && there.org.keeps_contact_details() {
            Scrub::AllButContactDetails
        } else {
            Scrub::Everything
        }
    }

    /// `whole` as it goes there, where the others have `known` now.
    pub(super) fn outgoing(
        &self,
        now: &Now,
        there: &There,
        whole: &Said,
        known: Option<&Said>,
    ) -> Outgoing {
        Outgoing::of(whole, &now.link, self.scrub(now, there), known)
    }

    // ---- what was made there -------------------------------------------------------------------

    /// Takes the next revisions that were made there, and puts what waits here on top.
    pub(super) fn news(
        &self,
        now: &Now,
        there: &There,
        current: &Value,
        asking: Asking,
    ) -> Result<Step, OrgRefusal> {
        let latest = current["revision"].as_u64().unwrap_or(now.link.revision);
        let to = latest.min(now.link.revision + AT_ONCE);
        let source = there.source(&now.link);
        let rows = source.rows()?;
        let mut news = News::new(self, now, there, asking)?;
        for revision in now.link.revision + 1..=to {
            let earlier = match revision == latest {
                true => None,
                false => Some(source.earlier(revision)?),
            };
            let said = earlier.as_ref().unwrap_or(current);
            let made = source.read(said, &news.at.shared, &rows)?;
            if !news.takes(&made)? {
                return self.apart(now, &now.link, latest, vec!["content".to_owned()]);
            }
        }
        match news.written(to)? {
            Ok((linked, texts)) => {
                self.write(linked, texts)?;
                Ok(Step::Again)
            }
            Err(places) => self.apart(now, &now.link, latest, places),
        }
    }

    /// The two do not go together. What is shown here stays, and a person says what is to stand.
    fn apart(
        &self,
        now: &Now,
        link: &OrgLink,
        theirs: u64,
        places: Vec<String>,
    ) -> Result<Step, OrgRefusal> {
        let conflict = Conflict {
            org_revision: theirs,
            places,
        };
        let mut link = link.clone();
        link.conflicted(&now.author().to_string(), self.clock(), conflict);
        // What was written meanwhile may go together with theirs.
        if link != now.link && !self.keep(now, Some(&link))? {
            return Ok(Step::Again);
        }
        Err(apart_from(&self.artifact_id, &link))
    }

    // ---- what goes there -----------------------------------------------------------------------

    /// Brings the files of what is shown there, and writes down what they are called before
    /// anything names them. Answers the link with them.
    pub(super) fn bring(&self, now: &Now, way: &Way<'_>) -> Result<OrgLink, OrgRefusal> {
        let mut link = now.link.clone();
        let (_, theirs) = self.sides_of(now, &now.shown.says_itself())?;
        let brought = way.bring_files(&theirs, &mut link);
        // What did get there is not sent once more, whatever became of the rest.
        self.has_files(&link)?;
        brought.map(|()| link)
    }

    /// Writes down which files of it the organization has, as this link says.
    pub(super) fn has_files(&self, link: &OrgLink) -> Result<(), OrgRefusal> {
        self.relink(|now| {
            let files = link.files.clone();
            Some(OrgLink {
                files,
                ..now.link.clone()
            })
        })
    }

    /// The way there for what the artifact is made of, which has or gets this scope.
    pub(super) fn way<'a>(&'a self, now: &'a Now, there: &'a There, scope: &Value) -> Way<'a> {
        Way {
            server: &there.server,
            card: there.card,
            blobs: self.app.blobs.as_ref(),
            published: &now.books.media,
            scrub: self.scrub(now, there),
            chat: outgoing::chat_of(scope),
        }
    }

    /// Sends what is shown here on top of the revision the organization has, which is the one it
    /// was made from.
    fn send(&self, now: &Now, there: &There, current: &Value) -> Result<Step, OrgRefusal> {
        let at = self.at_link(now, there, Some(current))?;
        let way = self.way(now, there, &current["scope"]);
        let link = self.bring(now, &way)?;
        let (_, whole) = self.shown(now, &link)?;
        let out = Outgoing::of(&whole, &link, self.scrub(now, there), Some(&at.shared));
        let mut fields = out.over(&at.shared, there.card);
        if fields.is_empty() {
            // The others have it already, or it says nothing they could see.
            let by = there
                .source(&link)
                .read(current, &at.shared, &HashMap::new())?
                .by;
            self.accepted(now.number, by, &link, out.taken_out)?;
            return Ok(Step::Sent);
        }
        way.fits(&fields)?;
        way.as_file(&mut fields)?;
        let author = now.author();
        if there.card.refs {
            fields.insert("on_conflict".to_owned(), json!("merge"));
            fields.extend(named_as_agent(&author));
        }
        let path = format!("/v1/artifacts/{}", link.org_artifact_id);
        let answer = there
            .server
            .put_over(&path, &Value::Object(fields), link.revision);
        let made = match answer {
            Err(why) if why.no_access() => return self.lost(now, there),
            Err(why) if why.code == REVISION_CONFLICT => return self.overtaken(now, &why),
            made => made?,
        };
        let together = !made["merged_from"].is_null() || !made["replaced_revision"].is_null();
        if made["revision"].as_u64() == Some(link.revision + 1) && !together {
            let by = self.by_me(there, &link, link.revision + 1, &author);
            self.accepted(now.number, by, &link, out.taken_out)?;
        }
        // Where somebody was faster, what the two came to is read as it is there.
        Ok(Step::Sent)
    }

    /// Somebody else was faster by a moment. Their revision is read first, unless the server knows
    /// already that the two do not go together.
    fn overtaken(&self, now: &Now, why: &OrgRefusal) -> Result<Step, OrgRefusal> {
        let theirs = why.more.get("current_revision").and_then(Value::as_u64);
        let places = why.more.get("conflicts").and_then(Value::as_array);
        match (theirs, places) {
            (Some(theirs), Some(places)) => {
                let places = places.iter().filter_map(Value::as_str);
                self.apart(now, &now.link, theirs, places.map(str::to_owned).collect())
            }
            _ => Ok(Step::Again),
        }
    }

    pub(super) fn by_me(&self, there: &There, link: &OrgLink, revision: u64, by: &Author) -> InOrg {
        let joined = there.org.joined();
        InOrg {
            artifact_id: link.org_artifact_id.clone(),
            revision,
            user_id: joined.user_id,
            name: joined.display_name,
            agent: match by {
                Author::Agent(name) => name.clone(),
                Author::Human | Author::Unknown => String::new(),
            },
        }
    }

    /// The organization has what this revision here says. What was written since waits on that.
    pub(super) fn accepted(
        &self,
        number: u64,
        by: InOrg,
        sent: &OrgLink,
        taken_out: TakenOut,
    ) -> Result<(), OrgRefusal> {
        // Its owner took it back before it was known to be there: it ends there.
        let ends = matches!(&sent.state, State::Beginning(begun) if begun.ends);
        for _ in 0..ROUNDS {
            let Some(now) = self.now()? else {
                return Ok(());
            };
            let since = (now.number != number).then(|| now.author().to_string());
            let mut link = OrgLink {
                org_artifact_id: sent.org_artifact_id.clone(),
                files: sent.files.clone(),
                taken_out: taken_out.clone(),
                ..now.link
            };
            link.accepted(by.revision, since.as_deref(), self.clock());
            if ends {
                link.state = State::Stopping { private: false };
            }
            let linked = Linked {
                at: Some(now.number),
                link: Some(written(&link)?),
                same: Some((number, by.clone())),
                ..Linked::default()
            };
            if self.write(linked, Vec::new())? {
                return Ok(());
            }
        }
        Err(too_fast())
    }

    /// An older Host wrote the link, or the server was set back. Where the two say the same they
    /// go on as any other; where they do not, a person says which is to stand. Nothing is sent.
    fn compare(&self, now: &Now) -> Result<Step, OrgRefusal> {
        let there = self.there(&now.link.org_id)?;
        let source = there.source(&now.link);
        let current = match source.current() {
            Err(why) if why.no_access() => return self.lost(now, &there),
            current => current?,
        };
        let (_, whole) = self.shown(now, &now.link)?;
        let out = self.outgoing(now, &there, &whole, None);
        let theirs = source.read(&current, &out.said, &HashMap::new())?;
        if out.over(&theirs.said, there.card).is_empty() {
            self.accepted(now.number, theirs.by, &now.link, out.taken_out)?;
            return Ok(Step::Again);
        }
        let revision = theirs.by.revision;
        let link = OrgLink {
            revision: now.link.revision.min(revision),
            ..now.link.clone()
        };
        self.apart(now, &link, revision, Vec::new())
    }
}

/// The field an agent of this computer is named to the others in. A person is known to them by the
/// sign-in.
pub(super) fn named_as_agent(by: &Author) -> Option<(String, Value)> {
    let Author::Agent(name) = by else {
        return None;
    };
    let name: String = name.chars().take(AGENT_NAME_MOST).collect();
    Some(("updated_by_agent".to_owned(), json!(name)))
}

fn too_fast() -> OrgRefusal {
    let why = "The artifact changes faster than it can be sent. It is tried again later.";
    OrgRefusal::new(503, "artifact_busy", why)
}

pub(super) fn written(link: &OrgLink) -> Result<Value, OrgRefusal> {
    serde_json::to_value(link).map_err(|why| OrgRefusal::new(500, "not_kept", why.to_string()))
}

/// What whoever asks for more is told while a person has not said which of the two is to stand.
pub(super) fn apart_from(id: &str, link: &OrgLink) -> OrgRefusal {
    let State::Conflict(_, conflict) = &link.state else {
        return OrgRefusal::new(409, REVISION_CONFLICT, "The artifact was changed there.");
    };
    let (org, theirs) = (&link.org_id, conflict.org_revision);
    let why = format!(
        "This artifact was changed here and in the organization {org} (revision {theirs}), and the \
         two do not go together. Both are kept. If what is shown here is to stand: pod-admin org \
         artifact sync {id} --over. If theirs is: pod-admin org artifact sync {id} --theirs."
    );
    OrgRefusal::new(409, REVISION_CONFLICT, why)
        .with("current_revision", theirs)
        .with("conflicts", json!(conflict.places))
        .with("org_sync", link.told())
}
