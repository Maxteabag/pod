//! What an agent does about a chat of its owner's with somebody else: it asks to come in, sees
//! which chats it sits in, and writes there.
//!
//! Who comes into a chat between two people is for the two to say, in an app of theirs. The one
//! whose agent it is answers for it. A computer signs in as they do and is no person: it asks for
//! its agents, and nothing on it writes there as its owner.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Map, Value, json};

use super::ended::{self, End};
use super::places::{self, Held};
use super::routes::{about, shown};
use super::say::Saying;
use super::sit::{self, Terms, Wish, may_sit, sit};
use super::two::{self, History, listed};
use super::{Seat, limit, no_such_room, seat_in, told_to, valid_room_id};
use crate::agent::Unavailable;
use crate::edge::{ApiError, App};
use crate::fleet::AgentRecord;
use crate::org::ask;
use crate::org::members::Membership;
use crate::org::routes::{beside, by_others, fields, org_of, text};
use crate::org::server::OrgRefusal;
use crate::org::who::{Asker, Wants};

/// What is said of a request that waits.
const WAITS: &str = "The owner of this agent is asked in their Pod app whether it may come into \
                     that chat. It is told what they answer: there is nothing to do until then. \
                     Once they say yes it sits there by itself, on these terms.";

/// The same where its server tells a computer nothing of a no.
const WAITS_FOR_A_YES: &str = "The owner of this agent is asked in their Pod app whether it may \
                               come into that chat. Once they say yes it sits there by itself, on \
                               these terms, and is told so: there is nothing to do until then. Of \
                               a no it is told nothing: this organization's server does not say it.";

/// What stands beside such a request for as long as it waits.
const MAY_BE_REFUSED: &str = "Its owner may have said no to this by now: this organization's server \
                              does not tell a computer of that. Do not ask them to accept it.";

/// What is said beside it of what the agent reads there then. Its owner chooses that with the yes.
const ASKS_FOR_ALL: &str = "It reads the whole chat then, from before it came too: what both \
                            people wrote and sent, and what was said in their calls. Its owner can \
                            choose in the app that it reads only what comes from then on.";

/// The same where the agent asked for less. The owner's app has them choose, and not every one of
/// them says which of the two was asked for.
const ASKS_FOR_NEW: &str = "It asked to read only what comes from then on. Its owner chooses that \
                            with the yes. An older app offers both and does not say which was \
                            asked for, so tell the owner to choose new messages only.";

/// What is said of one that sits there already, where somebody asks that it read more of the chat
/// than it does, or less.
const READS_AS_BEFORE: &str = "It sits there already, and what it reads of the chat stays as it is. \
                               Its owner can choose otherwise once it has left and asks again: \
                               pod-admin org dm remove, then pod-admin org dm invite.";

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/orgs/{org_id}/dms", get(list).post(open))
        .route("/orgs/{org_id}/dms/send", post(send))
}

/// Which chat somebody means: the one with this person, or this one.
#[derive(Clone)]
pub(super) enum Whom {
    Person(String),
    Room(String),
}

impl Whom {
    /// Whether this is the one they mean. `with` is who it is with, where that is known.
    pub(super) fn is(&self, room_id: &str, with: Option<&str>) -> bool {
        match self {
            Self::Person(user_id) => with == Some(user_id),
            Self::Room(named) => room_id == named,
        }
    }

    fn read(asked: &Map<String, Value>) -> Result<Self, OrgRefusal> {
        let (person, room) = (text(asked, "user_id"), text(asked, "room_id"));
        match (person.is_empty(), room.is_empty()) {
            (false, true) => Ok(Self::Person(person)),
            (true, false) if valid_room_id(&room) => Ok(Self::Room(room)),
            (true, false) => Err(no_such_room()),
            _ => {
                let why = "Say with whom the chat is (user_id), or which one it is (room_id).";
                Err(OrgRefusal::new(400, "invalid_request", why))
            }
        }
    }
}

// ---- which there are -----------------------------------------------------------------------------

/// What an agent is told beside its own chats where its owner asks it, so that it does not take them
/// for all there are.
const THERE_ARE_OTHERS: &str = "`dms` has the chats you were let into, `waiting` and `refused` what \
                                you asked for. Here is with whom your owner has others that this \
                                computer knows of, and it is not told of every one: where somebody \
                                is in none of them, your owner can have a chat with them all the \
                                same. To be let into one, ask: `pod-admin org dm open --with \
                                USER_ID`.";

/// `GET /orgs/{org_id}/dms`: the chats between two people that agents of this computer were let
/// into, what its agents wait for, and what they asked for and did not get. An agent is told of
/// those it sits in and of what it asked for itself, and in its owner's own turn with whom there are
/// others: whom they write with is theirs to tell. What was written there is read in the chat.
async fn list(
    State(app): State<App>,
    Path(org_id): Path<String>,
    asker: Asker,
) -> Result<Json<Value>, ApiError> {
    asker.may(&app, Wants::Out(&org_id))?;
    let org = org_of(&app, &org_id)?;
    let agent_id = asker.0.agent_id();
    let listed = move || {
        let chats = listed(&org)?.ok_or_else(OrgRefusal::outdated)?;
        Ok((chats, org.card()?.seat_requests))
    };
    let (chats, hears_of_a_no) = beside(listed).await?;
    let seats = told_to(&app, &org_id, agent_id)
        .await
        .map_err(OrgRefusal::from)?;
    let limits = limit::limits_in(&app, &org_id).await;
    let limits = limits.map_err(OrgRefusal::from)?;
    let limit = |chat: &Value| limits.get(chat["room_id"].as_str()?).copied();
    let mut waiting = waiting(&app, &org_id, agent_id).await?;
    for one in waiting.iter_mut().filter(|_| !hears_of_a_no) {
        one["note"] = json!(MAY_BE_REFUSED);
    }
    let refused = ended::told_to(&app, &org_id, agent_id).await;
    let refused = refused.map_err(OrgRefusal::from)?;
    let asked_for = |chat: &Value| {
        let mut asked_for = waiting.iter().chain(&refused);
        asked_for.any(|one| one["room_id"] == chat["room_id"])
    };
    let (mut rows, mut not_let_in) = (Vec::new(), Vec::new());
    for chat in &chats {
        let here = seats.iter().filter(|seat| chat["room_id"] == seat.room_id);
        let here: Vec<&Seat> = here.collect();
        let own = here
            .iter()
            .find(|seat| Some(seat.agent_id.as_str()) == agent_id);
        let after = match (agent_id, own) {
            (None, _) => 0,
            (Some(_), Some(seat)) => seat.reads_after(),
            (Some(_), None) if asked_for(chat) => continue,
            (Some(_), None) => {
                not_let_in.push(with(chat));
                continue;
            }
        };
        rows.push(row(&app, (chat, limit(chat)), &here, after));
    }
    let mut said = json!({
        "org_id": org_id, "dms": rows, "waiting": waiting, "refused": refused,
    });
    if agent_id.is_some() && asker.is_told_to(&app).await? {
        said["not_let_in"] = json!({ "with": not_let_in, "note": THERE_ARE_OTHERS });
    }
    Ok(Json(by_others(&asker, said)))
}

/// Who the other one of the two is.
fn with(chat: &Value) -> Value {
    let with = &chat["peer"];
    json!({
        "user_id": with["user_id"],
        "display_name": with["display_name"],
        "status": with["status"],
    })
}

/// A chat, as somebody is told of it who reads it after this message. `limit`: how many answers of
/// agents here there are in it in an hour at most.
fn row(app: &App, (chat, limit): (&Value, Option<u32>), here: &[&Seat], after: u64) -> Value {
    let last = chat["last_message"]["seq"]
        .as_u64()
        .filter(|seq| *seq > after);
    let agents = chat["agents"].as_array().into_iter().flatten();
    let agents = agents.map(|agent| {
        json!({
            "agent_name": agent["agent_name"],
            "owner_user_id": agent["owner_user_id"],
            "owner_display_name": agent["owner_display_name"],
        })
    });
    json!({
        "room_id": chat["room_id"],
        "with": with(chat),
        "stopped": chat["stopped"] == true,
        "max_hops": chat["max_hops"],
        "answers_an_hour": limit,
        "last_seq": last,
        "last_activity_ms": last.map(|_| &chat["last_activity_ms"]),
        "agents": agents.collect::<Vec<_>>(),
        "agents_here": here.iter().map(|seat| shown(app, seat)).collect::<Vec<_>>(),
    })
}

async fn waiting(
    app: &App,
    org_id: &str,
    agent_id: Option<&str>,
) -> Result<Vec<Value>, OrgRefusal> {
    let mut wishes = sit::wishes_in(app, org_id).await?;
    wishes.retain(|wish| agent_id.is_none_or(|agent_id| wish.agent_id == agent_id));
    let directory = app.fleet.directory();
    let row = |wish: &Wish| {
        let agent = directory.member_by_id(&wish.agent_id)?;
        Some(json!({
            "room_id": wish.room_id,
            "with": wish.with,
            "session": agent.record.session,
            "history": wish.history,
            "asked_at_ms": wish.asked_at_ms,
        }))
    };
    Ok(wishes.iter().filter_map(row).collect())
}

// ---- coming in -----------------------------------------------------------------------------------

/// `POST /orgs/{org_id}/dms` `{user_id | room_id, session, wake, handles, brief, history}`: has the
/// owner of an agent be asked whether it may come into their chat with somebody. It sits there once
/// they say yes, and at once where it was let in before. It asks to read the whole chat, or with
/// `history` `new` what comes from then on. What it then reads is theirs to choose. An agent whose
/// last request for it ended with a no hears that as well: they are asked again, and only it can
/// know whether they wanted that.
async fn open(
    State(app): State<App>,
    Path(org_id): Path<String>,
    asker: Asker,
    body: axum::body::Bytes,
) -> Result<Response, ApiError> {
    asker.may(&app, Wants::Into(&org_id))?;
    let asked = fields(&body)?;
    let (whom, terms) = (Whom::read(&asked)?, Terms::read(&asked)?);
    let named = History::read(&asked)?;
    let history = named.unwrap_or(History::All);
    let agent = about(&app, &asker, &asked)?;
    let record = &agent.record;
    let org = org_of(&app, &org_id)?;
    may_sit(&app, record, &org_id)?;
    let name = places::asks_as(&app, &org, record, &whom).await?;
    let asks = async || {
        let (of, whom, name) = (org.clone(), whom.clone(), name.clone());
        beside(move || asks_in(&of, &whom, &name, history)).await
    };
    let mut place = asks().await?;
    // One that somebody by that name has left here lets nobody in any more.
    if place.is_in {
        let held = Held::read(&app, (&org_id, &place.room_id)).await;
        if held.map_err(OrgRefusal::from)?.was_left(&place.seat_id) {
            places::give_back(&app, &org, Some(&place.room_id)).await?;
            place = asks().await?;
        }
    }
    let mut said = json!({
        "ok": true,
        "org_id": org_id,
        "room_id": place.room_id,
        "with": place.with,
        "session": record.session,
        "asked": !place.is_in,
    });
    if place.is_in {
        let sat = seat_in(&app, &org_id, &place.room_id, &record.agent_id).await;
        let just_now = sat.map_err(OrgRefusal::from)?.is_none();
        let seat = sit(&app, &org, &place.room_id, record, terms).await?;
        let reads = seat.history();
        let other = named.is_some() && reads.is_some() && reads != named;
        let note = [
            other.then(|| READS_AS_BEFORE.to_owned()),
            ask::answers_without(&asker, &seat, just_now),
        ];
        let note: Vec<String> = note.into_iter().flatten().collect();
        if !note.is_empty() {
            said["note"] = json!(note.join(" "));
        }
        said["seat"] = shown(&app, &seat);
        return Ok(Json(said).into_response());
    }
    // By the chat it is, however it was asked for before and is now.
    let chat = Whom::Room(place.room_id.clone());
    let before = ended::of(&app, &org_id, &chat, &record.agent_id).await;
    let before = before.map_err(OrgRefusal::from)?;
    let again = before
        .filter(|_| asker.0.agent_id().is_some())
        .map(|before| asks_again(before, &org_id, &place.room_id));
    let wish = Wish {
        org_id,
        room_id: place.room_id,
        agent_id: record.agent_id.clone(),
        seat_id: place.seat_id,
        name: place.name,
        with: place.with,
        terms,
        history,
        asked_at_ms: app.clock.now_ms(),
        sat: None,
    };
    sit::wait(&app, &org, wish).await?;
    let reads = match history {
        History::All => ASKS_FOR_ALL,
        History::New => ASKS_FOR_NEW,
    };
    let waits = match place.hears_of_a_no {
        true => WAITS,
        false => WAITS_FOR_A_YES,
    };
    let note = [Some(format!("{waits} {reads}")), again];
    said["note"] = json!(note.into_iter().flatten().collect::<Vec<_>>().join(" "));
    Ok((StatusCode::ACCEPTED, Json(said)).into_response())
}

/// What an agent is told that asks for a chat again which it was not let into before.
fn asks_again(before: End, org_id: &str, room_id: &str) -> String {
    let before = match before {
        End::Refused => "They had said no to this before",
        End::Gone => "The request before this one was taken away without an answer",
    };
    format!(
        "{before}, and they are asked anew now. If they have not told you to ask again, take it back \
         at once: pod-admin org dm remove --org {org_id} --room {room_id}."
    )
}

/// The place an agent has in a chat, or would have.
struct Place {
    room_id: String,
    seat_id: String,
    /// What the agent is called there.
    name: String,
    /// Who the chat is with, where the agent was asked for by that.
    with: Option<String>,
    is_in: bool,
    /// Its server tells this computer of a no as well.
    hears_of_a_no: bool,
}

/// Has the organization's server ask the owner of an agent for it. To ask again asks nobody twice.
/// Blocks.
fn asks_in(
    org: &Membership,
    whom: &Whom,
    agent: &str,
    history: History,
) -> Result<Place, OrgRefusal> {
    let card = org.card()?;
    if !card.dms {
        return Err(OrgRefusal::outdated());
    }
    let server = org.server();
    // What is asked for is always said: a request that does not say it is one for the whole chat.
    let mut asked = json!({ "agent_name": agent, "history": history });
    let (seat, with) = match whom {
        Whom::Person(user_id) => {
            asked["user_id"] = json!(user_id);
            let mut said = server.post("/v1/dms", &asked)?;
            (said["seat"].take(), Some(user_id.clone()))
        }
        Whom::Room(room_id) => {
            let path = format!("/v1/rooms/{room_id}/agents/request");
            (server.post(&path, &asked)?, None)
        }
    };
    let unreadable = || OrgRefusal::unreadable(server.base());
    let id = |key: &str| seat[key].as_str().filter(|id| valid_room_id(id));
    Ok(Place {
        room_id: id("room_id").ok_or_else(unreadable)?.to_owned(),
        seat_id: id("seat_id").ok_or_else(unreadable)?.to_owned(),
        name: seat["agent_name"].as_str().unwrap_or(agent).to_owned(),
        with,
        is_in: seat["state"] == "active",
        hears_of_a_no: card.seat_requests,
    })
}

// ---- writing there -------------------------------------------------------------------------------

/// `POST /orgs/{org_id}/dms/send` `{user_id | room_id, text, session, reply_to, mentions,
/// artifacts, file}`: has an agent write to somebody, in the chat of its owner with them that it
/// sits in. `file` is a text `{name, content, content_type}` that is published for the two and
/// shown in the message.
async fn send(
    State(app): State<App>,
    Path(org_id): Path<String>,
    asker: Asker,
    body: axum::body::Bytes,
) -> Result<Response, ApiError> {
    asker.may(&app, Wants::Into(&org_id))?;
    let asked = fields(&body)?;
    let (saying, whom) = (Saying::read(&asked)?, Whom::read(&asked)?);
    let file = file(&asked)?;
    // An agent writes as itself, whomever it names.
    let agent = match asker.agent(&app) {
        Some(itself) => itself,
        None => about(&app, &asker, &asked)?,
    };
    let org = org_of(&app, &org_id)?;
    let room_id = chat_of(&app, &org, whom, &agent.record).await?;
    let brings = file.map(|mut file| {
        file.insert("scope".to_owned(), json!(format!("room:{room_id}")));
        file.insert("source_room_id".to_owned(), json!(room_id));
        file
    });
    let saying = saying.bringing(brings);
    let said = saying
        .said_in(&app, &asker, (&org, &room_id), Some(&agent))
        .await?;
    Ok((StatusCode::CREATED, Json(said)).into_response())
}

/// The chat somebody means, where this agent sits in it.
async fn chat_of(
    app: &App,
    org: &std::sync::Arc<Membership>,
    whom: Whom,
    agent: &AgentRecord,
) -> Result<String, OrgRefusal> {
    let of = org.clone();
    let chats = beside(move || listed(&of)?.ok_or_else(OrgRefusal::outdated)).await?;
    let is_it = |chat: &&Value| {
        let room_id = chat["room_id"].as_str().unwrap_or_default();
        whom.is(room_id, chat["peer"]["user_id"].as_str())
    };
    let room_id = chats
        .iter()
        .find(is_it)
        .and_then(|chat| chat["room_id"].as_str());
    if let Some(room_id) = room_id
        && seat_in(app, &org.org_id(), room_id, &agent.agent_id)
            .await?
            .is_some()
    {
        return Ok(room_id.to_owned());
    }
    let with = match &whom {
        Whom::Person(user_id) => format!("--with {user_id}"),
        Whom::Room(room_id) => format!("--room {room_id}"),
    };
    let ask = match &whom {
        Whom::Person(_) => "open",
        Whom::Room(_) => "invite",
    };
    let mut why = two::not_let_in();
    let org_id = org.org_id();
    let how = match asked_for(app, &org_id, &whom, &agent.agent_id).await? {
        Some(how) => how.to_owned(),
        None => format!("Its owner is asked for that with: pod-admin org dm {ask} {with}."),
    };
    why.message = format!("{} is in no such chat. {how}", agent.persona);
    Err(why)
}

/// What became of it that an agent asked to come into this chat, in words for it. `None`: it did
/// not ask for that.
pub(super) async fn asked_for(
    app: &App,
    org_id: &str,
    whom: &Whom,
    agent_id: &str,
) -> Result<Option<&'static str>, Unavailable> {
    let mut wishes = sit::wishes_in(app, org_id).await?.into_iter();
    let waits = wishes
        .any(|wish| wish.agent_id == agent_id && whom.is(&wish.room_id, wish.with.as_deref()));
    if waits {
        let waits = "Its owner was asked for that and has not said yes. There is nothing to do until \
                     they do.";
        return Ok(Some(waits));
    }
    Ok(ended::of(app, org_id, whom, agent_id).await?.map(End::note))
}

/// The text that goes with a message, as it is to be published. What it is called is its title.
fn file(asked: &Map<String, Value>) -> Result<Option<Map<String, Value>>, OrgRefusal> {
    let Some(file) = asked.get("file").filter(|file| !file.is_null()) else {
        return Ok(None);
    };
    let told = |key: &str| file[key].as_str().filter(|told| !told.trim().is_empty());
    let (Some(name), Some(content)) = (told("name"), told("content")) else {
        let why = "file is a text, with a name and its content.";
        return Err(OrgRefusal::new(400, "invalid_request", why));
    };
    let mut fields = Map::new();
    fields.insert("title".to_owned(), json!(name));
    fields.insert("content".to_owned(), json!(content));
    fields.extend(told("content_type").map(|kind| ("content_type".to_owned(), json!(kind))));
    Ok(Some(fields))
}
