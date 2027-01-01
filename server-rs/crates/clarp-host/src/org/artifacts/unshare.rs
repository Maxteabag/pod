//! The end of an artifact's being shared.
//!
//! What others made of it is this computer's before it is gone there: their revisions stand in the
//! history here, and the files they put into it are files of the artifact's own agent. Then the
//! organization's server is told that nobody but its owner reads it, and is asked whether that is
//! so. Only then is the record there removed. Where one of these cannot be done now, the artifact
//! says how far it came, and it goes on by itself. That nobody else reads it waits for nothing that
//! others made: where that cannot be saved here it stays there, closed to everybody else.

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
use crate::bound_privacy::Reader;
use crate::edge::App;
use crate::library::{self, sides};
use crate::media::store_of_others;
use crate::media_manage::Denied;
use crate::org::server::OrgRefusal;
use crate::org::who::Asker;

/// So often who can read it may be changed by somebody else in the middle.
const TRIES: usize = 4;
/// So many revisions are fetched and written down in one go.
const AT_ONCE: usize = 20;
/// What an end does not change.
const SEEN: &str = "What somebody has read, saved or quoted before that cannot be taken back.";

/// `--stop`, or `org artifact unshare`. The owner in person ends it at once. What an agent asks
/// for is asked of them: it takes work away from others.
pub(super) async fn asked(
    app: &App,
    asker: &Asker,
    shared: &Shared,
    link: &OrgLink,
    one: OwnedMutexGuard<()>,
) -> Result<Value, OrgRefusal> {
    if asker.0 == Reader::Owner {
        return ended(app, shared, link, one).await;
    }
    drop(one);
    shared.may(asker, &link.org_id)?;
    cards::ask_end(app, asker, shared, link).await
}

/// Ends it, as its owner wants, and answers how far that came.
pub(super) async fn ended(
    app: &App,
    shared: &Shared,
    link: &OrgLink,
    one: OwnedMutexGuard<()>,
) -> Result<Value, OrgRefusal> {
    let id = &shared.artifact.artifact_id;
    let was_there = !link.org_artifact_id.is_empty();
    let settled = shared.work(app).on_its_own(one, Work::leave).await?;
    let mut said = by_hand::said(id, &settled);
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
        said["note"] = json!(format!(
            "Nobody else can read it any more. What is left of it there is still to be saved here and \
             removed. {} {SEEN}",
            waits("That is done")
        ));
        return Ok(said);
    }
    if was_there {
        said["note"] = json!(SEEN);
    }
    Ok(said)
}

/// Whether nobody but its owner can read an artifact, as its server tells who can.
fn nobody_else(sharing: &Value) -> bool {
    let owner = &sharing["owner_user_id"];
    let others = sharing["members"].as_array();
    sharing["scope"] == "private"
        && others.is_some_and(|all| all.iter().all(|one| one["user_id"] == *owner))
}

impl Work {
    /// Ends that it is shared. Where that cannot be done at all, it is shared as it was.
    pub(super) fn leave(&self) -> Result<Settled, OrgRefusal> {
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
        let why = match self.settle(Asking::Leaving) {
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
    pub(super) fn stop(&self, now: &Now, private: bool) -> Result<Step, OrgRefusal> {
        let there = self.reaches(&now.link.org_id)?;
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
        match self.saves(now, &there, &current) {
            Ok(true) => return Ok(Step::Again),
            Ok(false) => {}
            // That nobody else reads it does not wait for that.
            Err(_) if !private && !of_a_room => return self.closes(now, &there),
            Err(why) => return Err(why),
        }
        if !of_a_room {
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
    fn saves(&self, now: &Now, there: &There, current: &Value) -> Result<bool, OrgRefusal> {
        let latest = current["revision"].as_u64();
        let latest = latest.ok_or_else(|| OrgRefusal::unreadable(there.server.base()))?;
        if latest > now.link.revision {
            self.news(now, there, current, Asking::Leaving)?;
            return Ok(true);
        }
        Ok(self.tells_all(now, there)? || self.takes_files(now, there)?)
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
        there.files.forget(&now.link.org_artifact_id)?;
        there.org.shelf.forget(&now.link.org_artifact_id);
        self.keep(now, None)?;
        Ok(Step::Again)
    }

    // ---- what is only there --------------------------------------------------------------------

    /// Tells the revisions here that are kept nowhere but there: an older Host wrote over what
    /// others had made and knew nothing of it. Whose hand was in which of them is not known here,
    /// so they are told as others'. `false`: there is none.
    fn tells_all(&self, now: &Now, there: &There) -> Result<bool, OrgRefusal> {
        let source = there.source(&now.link);
        let known: HashSet<u64> = now
            .rows()
            .filter_map(|row| row.org.as_ref())
            .filter(|org| org.artifact_id == now.link.org_artifact_id)
            .map(|org| org.revision)
            .collect();
        let rows: BTreeMap<u64, Value> = source.all_rows()?;
        let missing = rows.keys().filter(|revision| !known.contains(revision));
        let missing: Vec<u64> = missing.copied().take(AT_ONCE).collect();
        if missing.is_empty() {
            return Ok(false);
        }
        let rows: HashMap<u64, Value> = rows.into_iter().collect();
        let me = there.org.joined().user_id;
        let (mut told, mut texts) = (Linked::default(), Vec::new());
        for revision in missing {
            let made = source.read(&source.earlier(revision)?, &Said::default(), &rows)?;
            let nothing = Said::default();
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

    /// Makes the files others put into it files of its own agent, in every revision that shows
    /// them. One that the server does not have any more keeps its name, and leads nowhere, as it
    /// did there. So does one of a room that this agent does not sit in: it stays in that room.
    /// `false`: there is none.
    fn takes_files(&self, now: &Now, there: &There) -> Result<bool, OrgRefusal> {
        let reads = Reads::Inside {
            agent_id: self.holder.record.agent_id.clone(),
        };
        let rooms = reads.rooms(&self.app, &now.link.org_id);
        let rooms = self.runtime.block_on(rooms)?;
        let mut link = now.link.clone();
        let (mut again, mut texts) = (Vec::new(), Vec::new());
        for row in now.rows() {
            let body = |body: &_| library::kept_body(self.app.blobs.as_ref(), body);
            let books = &now.books.artifacts;
            let Some(says) = books.said_at(&self.artifact_id, row.number, &body) else {
                continue;
            };
            let page = says.page.as_ref();
            let page = page.and_then(|page| library::kept_page(self.app.blobs.as_ref(), page));
            let own = sides::said(&says, page);
            for (org_id, artifact_id, media_id) in incoming::of_others(&own) {
                let here = org_id == link.org_id && artifact_id == link.org_artifact_id;
                let known = link
                    .files
                    .values()
                    .any(|upload| upload.media_id == media_id);
                if here && !known {
                    let taken = self.takes_file((there, &rooms), &own, &media_id, &mut link);
                    // What is here already is not kept once more when it goes on.
                    if taken.is_err() {
                        self.has_files(&link)?;
                    }
                    taken?;
                }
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
        if again.is_empty() {
            return Ok(false);
        }
        let told = Linked {
            at: Some(now.number),
            link: Some(written(&link)?),
            again,
            ..Linked::default()
        };
        self.write(told, texts)?;
        Ok(true)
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
        let not_kept = |why: String| {
            let why = format!("A file others put into it could not be kept: {why}");
            OrgRefusal::new(503, "not_kept", why)
        };
        let bytes = std::fs::read(path).map_err(|why| not_kept(why.to_string()))?;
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
            Denied::Error(why) => not_kept(why.message().to_owned()),
            Denied::Gone { id, .. } => not_kept(format!("{id} was removed")),
        })?;
        let upload = Upload {
            media_id: media_id.to_owned(),
            ..Upload::default()
        };
        link.files.insert(kept.asset.asset_id, upload);
        Ok(())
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
