//! What happens in an organization, for whoever waits for it: the owner, or an agent in a turn of
//! its owner's.
//!
//! An agent reads this with everything it has in its hands. So it is told which artifact and which
//! revision, which chat and which message, and who made it by the id that the organization's server
//! gave them ([`News`]). No name, title or word that anybody there wrote is in it: to read those,
//! one asks for the artifact, which comes marked as what others wrote.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, Query, State};
use clarp_org::follow::To;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::time::{Instant, timeout_at};

use super::routes::{there, what};
use crate::edge::{ApiError, App};
use crate::org::artifacts::{self, Reads};
use crate::org::lately::Heard;
use crate::org::listener::News;
use crate::org::members::Membership;
use crate::org::rooms;
use crate::org::routes::{beside, org_of};
use crate::org::server::OrgRefusal;
use crate::org::who::{Asker, Wants};

/// The longest one question waits for something to happen. Whoever waits longer asks again.
pub(crate) const WAIT_MOST: u64 = 25;

#[derive(Deserialize)]
pub(super) struct Asked {
    /// The place in the organization's stream after which it is asked. Without one it is now.
    after: Option<u64>,
    /// How many seconds to wait where nothing happened yet.
    wait: Option<u64>,
    #[serde(default)]
    artifact_id: String,
    #[serde(default)]
    room_id: String,
    #[serde(default)]
    scope: String,
}

/// `GET /orgs/{org_id}/changes?artifact_id=|room_id=|scope=&after=&wait=`: what happened there
/// after a place in the organization's stream, as soon as something did. `at` is the place to ask
/// after next, `missed` says that something before it is not known here any more, and
/// `listening` whether the organization is heard now.
pub(super) async fn changes(
    State(app): State<App>,
    Path(org_id): Path<String>,
    Query(asked): Query<Asked>,
    asker: Asker,
) -> Result<Json<Value>, ApiError> {
    asker.may(&app, Wants::Out(&org_id))?;
    let org = org_of(&app, &org_id)?;
    let mut watched = Watched {
        reads: Reads::of(&app, &asker, &org_id)?,
        app: &app,
        org,
        of: None,
        group: None,
    };
    if let Some(to) = what(&asked.artifact_id, &asked.room_id, &asked.scope)? {
        watched.named(&asker, to, asked.after.is_some()).await?;
    }
    let until = Instant::now() + Duration::from_secs(asked.wait.unwrap_or(0).min(WAIT_MOST));
    Ok(Json(watched.next(asked.after, until).await?))
}

/// What somebody waits for.
struct Watched<'a> {
    app: &'a App,
    org: Arc<Membership>,
    reads: Reads,
    /// `None`: everything there that they may read.
    of: Option<To>,
    /// The group whose chat that is, where it is one's.
    group: Option<String>,
}

impl Watched<'_> {
    /// Has it be about this, where that is for whoever asks. `goes_on`: they asked about it before.
    /// An artifact that is gone since is told of as gone, and not refused.
    async fn named(&mut self, asker: &Asker, to: To, goes_on: bool) -> Result<(), OrgRefusal> {
        let (app, org) = (self.app, &self.org);
        let (org_id, agent) = (org.org_id(), asker.agent(app));
        let to = match (to, &agent) {
            (To::Artifact(id), _) => {
                To::Artifact(artifacts::meant(app, asker, &org_id, &id, goes_on).await?)
            }
            (to, Some(agent)) => there(app, org, agent, to).await?,
            (to, None) => to,
        };
        self.group = match (&to, &agent) {
            (To::Room(room_id), Some(agent)) => {
                let seat = rooms::seat_in(app, &org_id, room_id, &agent.record.agent_id).await?;
                seat.and_then(|seat| seat.group_slug)
            }
            (To::Room(room_id), None) => {
                let (server, id) = (org.server(), room_id.clone());
                let room = beside(move || rooms::known(&server, &id)).await?;
                room["group_slug"].as_str().map(str::to_owned)
            }
            _ => None,
        };
        self.of = Some(to);
        Ok(())
    }

    async fn next(&self, after: Option<u64>, until: Instant) -> Result<Value, OrgRefusal> {
        let org_id = self.org.org_id();
        let mut lately = self.org.lately.subscribe();
        let mut at = after.unwrap_or_else(|| lately.borrow().at());
        loop {
            let (heard, missed, now, listening) = {
                let lately = lately.borrow_and_update();
                (
                    lately.after(at),
                    lately.misses(at),
                    lately.at(),
                    lately.listens(),
                )
            };
            let changes = self.told(&heard).await?;
            at = at.max(now);
            if !changes.is_empty() || missed || Instant::now() >= until {
                return Ok(json!({
                    "org_id": org_id, "changes": changes, "at": at, "missed": missed,
                    "listening": listening,
                }));
            }
            // That the time is up is seen above.
            let _ = timeout_at(until, lately.changed()).await;
            if self.org.has_left() {
                return Err(OrgRefusal::not_joined(&org_id));
            }
        }
    }

    /// What of this whoever waits is told of. What they may read decides it, and what they named.
    async fn told(&self, heard: &[Heard]) -> Result<Vec<Value>, OrgRefusal> {
        let mut told = Vec::new();
        // In a burst most of it is about the same few.
        let mut open: BTreeMap<&str, bool> = BTreeMap::new();
        for one in heard {
            let is_for = match &one.news {
                News::Message { room_id, .. }
                | News::Transcript { room_id, .. }
                | News::Recording { room_id, .. } => self.hears(room_id).await?,
                News::Gone { id } => self.had(id, one).await?,
                News::Artifact { id, .. } | News::Access { id } => match open.get(id.as_str()) {
                    Some(known) => *known,
                    None => {
                        let reads = self.reads(id).await?;
                        open.insert(id, reads);
                        reads
                    }
                },
            };
            if is_for {
                told.push(row(one));
            }
        }
        Ok(told)
    }

    /// Whether they are told of what is said in a room.
    async fn hears(&self, room_id: &str) -> Result<bool, OrgRefusal> {
        let asked = match &self.of {
            None => true,
            Some(To::Room(room)) => room == room_id,
            Some(To::Artifact(_) | To::Scope(_)) => false,
        };
        Ok(asked && self.reads.hears(self.app, &self.org, room_id).await?)
    }

    /// Whether they are told of an artifact that is there.
    async fn reads(&self, id: &str) -> Result<bool, OrgRefusal> {
        if matches!(&self.of, Some(To::Artifact(named)) if named != id) {
            return Ok(false);
        }
        let named = self.of.as_ref().map(|to| (to, self.group.as_deref()));
        artifacts::is_among(self.app, &self.org, &self.reads, id, named).await
    }

    /// Whether they are told that one is gone. Nobody can ask about it any more: what decides is
    /// where it was, as far as that was known here.
    async fn had(&self, id: &str, heard: &Heard) -> Result<bool, OrgRefusal> {
        let is_named = match (&self.of, &heard.was) {
            (Some(To::Artifact(named)), _) => named == id,
            (Some(to), Some(was)) => was.is_among(id, to, self.group.as_deref()),
            (Some(_), None) => false,
            (None, _) => true,
        };
        Ok(is_named
            && match &heard.was {
                Some(was) => self.reads.had(self.app, &self.org, was).await?,
                // Whoever names it knows of it.
                None => self.reads == Reads::Everything || self.of.is_some(),
            })
    }
}

/// One thing that happened, by ids and numbers.
fn row(heard: &Heard) -> Value {
    let mut row = match &heard.news {
        News::Artifact {
            id,
            revision,
            new,
            by,
            room_id,
        } => json!({
            "change": if *new { "created" } else { "updated" }, "artifact_id": id,
            "revision": revision, "updated_by": by, "room_id": room_id,
        }),
        News::Access { id } => json!({ "change": "access", "artifact_id": id }),
        News::Gone { id } => json!({ "change": "gone", "artifact_id": id }),
        News::Message { room_id, seq } => {
            json!({ "change": "message", "room_id": room_id, "seq": seq })
        }
        News::Transcript { room_id, call_id } => {
            json!({ "change": "transcript", "room_id": room_id, "call_id": call_id })
        }
        News::Recording { room_id, call_id } => {
            json!({ "change": "recording", "room_id": room_id, "call_id": call_id })
        }
    };
    if let Some(row) = row.as_object_mut() {
        row.retain(|_, value| !value.is_null());
        row.insert("at".to_owned(), json!(heard.at));
    }
    row
}
