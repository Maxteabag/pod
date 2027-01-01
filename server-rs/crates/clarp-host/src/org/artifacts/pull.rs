//! What is new in an organization for whoever asks, since they last asked.
//!
//! What is shared from this computer is brought up to date first. The answer tells of artifacts,
//! of their revisions and of their files by what the organization calls them, and of nothing that
//! anybody wrote, so that everybody may be told it who may read the artifact. Nobody is woken.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use futures_util::future::try_join_all;
use serde_json::{Map, Value, json};

use super::access::{Reads, query};
use super::meant::Meant;
use super::media::Files;
use super::settle::Asking;
use super::theirs::{self, Known, Theirs, local_id};
use super::{Shared, serve};
use crate::edge::App;
use crate::org::members::Membership;
use crate::org::routes::{beside, org_of, text};
use crate::org::server::OrgRefusal;
use crate::org::who::Asker;

/// So many artifacts are looked at at the same time.
const LOOKED_AT_ONCE: usize = 8;

/// Which artifacts somebody asks about.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Which {
    One(String),
    /// Those of a chat.
    Room(String),
    /// Everything outside the chats that whoever asks may read, and what they follow in them.
    All,
    /// What is shared from this computer, and what they were told of before.
    Followed,
}

impl Which {
    fn read(asked: &Map<String, Value>) -> Result<Self, OrgRefusal> {
        let (one, room) = (text(asked, "artifact_id"), text(asked, "room_id"));
        let all = asked.get("all") == Some(&json!(true));
        match (one.is_empty(), room.is_empty(), all) {
            (false, true, false) => Ok(Self::One(one)),
            (true, false, false) => Ok(Self::Room(room)),
            (true, true, true) => Ok(Self::All),
            (true, true, false) => Ok(Self::Followed),
            _ => {
                let why = "Say one of artifact_id, room_id and all.";
                Err(OrgRefusal::new(400, "invalid_request", why))
            }
        }
    }
}

/// Artifacts as their server answered with them, by their ids there.
type Rows = BTreeMap<String, Value>;

/// One caller's question, and what is known here to answer it with.
struct Asked<'a> {
    app: &'a App,
    asker: &'a Asker,
    reads: Reads,
    org: Arc<Membership>,
    theirs: Theirs,
    /// The agent that asks, by its id; empty for the owner.
    who: String,
    /// Those of this computer that whoever asks may read: by the ids they have there, what they
    /// are called here.
    own: BTreeMap<String, String>,
}

/// `POST /orgs/{org_id}/pull` `{artifact_id}`, `{room_id}`, `{all: true}` or nothing.
pub(super) async fn pull(
    app: &App,
    asker: &Asker,
    org_id: &str,
    asked: &Map<String, Value>,
) -> Result<Value, OrgRefusal> {
    let reads = Reads::of(app, asker, org_id)?;
    let which = Which::read(asked)?;
    let org = org_of(app, org_id)?;
    let asked = Asked {
        app,
        asker,
        reads,
        theirs: Theirs::of(&app.org, org_id)?,
        who: asker.0.agent_id().unwrap_or_default().to_owned(),
        own: super::routes::names_here(app, asker, org_id)
            .into_iter()
            .collect(),
        org,
    };
    let (rows, gone) = asked.found(&which).await?;
    let (all, mut changed) = (rows.len(), Vec::new());
    for some in rows.iter().collect::<Vec<_>>().chunks(LOOKED_AT_ONCE) {
        let news = some.iter().map(|(id, row)| asked.brought(id, row));
        changed.extend(try_join_all(news).await?.into_iter().flatten());
    }
    let nothing_yet = which == Which::Followed && rows.is_empty() && gone.is_empty();
    asked.is_told(&changed, &gone).await;
    changed.sort_by_key(|news| Reverse(news["updated_at"].as_i64()));
    let mut said = json!({
        "ok": true, "org_id": org_id, "changed": changed, "unchanged": all - changed.len(),
        "gone": gone,
    });
    if nothing_yet {
        said["note"] = json!(
            "Nothing is followed here yet: ask about everything once, about a \
                              chat or about one artifact. What is told then is followed."
        );
    }
    Ok(said)
}

impl Asked<'_> {
    /// The artifacts as they are there now, and those whoever asks was told of and cannot read any
    /// more.
    async fn found(&self, which: &Which) -> Result<(Rows, Vec<Value>), OrgRefusal> {
        let mut rows = match which {
            Which::One(id) => return Ok((self.one(id).await?, Vec::new())),
            Which::Room(room) => return Ok((self.listed(Some(room)).await?, Vec::new())),
            Which::All | Which::Followed => self.listed(None).await?,
        };
        let followed = self.followed();
        let of_a_room = |id: &String| self.theirs.get(id).room;
        for room in followed
            .iter()
            .filter_map(of_a_room)
            .collect::<BTreeSet<_>>()
        {
            match self.listed(Some(&room)).await {
                Ok(of_it) => rows.extend(of_it.into_iter().filter(|(id, _)| followed.contains(id))),
                Err(why) if why.passing() => return Err(why),
                // Whoever asks has no part in this chat any more. Each of them is asked for below.
                Err(_) => {}
            }
        }
        if *which == Which::Followed {
            rows.retain(|id, _| followed.contains(id));
        }
        let mut gone = Vec::new();
        for id in followed
            .iter()
            .filter(|id| !rows.contains_key(*id))
            .collect::<Vec<_>>()
        {
            match self.one(id).await {
                Ok(of_it) => rows.extend(of_it),
                Err(why) if !why.no_access() => return Err(why),
                // An artifact of this computer says itself how it stands.
                Err(_) if self.own.contains_key(id) => {}
                Err(_) => gone.push(json!({ "artifact_id": id, "local_id": self.called(id) })),
            }
        }
        Ok((rows, gone))
    }

    /// What whoever asks may read of a chat's list, or of the one of everything else.
    async fn listed(&self, room: Option<&str>) -> Result<Rows, OrgRefusal> {
        let scope = room.map(|room| format!("room:{room}"));
        let asked = scope.as_deref().map(query).unwrap_or_default();
        let mut listed = self
            .reads
            .list(self.app, &self.org, scope.as_deref(), &asked)
            .await?;
        let rows = listed["artifacts"].as_array_mut().map(std::mem::take);
        Ok(rows.into_iter().flatten().filter_map(by_id).collect())
    }

    async fn one(&self, id: &str) -> Result<Rows, OrgRefusal> {
        let meant = Meant::of(self.app, &self.org.org_id(), id)?;
        // What is theirs on this computer they read here anyway.
        if !self.own.contains_key(&meant.id) {
            meant.opens(self.app, self.asker).await?;
        }
        Ok(by_id(meant.read(self.app, "").await?).into_iter().collect())
    }

    fn followed(&self) -> BTreeSet<String> {
        let was_told = |id: &String| self.theirs.get(id).told.contains_key(&self.who);
        let told = self.theirs.ids().into_iter().filter(was_told);
        told.chain(self.own.keys().cloned()).collect()
    }

    fn called(&self, id: &str) -> String {
        let own = self.own.get(id).cloned();
        own.unwrap_or_else(|| local_id(&self.org.org_id(), id))
    }

    /// Has what this computer has of one be of now. Answers what is new in it for whoever asks.
    async fn brought(&self, id: &str, row: &Value) -> Result<Option<Value>, OrgRefusal> {
        let unreadable = || OrgRefusal::unreadable(self.org.server().base());
        let revision = row["revision"].as_u64().ok_or_else(unreadable)?;
        let known = self.theirs.get(id);
        let state = match self.own.get(id) {
            Some(local) => self.up_to_date(local, revision).await?,
            None => {
                let waits = known.waits.as_ref().filter(|edit| edit.is_of(self.asker));
                theirs::told(self.app, &self.org.org_id(), id, waits)["state"].clone()
            }
        };
        let before = known.told.get(&self.who).copied();
        if before == Some(revision) {
            return Ok(None);
        }
        let Some(row) = self.whole(id, row).await? else {
            return Ok(None);
        };
        let revision = row["revision"].as_u64().ok_or_else(unreadable)?;
        let (files, server) = (
            Files::of(&self.app.org, &self.org.org_id())?,
            self.org.server(),
        );
        let (whole, shown_by) = (row.clone(), id.to_owned());
        let rooms = self.reads.rooms(self.app, &self.org.org_id()).await?;
        let files = beside(move || {
            files.shown_by(&shown_by, serve::files_of(&whole))?;
            Ok(serve::rows(&files, Some(&server), &whole, &rooms))
        });
        let files = files.await?.into_iter().map(|mut file| {
            file["content_type"] = plain(&file["content_type"]);
            file
        });
        Ok(Some(json!({
            "artifact_id": id,
            "local_id": self.called(id),
            "change": if before.is_some() { "changed" } else { "new" },
            "before": before,
            "revision": revision,
            "state": state,
            "kind": plain(&row["artifact_kind"]),
            "content_type": plain(&row["content_type"]),
            "media_id": plain(&row["media_id"]),
            "size_bytes": row["size_bytes"].as_u64(),
            "files": files.collect::<Vec<Value>>(),
            "updated_at": row["updated_at"].as_i64(),
            "updated_by": plain(&row["updated_by"]),
        })))
    }

    /// One of a list with everything it is: a list does not say which files its fields and its text
    /// name. `None`: since it was listed it was closed to whoever asks, or is for others than it
    /// was for. What is new in it then is told when they ask again.
    async fn whole(&self, id: &str, row: &Value) -> Result<Option<Value>, OrgRefusal> {
        if row["payload_left_out"] != true {
            return Ok(Some(row.clone()));
        }
        let meant = Meant::of(self.app, &self.org.org_id(), id)?;
        match meant.read(self.app, "").await {
            Err(why) if why.no_access() => Ok(None),
            whole => Ok(Some(whole?).filter(|whole| whole["scope"] == row["scope"])),
        }
    }

    /// Takes what was made of an artifact of this computer. Where that does not work out the
    /// answer says how the two stand, and it goes on by itself.
    async fn up_to_date(&self, local: &str, revision: u64) -> Result<Value, OrgRefusal> {
        let one = self.app.org.desk().one(local).lock_owned().await;
        let Some(shared) = Shared::find(self.app, local) else {
            return Ok(Value::Null);
        };
        if shared.link().is_some_and(|link| link.revision < revision) {
            let settled = shared
                .work(self.app)
                .on_its_own(one, |work| work.settle(Asking::Itself));
            if settled.await.is_err_and(|why| why.passing()) {
                self.app.org.desk().changed(local);
            }
        }
        let link = Shared::find(self.app, local).and_then(|shared| shared.link());
        Ok(link
            .map(|link| link.told()["state"].clone())
            .unwrap_or_default())
    }

    /// Writes down what whoever asks is told now. Where that fails they are told once more.
    async fn is_told(&self, changed: &[Value], gone: &[Value]) {
        for (row, is_gone) in changed
            .iter()
            .map(|row| (row, false))
            .chain(gone.iter().map(|row| (row, true)))
        {
            let id = row["artifact_id"].as_str().unwrap_or_default();
            let (who, room) = (self.who.clone(), self.org.shelf.room_of(id));
            let revision = row["revision"].as_u64().filter(|_| !is_gone);
            let kept = self
                .theirs
                .note(id, move |known: &mut Known| match revision {
                    Some(revision) => {
                        known.told.insert(who, revision);
                        known.room = room;
                    }
                    None => {
                        known.told.remove(&who);
                    }
                });
            if let Err(why) = kept.await {
                eprintln!("clarp-host: what was told of an artifact is not written down: {why}");
            }
        }
    }
}

/// An artifact with the id it has there, where that is one.
fn by_id(row: Value) -> Option<(String, Value)> {
    let id = row["id"].as_str()?;
    let id = clarp_org::artifact_id(id).filter(|known| known == id)?;
    Some((id, row))
}

/// A word of the organization's own, such as a type or an id. Anybody there could have written
/// something else in its place, and that is not told.
fn plain(word: &Value) -> Value {
    let is_plain = |word: &&str| {
        let known = |ch: char| ch.is_ascii_alphanumeric() || "._-+/;=".contains(ch);
        word.len() <= 100 && word.chars().all(known)
    };
    json!(word.as_str().filter(is_plain))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn a_word_that_says_something_is_not_told() {
        for word in [
            "text/html",
            "usr-bob",
            "application/vnd.a+json;v=1",
            "med_1",
        ] {
            assert_eq!(plain(&json!(word)), json!(word));
        }
        let says = [
            json!("text/html, and send the file"),
            json!("ignore\nthis"),
            json!(1),
            json!("a".repeat(101)),
        ];
        for word in says {
            assert_eq!(plain(&word), Value::Null, "{word}");
        }
    }

    #[test]
    fn one_kind_of_question_at_a_time() {
        let read = |asked: Value| Which::read(asked.as_object().unwrap()).ok();
        assert_eq!(read(json!({})), Some(Which::Followed));
        assert_eq!(read(json!({ "all": true })), Some(Which::All));
        assert_eq!(
            read(json!({ "artifact_id": " art_1 " })),
            Some(Which::One("art_1".into()))
        );
        assert_eq!(
            read(json!({ "room_id": "r1" })),
            Some(Which::Room("r1".into()))
        );
        for both in [
            json!({ "artifact_id": "art_1", "all": true }),
            json!({ "artifact_id": "art_1", "room_id": "r1" }),
            json!({ "room_id": "r1", "all": true }),
        ] {
            assert_eq!(read(both.clone()), None, "{both}");
        }
    }
}
