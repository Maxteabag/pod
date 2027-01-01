//! Which of an organization's artifacts somebody may read here.
//!
//! This computer is signed in as its owner, and what that sign-in can read is no measure of what
//! an agent may. So the Host decides, and it does so before it asks the organization's server for
//! anything of the artifact. The owner reads what they can read there. An agent that works for
//! the organization reads the same, but for what belongs to a chat: that is for those who sit in
//! it, all of it or what came since they were let in, as it was chosen for them. An agent of the
//! owner's own reads what is published for everybody there or for a group, and that only where the
//! organization leaves it to its members and the owner has not turned it off.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use clarp_org::follow::{Placed, To};
use serde_json::Value;

use super::held;
use crate::bound_privacy::Reader;
use crate::edge::App;
use crate::org::members::Membership;
use crate::org::rooms::{self, Seat};
use crate::org::routes::beside;
use crate::org::server::{About, OrgRefusal};
use crate::org::who::{Asker, Wants};

/// Where an artifact is kept. That it is a chat's, and which one's, never changes; under which
/// other scope it is may, and this is what it was when it was last heard of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::org) struct Place {
    scope: String,
    /// The chat it was made in, where it was in one.
    from_room: Option<String>,
    created_at: i64,
}

impl Place {
    pub(super) fn of(artifact: &Value) -> Option<Self> {
        Some(Self {
            scope: artifact["scope"].as_str()?.to_owned(),
            from_room: artifact["source_room_id"].as_str().map(str::to_owned),
            // One that does not say when it was made was made before anybody was let in.
            created_at: artifact["created_at"].as_i64().unwrap_or(0),
        })
    }

    /// The chat it belongs to, where it is one's.
    fn room(&self) -> Option<&str> {
        self.scope.strip_prefix("room:")
    }

    /// Whether the artifact with this id, which is kept here, is among what `to` names. `group` is
    /// the group whose chat that is ([`To::has`]).
    pub(in crate::org) fn is_among(&self, id: &str, to: &To, group: Option<&str>) -> bool {
        let placed = Placed {
            id,
            scope: &self.scope,
            from_room: self.from_room.as_deref(),
        };
        to.has(&placed, group)
    }
}

/// Where the artifacts of one organization are kept there, as far as was heard of them.
#[derive(Debug, Default)]
pub(in crate::org) struct Shelf(Mutex<HashMap<String, Place>>);

impl Shelf {
    /// An artifact, or a row of a list, as its server answered with it.
    pub(super) fn is_at(&self, id: &str, artifact: &Value) {
        if let Some(place) = Place::of(artifact) {
            held(&self.0).insert(id.to_owned(), place);
        }
    }

    pub(super) fn forget(&self, id: &str) {
        held(&self.0).remove(id);
    }

    pub(in crate::org) fn place(&self, id: &str) -> Option<Place> {
        held(&self.0).get(id).cloned()
    }

    /// The chat it belongs to, as far as is known.
    pub(super) fn room_of(&self, id: &str) -> Option<String> {
        self.place(id)?.room().map(str::to_owned)
    }

    pub(super) fn takes(&self, listed: &Value) {
        for row in listed["artifacts"].as_array().into_iter().flatten() {
            if let Some(id) = row["id"].as_str() {
                self.is_at(id, row);
            }
        }
    }
}

/// What of an organization's artifacts somebody may read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::org) enum Reads {
    /// All that this computer's sign-in can: the owner.
    Everything,
    /// That, and of a chat what this agent was let in for.
    Inside { agent_id: String },
    /// What is published for everybody there, or for a group.
    Published,
}

/// The rooms whose files somebody may have. What was sent into a room stays that room's, whichever
/// artifact shows it, and this computer's own sign-in opens more rooms than any one agent sits in,
/// and more of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::org) enum Rooms {
    /// Every one the sign-in opens.
    All,
    /// These, each from when on.
    These(BTreeMap<String, i64>),
}

impl Rooms {
    /// Those of an agent with these seats.
    pub(in crate::org) fn of<'a>(seats: impl IntoIterator<Item = &'a Seat>) -> Self {
        let from = |seat: &Seat| (seat.room_id.clone(), seat.reads_since());
        Self::These(seats.into_iter().map(from).collect())
    }

    /// Whether they may have this file: it was sent into no room, or into one of these since then.
    /// Where its server does not say when that was, the room decides alone.
    pub(super) fn open(&self, file: &About) -> bool {
        let (Self::These(rooms), Some(room)) = (self, &file.room) else {
            return true;
        };
        let from = rooms.get(room);
        from.is_some_and(|from| file.sent_ms.is_none_or(|sent| sent >= *from))
    }

    /// Takes out of an artifact that was copied from a chat where in which one it lies there, for
    /// whoever is not in it. Its server tells this computer as soon as one of the agents here sits
    /// there, and does not know which of them asks. Whose chat it was, everybody is told.
    pub(super) fn keep_to(&self, artifact: &mut Value) {
        let Self::These(rooms) = self else {
            return;
        };
        let Some(Value::Object(from)) = artifact.get_mut("copied_from") else {
            return;
        };
        let room = from.get("room_id").and_then(Value::as_str);
        if room.is_none_or(|room| !rooms.contains_key(room)) {
            let places = ["room_id", "artifact_id", "revision"];
            from.extend(places.map(|name| (name.to_owned(), Value::Null)));
        }
    }
}

/// Whether something under this scope is published, and not a member's own or a chat's.
fn is_published(scope: &str) -> bool {
    scope == "org" || scope.starts_with("group:")
}

pub(super) fn no_such_artifact() -> OrgRefusal {
    let why = "There is no such artifact in the organization.";
    OrgRefusal::new(404, "artifact_not_found", why)
}

/// Asks for a list, and remembers where everything on it is kept. `asked` are the fields of the
/// query: none for everything outside of the chats.
pub(super) async fn listed(org: &Arc<Membership>, asked: String) -> Result<Value, OrgRefusal> {
    let of = org.clone();
    beside(move || {
        let listed = of.server().artifacts(&asked)?;
        of.shelf.takes(&listed);
        Ok(listed)
    })
    .await
}

/// What a chat has, as far as this member may read it.
pub(super) async fn in_room(org: &Arc<Membership>, room: &str) -> Result<Value, OrgRefusal> {
    listed(org, query(&format!("room:{room}"))).await
}

/// What is asked for the list of what is kept under a scope.
pub(super) fn query(scope: &str) -> String {
    let mut asked = url::form_urlencoded::Serializer::new(String::new());
    asked.append_pair("scope", scope).finish()
}

impl Reads {
    pub(in crate::org) fn of(app: &App, asker: &Asker, org_id: &str) -> Result<Self, OrgRefusal> {
        asker.may(app, Wants::Published(org_id))?;
        Ok(match &asker.0 {
            Reader::Agent { agent_id, .. } if asker.may(app, Wants::Out(org_id)).is_ok() => {
                Self::Inside {
                    agent_id: agent_id.clone(),
                }
            }
            Reader::Agent { .. } => Self::Published,
            _ => Self::Everything,
        })
    }

    /// The seats this one has in the rooms of an organization.
    async fn seats(&self, app: &App, org_id: &str) -> Result<Vec<Seat>, OrgRefusal> {
        let Self::Inside { agent_id } = self else {
            return Ok(Vec::new());
        };
        let mut seats = rooms::seats(app).await?;
        seats.retain(|seat| seat.org_id == org_id && seat.agent_id == *agent_id);
        Ok(seats)
    }

    /// The rooms of an organization whose files this one may have.
    pub(super) async fn rooms(&self, app: &App, org_id: &str) -> Result<Rooms, OrgRefusal> {
        Ok(self.with_seats(&self.seats(app, org_id).await?))
    }

    fn with_seats(&self, seats: &[Seat]) -> Rooms {
        match self {
            Self::Everything => Rooms::All,
            _ => Rooms::of(seats),
        }
    }

    /// Whether this one may read an artifact there, by the id it has there. The server is asked
    /// for nothing of it: at most what there is.
    pub(super) async fn opens(
        &self,
        app: &App,
        org: &Arc<Membership>,
        id: &str,
    ) -> Result<bool, OrgRefusal> {
        match self {
            Self::Everything => Ok(true),
            // Its owner may have closed it a moment ago.
            Self::Published => {
                let all = listed(org, String::new()).await?;
                let mut rows = all["artifacts"].as_array().into_iter().flatten();
                let row = rows.find(|row| row["id"] == id);
                Ok(row.is_some_and(|row| self.shows(row, &[])))
            }
            Self::Inside { .. } => {
                let seats = self.seats(app, &org.org_id()).await?;
                let mut lists = vec![String::new()];
                lists.extend(
                    seats
                        .iter()
                        .map(|seat| query(&format!("room:{}", seat.room_id))),
                );
                let mut place = org.shelf.place(id);
                for list in lists {
                    if place.is_some() {
                        break;
                    }
                    match listed(org, list).await {
                        // It may have been taken off a room that it sits in here.
                        Err(why) if matches!(why.status, 403 | 404) => {}
                        found => {
                            found?;
                        }
                    }
                    place = org.shelf.place(id);
                }
                Ok(place.is_some_and(|place| sits_there(&place, &seats)))
            }
        }
    }

    /// Whether this one hears what is said in a room.
    pub(in crate::org) async fn hears(
        &self,
        app: &App,
        org: &Membership,
        room_id: &str,
    ) -> Result<bool, OrgRefusal> {
        let seats = self.seats(app, &org.org_id()).await?;
        Ok(*self == Self::Everything || seats.iter().any(|seat| seat.room_id == room_id))
    }

    /// Whether this one could read what was kept here, for as long as it was.
    pub(in crate::org) async fn had(
        &self,
        app: &App,
        org: &Membership,
        was: &Place,
    ) -> Result<bool, OrgRefusal> {
        Ok(match self {
            Self::Everything => true,
            Self::Inside { .. } => sits_there(was, &self.seats(app, &org.org_id()).await?),
            Self::Published => is_published(&was.scope),
        })
    }

    /// Whether a row of a list is for this one.
    fn shows(&self, row: &Value, seats: &[Seat]) -> bool {
        let scope = row["scope"].as_str().unwrap_or_default();
        match self {
            Self::Everything => true,
            Self::Inside { .. } => Place::of(row).is_some_and(|place| sits_there(&place, seats)),
            Self::Published => is_published(scope),
        }
    }

    /// Those of these artifacts, as their server answered with them, that are for this one.
    pub(in crate::org) async fn those_for(
        &self,
        app: &App,
        org_id: &str,
        mut rows: Vec<Value>,
    ) -> Result<Vec<Value>, OrgRefusal> {
        let seats = self.seats(app, org_id).await?;
        rows.retain(|row| self.shows(row, &seats));
        Ok(rows)
    }

    /// What there is for this one: `asked` are the fields of the query.
    pub(super) async fn list(
        &self,
        app: &App,
        org: &Arc<Membership>,
        scope: Option<&str>,
        asked: &str,
    ) -> Result<Value, OrgRefusal> {
        let seats = self.seats(app, &org.org_id()).await?;
        let room = scope.and_then(|scope| scope.trim().strip_prefix("room:"));
        if let Some(room) = room
            && *self != Self::Everything
            && !seats.iter().any(|seat| seat.room_id == room)
        {
            return Err(OrgRefusal::new(
                404,
                "room_not_found",
                "There is no such room.",
            ));
        }
        let mut listed = listed(org, asked.to_owned()).await?;
        let rooms = self.with_seats(&seats);
        if let Some(rows) = listed["artifacts"].as_array_mut() {
            rows.retain(|row| self.shows(row, &seats));
            rows.iter_mut().for_each(|row| rooms.keep_to(row));
        }
        Ok(listed)
    }
}

/// Whether what is kept here is no chat's, or is one's that an agent with these seats sits in, and
/// among what it was let in for.
fn sits_there(place: &Place, seats: &[Seat]) -> bool {
    let Some(room) = place.room() else {
        return true;
    };
    let mut seats = seats.iter();
    seats.any(|seat| seat.room_id == room && place.created_at >= seat.reads_since())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Its place in a room where nobody had to let it in, or in a chat that it reads since then.
    fn seat(room: &str, let_in_since_ms: Option<i64>) -> Seat {
        let let_in = let_in_since_ms.map(|since_ms| {
            json!({
                "seat_id": "seat-1", "name": "agent-alice", "after_seq": 0, "since_ms": since_ms,
            })
        });
        serde_json::from_value(json!({
            "org_id": "org-alpha", "room_id": room, "room_name": room,
            "agent_id": "id-agent-alice", "seated_at_ms": 500, "let_in": let_in,
        }))
        .unwrap()
    }

    #[test]
    fn a_chats_file_is_for_whoever_was_let_in_for_it() {
        let file = |room: Option<&str>, sent_ms: Option<i64>| About {
            bytes: 1,
            content_type: "image/png".into(),
            room: room.map(str::to_owned),
            sent_ms,
        };
        let sits = Rooms::of(&[seat("r1", Some(100)), seat("r3", None)]);
        for (file, is_theirs) in [
            (file(Some("r1"), Some(100)), true),
            (file(Some("r1"), Some(99)), false),
            (file(Some("r2"), Some(100)), false),
            (file(None, None), true),
            // Where nobody had to let it in, it reads what was said there before, too.
            (file(Some("r3"), Some(1)), true),
            // A server from before does not say when it was.
            (file(Some("r1"), None), true),
            (file(Some("r2"), None), false),
        ] {
            assert_eq!(sits.open(&file), is_theirs, "{file:?}");
            assert!(Rooms::All.open(&file), "{file:?}");
            assert_eq!(Rooms::of(&[]).open(&file), file.room.is_none(), "{file:?}");
        }
    }

    #[test]
    fn each_reads_what_is_for_them() {
        let inside = Reads::Inside {
            agent_id: "id-agent-alice".into(),
        };
        let seats = [seat("r1", Some(100)), seat("r3", None), seat("r4", Some(0))];
        let row =
            |scope: &str, created_at: i64| json!({ "scope": scope, "created_at": created_at });
        for (row, agent, published) in [
            (row("org", 1), true, true),
            (row("group:ops", 1), true, true),
            (row("private", 1), true, false),
            (row("room:r1", 100), true, false),
            // It came before the agent was let in, which reads what comes from then on.
            (row("room:r1", 99), false, false),
            (row("room:r2", 100), false, false),
            // Where it was let in for all of a chat, and where nobody had to let it in.
            (row("room:r4", 1), true, false),
            (row("room:r3", 1), true, false),
            // Whatever does not say where it is kept is for nobody but the owner.
            (json!({ "created_at": 100 }), false, false),
            (json!({ "scope": "room:r1" }), false, false),
        ] {
            assert!(Reads::Everything.shows(&row, &seats), "{row}");
            assert_eq!(inside.shows(&row, &seats), agent, "{row}");
            assert_eq!(Reads::Published.shows(&row, &seats), published, "{row}");
        }
    }
}
