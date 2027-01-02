//! The end of an artifact's being shared.
//!
//! What others made of it is this computer's before it is gone there: their revisions stand in the
//! history here, and the files they put into it are files of the artifact's own agent. Then the
//! organization's server is told that nobody but its owner reads it, and is asked whether that is
//! so. Only then is the record there removed. Where one of these cannot be done now, the artifact
//! says how far it came, and it goes on by itself. That nobody else reads it waits for nothing that
//! others made: where that cannot be saved here it stays there, closed to everybody else. Its owner
//! is told that, and can do without it. What is not here in the end they are told too.

use std::collections::{BTreeMap, HashMap, HashSet};

use clarp_kernel::artifacts::history::Author;
use clarp_kernel::artifacts::shared::{Arrival, Linked};
use clarp_org::said::Named;
use clarp_org::{LinkState as State, OrgLink, Said, Upload};
use serde_json::{Value, json};
use tokio::sync::OwnedMutexGuard;

use super::access::{Reads, Rooms};
use super::settle::{Asking, Now, Settled, Step, There, Work, written};
use super::{Shared, by_hand, cards, incoming};
use crate::bound_privacy::{Change, Reader, asked_no_more};
use crate::edge::App;
use crate::library::{self, sides};
use crate::media::store_of_others;
use crate::media_manage::Denied;
use crate::org::ask::SAY_SO;
use crate::org::server::{NOT_KEPT, OrgRefusal};
use crate::org::who::Asker;

/// So often who can read it may be changed by somebody else in the middle.
const TRIES: usize = 4;
/// So many revisions are fetched and written down in one go.
const AT_ONCE: usize = 20;
/// What an end does not change.
const SEEN: &str = "What somebody has read, saved or quoted before that cannot be taken back.";

/// What others made of an artifact that is not here now that it is over there.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Missing {
    /// Files that a version here shows, and that lead nowhere from now on.
    pub files: usize,
    /// Versions that are in no history here.
    pub versions: usize,
}

impl Missing {
    /// The same in words, for its owner. `None`: nothing is missing.
    pub(super) fn words(self) -> Option<String> {
        let some = |number: usize, called: &str| match number {
            0 => None,
            1 => Some(format!("one {called}")),
            more => Some(format!("{more} {called}s")),
        };
        let all: Vec<String> = [some(self.files, "file"), some(self.versions, "version")]
            .into_iter()
            .flatten()
            .collect();
        let of_a_chat = match self.files {
            0 => "",
            _ => " A file of a chat that its agent is not in stays in that chat.",
        };
        (!all.is_empty()).then(|| {
            let all = all.join(" and ");
            format!("Of what others made of it, {all} could not be saved here.{of_a_chat}")
        })
    }
}

/// `--stop`, or `org artifact unshare`. The owner in person ends it at once, and so does an agent
/// that they told to. What an agent asks for otherwise is asked of them: it takes work away from
/// others. Of one that nobody else can read any more what is left is done, whoever asks for that.
/// `without`: what of it cannot be had is done without, which is the owner's to say too. That is a
/// question only once something is known to be missing: while others can read it an agent's word is
/// for the end alone.
pub(super) async fn asked(
    app: &App,
    asker: &Asker,
    shared: &Shared,
    link: &OrgLink,
    without: bool,
    one: OwnedMutexGuard<()>,
) -> Result<Value, OrgRefusal> {
    let asking = match without {
        true => Asking::Without,
        false => Asking::Leaving,
    };
    if crate::client_control::controlled() {
        drop(one);
        let card = asker.for_artifact_change(app);
        return if link.is_closed() {
            cards::ask_without(app, &card, shared, link).await
        } else {
            cards::ask_end(app, &card, shared, link).await
        };
    }
    if asker.0 == Reader::Owner {
        if without || !link.is_closed() {
            asker.is_confirmed(app).await?;
        }
        return ended(app, shared, link, asking, one).await;
    }
    shared.may(asker, &link.org_id)?;
    let closed = link.is_closed();
    if closed && !without {
        return ended(app, shared, link, asking, one).await;
    }
    if asker.is_told_to(app).await? {
        let asking = if closed { asking } else { Asking::Leaving };
        let mut said = ended(app, shared, link, asking, one).await?;
        let note = said["note"].as_str().unwrap_or_default();
        said["note"] = json!(format!("{note} {SAY_SO}").trim_start());
        return Ok(said);
    }
    drop(one);
    match closed {
        true => cards::ask_without(app, asker, shared, link).await,
        false => cards::ask_end(app, asker, shared, link).await,
    }
}

/// Ends it, as its owner wants, and answers how far that came. What they had been asked about that
/// on a card is asked no more: that it ends, and once all of it is over what was to be done without.
async fn ended(
    app: &App,
    shared: &Shared,
    link: &OrgLink,
    asking: Asking,
    one: OwnedMutexGuard<()>,
) -> Result<Value, OrgRefusal> {
    let work = shared.work(app);
    let settled = work.on_its_own(one, move |work| work.leave(asking));
    let settled = settled.await?;
    let said = how_far(app, shared, link, &settled)?;
    let (id, is_over) = (&shared.artifact.artifact_id, settled.link.is_none());
    asked_no_more(app, |asked| {
        matches!(asked, Change::Unshare { artifact_id, without }
            if artifact_id == id && (is_over || !without))
    })
    .await;
    Ok(said)
}

/// The same, as its owner said yes to on a card. Nobody reads an answer to that: what is left to be
/// done they are told at once.
pub(super) async fn ended_by_a_yes(
    app: &App,
    shared: &Shared,
    link: &OrgLink,
    asking: Asking,
    one: OwnedMutexGuard<()>,
) -> Result<(), OrgRefusal> {
    let work = shared.work(app);
    let settled = work.on_its_own(one, move |work| {
        let settled = work.leave(asking)?;
        if let Some(why) = &settled.waits {
            work.tells_of_the_rest(why);
        }
        Ok(settled)
    });
    how_far(app, shared, link, &settled.await?).map(|_| ())
}

/// How far the end of one came that had this link before, as whoever asked for it is told.
fn how_far(
    app: &App,
    shared: &Shared,
    before: &OrgLink,
    settled: &Settled,
) -> Result<Value, OrgRefusal> {
    let id = &shared.artifact.artifact_id;
    let mut said = by_hand::said(id, settled);
    if let Some(link) = &settled.link {
        app.org.desk().changed(id);
        if !matches!(link.state, State::Stopping { .. } | State::Beginning(_)) {
            let why = "It is still shared: while it was being ended it was opened again, from \
                       another device or in another app. End it once more if it is to be shared \
                       no more.";
            return Err(OrgRefusal::new(409, "shared_again", why));
        }
        let waits = settled.waits.as_ref();
        let waits =
            |it_is: &str| waits.map_or_else(String::new, |why| why.later(&link.org_id, it_is));
        if link.is_shared() {
            said["note"] = json!(format!("Still shared. {}", waits("Will stop")));
            return Ok(said);
        }
        let way_out = match &settled.waits {
            Some(why) => do_without(id, why),
            None => String::new(),
        };
        said["note"] = json!(format!(
            "Nobody else can read it any more. What is left of it there is still to be saved here and \
             removed. {}{way_out} {SEEN}",
            waits("That is done")
        ));
        return Ok(said);
    }
    if before.org_artifact_id.is_empty() {
        return Ok(said);
    }
    let missing = settled.missing.words();
    let mut note = missing.map_or_else(String::new, |missing| format!("{missing} "));
    if before.is_closed() && !app.org.knows(&before.org_id) {
        let org_id = &before.org_id;
        note += &format!(
            "A copy of it stays there, for you alone: this computer belongs to {org_id} no more. "
        );
    }
    said["note"] = json!(note + SEEN);
    Ok(said)
}

/// How its owner ends it where not all of it can be had, to stand after another sentence. Nothing
/// where `why` is no sign of that.
pub(super) fn do_without(id: &str, why: &OrgRefusal) -> String {
    if why.says_nothing_of_it() {
        return String::new();
    }
    format!(
        " To have it removed there without what cannot be saved: {}.",
        without_missing(id)
    )
}

/// The command of [`do_without`].
pub(super) fn without_missing(id: &str) -> String {
    format!("pod-admin org artifact unshare {id} --without-missing")
}

/// Whether nobody but its owner can read an artifact, as its server tells who can.
pub(super) fn nobody_else(sharing: &Value) -> bool {
    let owner = &sharing["owner_user_id"];
    let others = sharing["members"].as_array();
    sharing["scope"] == "private"
        && others.is_some_and(|all| all.iter().all(|one| one["user_id"] == *owner))
}

impl Work {
    /// Whether this computer belongs to the organization it is shared with.
    pub(super) fn knows(&self, now: &Now) -> bool {
        self.app.org.knows(&now.link.org_id)
    }

    /// Ends that it is shared. Where that cannot be done at all, it is shared as it was.
    pub(super) fn leave(&self, asking: Asking) -> Result<Settled, OrgRefusal> {
        let Some(now) = self.now()? else {
            return Err(by_hand::not_shared());
        };
        let before = now.link;
        let state = match &before.state {
            // There is nobody to end it for: this member cannot read it there any more.
            State::Revoked => {
                self.relink(|_| None)?;
                return Ok(Settled::default());
            }
            State::Stopping { private } => State::Stopping { private: *private },
            State::Beginning(begun) => {
                let mut begun = begun.clone();
                begun.ends = true;
                State::Beginning(begun)
            }
            _ => {
                self.can_end(&before.org_id)?;
                State::Stopping { private: false }
            }
        };
        self.relink(|now| {
            Some(OrgLink {
                state: state.clone(),
                failed: None,
                told_of: None,
                ..now.link.clone()
            })
        })?;
        let why = match self.settle(asking) {
            Ok(settled) => return Ok(settled),
            Err(why) => why,
        };
        let link = self.now()?.map(|now| now.link);
        let shared = link.as_ref().is_some_and(OrgLink::is_shared);
        if shared && !why.passing() {
            self.stays(&before)?;
            let message = format!("{} It is still shared, as it was.", why.message);
            return Err(OrgRefusal { message, ..why });
        }
        Ok(Settled {
            waits: Some(why),
            ..Settled::so_far(link, false)
        })
    }

    /// A server that cannot end it is not told to. One that cannot be asked now is, later.
    fn can_end(&self, org_id: &str) -> Result<(), OrgRefusal> {
        match self.reaches(org_id) {
            Ok(there) if !there.card.refs => Err(OrgRefusal::outdated()),
            Err(why) if !why.passing() => Err(why),
            _ => Ok(()),
        }
    }

    /// It is shared as `before`, with what was taken from there since.
    fn stays(&self, before: &OrgLink) -> Result<(), OrgRefusal> {
        self.relink(|now| {
            let mut link = OrgLink {
                failed: None,
                ..now.link.clone()
            };
            let at_it = now.link.revision == before.revision;
            if at_it && before.state != State::Live {
                link.state = before.state.clone();
            } else {
                let since = now.is_changed().then(|| now.author().to_string());
                link.accepted(now.link.revision, since.as_deref(), self.clock());
            }
            Some(link)
        })
    }

    /// One step on the way to its being shared no more.
    pub(super) fn stop(
        &self,
        now: &Now,
        private: bool,
        asking: Asking,
    ) -> Result<Step, OrgRefusal> {
        let there = match self.reaches(&now.link.org_id) {
            // This computer belongs there no more, and its owner does without what is there.
            Err(_) if private && asking == Asking::Without && !self.knows(now) => {
                self.lacks_files(now);
                self.keep(now, None)?;
                return Ok(Step::Again);
            }
            there => there?,
        };
        if !private && !there.card.refs {
            return Err(OrgRefusal::outdated());
        }
        let current = match there.source(&now.link).current() {
            Err(why) if why.no_access() => return self.is_over(now, &there),
            current => current?,
        };
        // What is a chat's has two readers and cannot be closed: it is removed at once.
        let of_a_room = current["scope"]
            .as_str()
            .is_some_and(|scope| scope.starts_with("room:"));
        let saved = self.saves(now, &there, &current, asking == Asking::Without);
        if matches!(saved, Ok(true)) {
            return Ok(Step::Again);
        }
        // Some of it is here since, also where not all of it can be.
        let Some(now) = &self.now()? else {
            return Ok(Step::Again);
        };
        if !of_a_room {
            // Who reads it does not wait for what others made to be here.
            if !private {
                return self.closes(now, &there);
            }
            let sharing = there.server.get(&sharing_of(&now.link))?;
            if !nobody_else(&sharing) {
                // Its owner has shared it again since, from another device.
                let mut link = now.link.clone();
                let since = now.is_changed().then(|| now.author().to_string());
                link.accepted(now.link.revision, since.as_deref(), self.clock());
                self.keep(now, Some(&link))?;
                return Ok(Step::Again);
            }
        }
        saved?;
        let path = format!("/v1/artifacts/{}", now.link.org_artifact_id);
        match there.server.delete(&path) {
            Err(why) if why.no_access() => {}
            removed => {
                removed?;
            }
        }
        self.is_over(now, &there)
    }

    /// Has more of what is only there be here as well: what others made, as it is there as
    /// `current`, then what this computer never heard of, and the files. `false`: all of it is.
    /// `without`: what cannot be had is left out, and all of it is here that can be.
    fn saves(
        &self,
        now: &Now,
        there: &There,
        current: &Value,
        without: bool,
    ) -> Result<bool, OrgRefusal> {
        let latest = current["revision"].as_u64();
        let latest = latest.ok_or_else(|| OrgRefusal::unreadable(there.server.base()))?;
        if latest > now.link.revision {
            let news = || self.news(now, there, current, Asking::Leaving);
            if or_without(without, news)?.is_some() {
                return Ok(true);
            }
            // One of them is in the way of the later ones. They are told one by one.
        }
        Ok(
            self.tells_all(now, there, latest, without)?
                || self.takes_files(now, there, without)?,
        )
    }

    /// From here on nobody but its owner can read it there. That is written down only once the
    /// server says so itself.
    fn closes(&self, now: &Now, there: &There) -> Result<Step, OrgRefusal> {
        let path = sharing_of(&now.link);
        for _ in 0..TRIES {
            let sharing = there.server.get(&path)?;
            let sharing_revision = sharing["sharing_revision"].as_u64();
            if nobody_else(&sharing) {
                let link = OrgLink {
                    state: State::Stopping { private: true },
                    sharing_revision: sharing_revision.unwrap_or(now.link.sharing_revision),
                    failed: None,
                    ..now.link.clone()
                };
                self.keep(now, Some(&link))?;
                return Ok(Step::Again);
            }
            let asked = json!({
                "scope": "private",
                "scope_role": "view",
                "members": [],
                "expected_sharing_revision": sharing_revision,
            });
            match there.server.put(&path, &asked) {
                Err(why) if why.code == "sharing_conflict" => {}
                closed => {
                    closed?;
                }
            }
        }
        let why = "Who can read this artifact is being changed by somebody else.";
        Err(OrgRefusal::new(503, "sharing_busy", why))
    }

    /// Nothing of it is there any more, and nothing that was fetched from there stays.
    fn is_over(&self, now: &Now, there: &There) -> Result<Step, OrgRefusal> {
        self.lacks_files(now);
        self.tells_missing(now, self.missing.get());
        there.files.forget(&now.link.org_artifact_id)?;
        there.org.shelf.forget(&now.link.org_artifact_id);
        self.keep(now, None)?;
        Ok(Step::Again)
    }

    // ---- what is only there --------------------------------------------------------------------

    /// What a revision here says, as its owner has it. `None`: it is not kept any more.
    fn said_in(&self, now: &Now, number: u64) -> Option<Said> {
        let body = |body: &_| library::kept_body(self.app.blobs.as_ref(), body);
        let books = &now.books.artifacts;
        let says = books.said_at(&self.artifact_id, number, &body)?;
        let page = says.page.as_ref();
        let page = page.and_then(|page| library::kept_page(self.app.blobs.as_ref(), page));
        Some(sides::said(&says, page))
    }

    /// Counts the files that others put into it, that a version here shows and that are only there.
    fn lacks_files(&self, now: &Now) {
        let of_it = |(org_id, artifact_id, media_id): (String, String, String)| {
            (org_id == now.link.org_id && artifact_id == now.link.org_artifact_id)
                .then_some(media_id)
        };
        let all = now.rows().filter_map(|row| self.said_in(now, row.number));
        let files = all.flat_map(|own| incoming::of_others(&own).into_iter().filter_map(of_it));
        self.missing.set(Missing {
            files: files.collect::<HashSet<String>>().len(),
            ..self.missing.get()
        });
    }

    /// Tells the revisions here that are kept nowhere but there: an older Host wrote over what
    /// others had made and knew nothing of it. Whose hand was in which of them is not known here,
    /// so they are told as others'. `latest` is the last one there. One that its server has and does
    /// not tell of is not passed over. `false`: there is none, or none more can be had.
    fn tells_all(
        &self,
        now: &Now,
        there: &There,
        latest: u64,
        without: bool,
    ) -> Result<bool, OrgRefusal> {
        let source = there.source(&now.link);
        let known: HashSet<u64> = now
            .rows()
            .filter_map(|row| row.org.as_ref())
            .filter(|org| org.artifact_id == now.link.org_artifact_id)
            .map(|org| org.revision)
            .collect();
        let is_missing = |revision: &u64| !known.contains(revision);
        let listed = or_without(without, || source.pages(usize::MAX))?;
        let (rows, whole) = listed.unwrap_or_default();
        let untold = match whole {
            true => 0,
            false => incoming::untold(latest, &known, &rows),
        };
        if untold > 0 && !without {
            return Err(OrgRefusal::unreadable(there.server.base()));
        }
        let missing: Vec<u64> = rows.keys().copied().filter(is_missing).collect();
        let rows: HashMap<u64, Value> = rows.into_iter().collect();
        let me = there.org.joined().user_id;
        let (mut told, mut texts, mut lacking) = (Linked::default(), Vec::new(), untold);
        for revision in missing {
            if told.arrivals.len() == AT_ONCE {
                break;
            }
            let nothing = Said::default();
            let made = || source.read(&source.earlier(revision)?, &nothing, &rows);
            let Some(made) = or_without(without, made)? else {
                lacking += 1;
                continue;
            };
            let own = super::names::inwards(&made.said, &nothing, &nothing, &now.link);
            let (says, page) = incoming::shown(own);
            texts.extend(page);
            told.arrivals.push(Arrival {
                says,
                author: incoming::author(&made.by, &me),
                org: Some(made.by),
                others: true,
                made_at: made.made_at,
                restored_from: None,
            });
        }
        // The last time round nothing more comes, and these are all that do not.
        self.lacks_versions(lacking);
        if told.arrivals.is_empty() {
            return Ok(false);
        }
        // What was shown until now is what is shown, whatever was found.
        let row = now.row(now.number);
        told.arrivals.push(Arrival {
            says: now.shown.says_itself(),
            org: row.and_then(|row| row.org.clone()),
            others: now.artifact.there.is_some(),
            author: row.map_or(Author::Unknown, |row| row.author.clone()),
            made_at: None,
            restored_from: None,
        });
        told.at = Some(now.number);
        told.link = Some(written(&now.link)?);
        self.write(told, texts)?;
        Ok(true)
    }

    fn lacks_versions(&self, versions: usize) {
        self.missing.set(Missing {
            versions,
            ..self.missing.get()
        });
    }

    /// Makes the files others put into it files of its own agent, in every revision that shows
    /// them. One that the server does not have any more keeps its name, and leads nowhere, as it
    /// did there. So does one of a room that this agent does not sit in: it stays in that room. One
    /// that cannot be had now keeps no other from being here. `false`: there is none, or none more
    /// can be had.
    fn takes_files(&self, now: &Now, there: &There, without: bool) -> Result<bool, OrgRefusal> {
        let reads = Reads::Inside {
            agent_id: self.holder.record.agent_id.clone(),
        };
        let rooms = || {
            let rooms = reads.rooms(&self.app, &now.link.org_id);
            self.runtime.block_on(rooms)
        };
        // Where it is not known which rooms it sits in, what was sent into one stays there.
        let rooms = or_without(without, rooms)?.unwrap_or_else(|| Rooms::These(BTreeMap::new()));
        let mut link = now.link.clone();
        let (mut again, mut texts) = (Vec::new(), Vec::new());
        let (mut lacking, mut fails) = (HashSet::new(), None::<OrgRefusal>);
        for row in now.rows() {
            let Some(own) = self.said_in(now, row.number) else {
                continue;
            };
            for (org_id, artifact_id, media_id) in incoming::of_others(&own) {
                let here = org_id == link.org_id && artifact_id == link.org_artifact_id;
                let known = link
                    .files
                    .values()
                    .any(|upload| upload.media_id == media_id);
                // A server that does not answer is not asked for all the others too.
                let silent = fails.as_ref().is_some_and(OrgRefusal::is_silence);
                if !here || known || silent || lacking.contains(&media_id) {
                    continue;
                }
                let takes = || self.takes_file((there, &rooms), &own, &media_id, &mut link);
                match or_without(without, takes) {
                    Ok(Some(())) => continue,
                    Ok(None) => {}
                    Err(why) if fails.is_none() || why.is_silence() => fails = Some(why),
                    Err(_) => {}
                }
                lacking.insert(media_id);
            }
            let taken = own.with_files(&mut |named| match named {
                Named::Through {
                    org_id,
                    artifact_id,
                    media_id,
                } if org_id == link.org_id && artifact_id == link.org_artifact_id => {
                    let mut files = link.files.iter();
                    let own = files.find(|(_, upload)| upload.media_id == media_id);
                    own.map(|(id, _)| format!("/media/{id}"))
                }
                _ => None,
            });
            if taken != own {
                let (says, page) = sides::says(taken);
                again.push((row.number, says));
                texts.extend(page);
            }
        }
        let is_more = !again.is_empty();
        if is_more {
            let told = Linked {
                at: Some(now.number),
                link: Some(written(&link)?),
                again,
                ..Linked::default()
            };
            if !self.write(told, texts)? {
                // Something else is shown by now. What came is not kept once more.
                self.has_files(&link)?;
            }
        }
        fails.map_or(Ok(is_more), Err)
    }

    /// Makes one of them a file of the artifact's agent, and writes down on the link that it is
    /// the same.
    fn takes_file(
        &self,
        (there, rooms): (&There, &Rooms),
        said: &Said,
        media_id: &str,
        link: &mut OrgLink,
    ) -> Result<(), OrgRefusal> {
        there
            .files
            .shown_by(&link.org_artifact_id, [media_id.to_owned()])?;
        let (path, came) = match there.files.get(&there.server, media_id, rooms) {
            Err(why) if why.about_the_file() => return Ok(()),
            fetched => fetched?,
        };
        let refused = |code: &str, why: &str| {
            let why = format!("A file others put into it could not be kept: {why}");
            OrgRefusal::new(503, code, why)
        };
        let not_kept = |why: &str| refused(NOT_KEPT, why);
        // One that is never taken here is not waited for.
        let not_taken = |why: &str| refused("file_not_taken", why);
        let bytes = std::fs::read(path).map_err(|why| not_kept(&why.to_string()))?;
        // An empty file is nothing to keep.
        if bytes.is_empty() {
            return Ok(());
        }
        let is_it = said.payload.get("url").and_then(Value::as_str);
        let is_it = is_it.is_some_and(|url| url.ends_with(&format!("/{media_id}")));
        let name = said.payload.get("file_name").and_then(Value::as_str);
        let name = name.filter(|_| is_it).unwrap_or(media_id);
        let kept = store_of_others(
            &self.app,
            &self.holder,
            bytes.into(),
            (name, &came.about.content_type),
            &link.org_id,
        );
        let kept = self.runtime.block_on(kept).map_err(|why| match why {
            Denied::Error(why) if why.status().is_client_error() => not_taken(why.message()),
            Denied::Error(why) => not_kept(why.message()),
            Denied::Gone { id, .. } => not_taken(&format!("{id} was removed")),
        })?;
        let upload = Upload {
            media_id: media_id.to_owned(),
            ..Upload::default()
        };
        link.files.insert(kept.asset.asset_id, upload);
        Ok(())
    }
}

/// Has something be here. `None`: it cannot be had, and its owner does without it. It is gone for
/// good after that, so it is asked for twice, and a failure that says nothing of whether it can be
/// had stays a failure.
fn or_without<T>(
    without: bool,
    mut has: impl FnMut() -> Result<T, OrgRefusal>,
) -> Result<Option<T>, OrgRefusal> {
    let does_without = |why: &OrgRefusal| without && !why.says_nothing_of_it();
    let had = match has() {
        Err(why) if does_without(&why) => has(),
        had => had,
    };
    match had {
        Err(why) if does_without(&why) => Ok(None),
        had => had.map(Some),
    }
}

/// Where its server tells who can read it.
fn sharing_of(link: &OrgLink) -> String {
    format!("/v1/artifacts/{}/sharing", link.org_artifact_id)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn an_owner_reads_how_much_is_missing_and_nothing_where_nothing_is() {
        let words = |files: usize, versions: usize| Missing { files, versions }.words();
        assert_eq!(words(0, 0), None);
        for (files, versions, said) in [
            (1, 0, "one file could"),
            (0, 1, "one version could"),
            (2, 3, "2 files and 3 versions could"),
        ] {
            let words = words(files, versions).unwrap();
            assert!(words.contains(said), "{words}");
            assert_eq!(words.contains("A file of a chat"), files > 0, "{words}");
        }
    }

    #[test]
    fn only_a_server_that_says_so_has_closed_it() {
        let sharing = |scope: &str, members: Value| json!({ "scope": scope, "owner_user_id": "usr-alice", "members": members });
        assert!(nobody_else(&sharing("private", json!([]))));
        // Some servers count the owner among those who can.
        let alice = json!([{ "user_id": "usr-alice", "role": "owner" }]);
        assert!(nobody_else(&sharing("private", alice)));
        let bob = json!([{ "user_id": "usr-bob", "role": "view" }]);
        for open in [
            sharing("private", bob),
            sharing("org", json!([])),
            sharing("group:ops", json!([])),
            sharing("private", Value::Null),
            Value::Null,
        ] {
            assert!(!nobody_else(&open), "{open}");
        }
    }
}
