//! Following a room: its server's stream, read on a thread of its own, and heard in order.

use std::collections::VecDeque;
use std::io::Read;
use std::ops::ControlFlow;
use std::sync::Arc;
use std::time::Duration;

use clarp_org::{
    Heard, NotTaken, Question, Quiet, Seat as Place, StoppedBy, Verified, Wake, sha256_hex,
    verify_message,
};
use serde_json::Value;
use tokio::sync::{Notify, mpsc};

use super::places::{self, Held, Places};
use super::{
    Seat, ToAnswer, belongs_there, change, held, held_seat, history, is_away, present, seats_in,
    sent_away, two,
};
use crate::edge::App;
use crate::org::audit::{self, Entry};
use crate::org::follow;
use crate::org::members::{Membership, Orgs};
use crate::org::routes::beside;
use crate::org::server::{Line, OrgRefusal, Server, read_events};

/// How soon a stream that ended is opened again: at first, and at most, where it keeps failing.
pub(in crate::org) const AGAIN_SOONEST: Duration = Duration::from_millis(500);
pub(in crate::org) const AGAIN_LATEST: Duration = Duration::from_secs(30);
/// A server says something at least this often, if only that it is there. One that does not is
/// taken to be gone.
pub(in crate::org) const SILENT_MOST: Duration = Duration::from_secs(90);
/// How many of the room's last messages an agent is shown with the one it answers.
pub(super) const SHOWN: usize = 40;
/// So many messages that are none of a room's are known again.
const REFUSED_MOST: usize = 1000;

/// A room that is followed.
pub(super) struct Follower {
    /// Has it looked at anew at once, whether its stream is open or waits to be opened again.
    anew: Arc<Notify>,
}

/// Whether a room is followed already.
pub(super) fn is_followed(app: &App, org_id: &str, room_id: &str) -> bool {
    let at = (org_id.to_string(), room_id.to_string());
    held(&app.org.rooms().followed).contains_key(&at)
}

/// Who sits in this room may have changed at its server: it is looked at anew, where it is
/// followed.
pub(super) fn look_again(app: &App, org_id: &str, room_id: &str) {
    let at = (org_id.to_string(), room_id.to_string());
    if let Some(follower) = held(&app.org.rooms().followed).get(&at) {
        follower.anew.notify_one();
    }
}

/// Follows a room from here on. One that is followed already is looked at anew.
pub(super) fn follow(app: &App, org_id: &str, room_id: &str) {
    let at = (org_id.to_string(), room_id.to_string());
    let mut followed = held(&app.org.rooms().followed);
    if let Some(follower) = followed.get(&at) {
        follower.anew.notify_one();
        return;
    }
    let anew = Arc::new(Notify::new());
    followed.insert(at.clone(), Follower { anew: anew.clone() });
    drop(followed);
    let app = app.clone();
    tokio::spawn(async move {
        follow_on(&app, &at.0, &at.1, &anew).await;
        held(&app.org.rooms().followed).remove(&at);
        // Somebody may have sat down while this ended.
        let seated = seats_in(&app, &at.0, &at.1).await;
        let member = app.org.reach(&at.0);
        if member.is_some() && seated.is_ok_and(|seated| !seated.is_empty()) {
            follow(&app, &at.0, &at.1);
        }
    });
}

/// The messages that were none of the room's. They move nobody on in it, so a stream that is
/// opened again tells them again. Each is written down once.
#[derive(Default)]
struct Refused(VecDeque<String>);

impl Refused {
    /// Whether this one was not here before.
    fn is_new(&mut self, raw: &Value) -> bool {
        let digest = sha256_hex(raw.to_string().as_bytes());
        if self.0.contains(&digest) {
            return false;
        }
        self.0.push_back(digest);
        if self.0.len() > REFUSED_MOST {
            self.0.pop_front();
        }
        true
    }
}

async fn follow_on(app: &App, org_id: &str, room_id: &str, anew: &Notify) {
    let mut waits = AGAIN_SOONEST;
    let mut refused = Refused::default();
    loop {
        let Some(member) = app.org.reach(org_id).filter(|member| !member.has_left()) else {
            return;
        };
        match heard_once(app, &member, room_id, anew, &mut refused).await {
            Ok(Ended::Empty) => return,
            Ok(Ended::Anew) => continue,
            Ok(Ended::Over) => waits = AGAIN_SOONEST,
            Err(why) => {
                eprintln!(
                    "clarp-host: a room of {org_id} is not followed: {}",
                    why.message
                );
                waits = (waits * 2).min(AGAIN_LATEST);
            }
        }
        tokio::select! {
            () = tokio::time::sleep(waits) => {}
            () = anew.notified() => {}
        }
    }
}

/// Why a room's stream is heard no more.
enum Ended {
    /// Nobody of this computer sits in the room.
    Empty,
    /// It broke off.
    Over,
    /// The room is to be looked at anew.
    Anew,
}

/// Hears a room for as long as its stream is open.
async fn heard_once(
    app: &App,
    member: &Arc<Membership>,
    room_id: &str,
    anew: &Notify,
    refused: &mut Refused,
) -> Result<Ended, OrgRefusal> {
    let seats = seats_in(app, &member.org_id(), room_id)
        .await
        .inspect_err(|why| {
            app.fleet.unread(super::SEATS, &why.0);
        })?;
    match Hearing::open(app, member, room_id, seats).await? {
        Some(mut hearing) => Ok(hearing.hear_on(app, anew, refused).await),
        None => Ok(Ended::Empty),
    }
}

/// What a room's stream says.
enum Told {
    Message(Box<Value>),
    /// The room was halted, by the server's clock.
    Stopped(i64),
    /// The server is there.
    Alive,
}

/// A room's stream while it is open.
struct Hearing {
    member: Arc<Membership>,
    room_id: String,
    told: mpsc::UnboundedReceiver<Told>,
    /// The room's last messages, each checked.
    recent: Vec<Verified>,
}

/// What was said in a room last, and what is said there from then on.
type Opened = (Vec<Value>, Box<dyn Read + Send>);

fn opened(server: &Server, room_id: &str, after: u64) -> Result<Opened, OrgRefusal> {
    let recent = history::last(server, room_id, Some(after), SHOWN)?;
    let stream = server.events(&format!("/v1/rooms/{room_id}/events"), Some(after))?;
    Ok((recent, Box::new(stream)))
}

/// How a room stands, and who of this computer was let into it, where it is a chat that agents are
/// let into. `was_chat` is what it was, for one that is not listed any more.
fn looked_at(
    (orgs, org): (&Orgs, &Membership),
    room_id: &str,
    was_chat: bool,
) -> Result<(Option<Value>, Option<Places>), OrgRefusal> {
    let room = room(&org.server(), room_id)?;
    let places = match room.as_ref().map_or(was_chat, two::is_chat) {
        true => places::let_in((orgs, org), room_id)?,
        false => None,
    };
    Ok((room, places))
}

/// The rooms of this member, as its server lists them.
pub(super) fn rooms(server: &Server) -> Result<Vec<Value>, OrgRefusal> {
    let said = server.get("/v1/rooms")?;
    Ok(said["rooms"].as_array().cloned().unwrap_or_default())
}

/// One of them.
pub(super) fn room(server: &Server, room_id: &str) -> Result<Option<Value>, OrgRefusal> {
    let mut rooms = rooms(server)?.into_iter();
    Ok(rooms.find(|room| room["room_id"] == room_id))
}

impl Hearing {
    /// `None`: nobody sits there any more. Who was sent away hears nothing of the room again, and
    /// nothing of it is asked for where nobody else is there.
    async fn open(
        app: &App,
        member: &Arc<Membership>,
        room_id: &str,
        mut seats: Vec<Seat>,
    ) -> Result<Option<Self>, OrgRefusal> {
        if seats.is_empty() {
            return Ok(None);
        }
        let was_chat = seats.iter().any(|seat| seat.dm);
        let (orgs, of, id) = (app.org.clone(), member.clone(), room_id.to_string());
        let (room, places) = beside(move || looked_at((&orgs, &of), &id, was_chat)).await?;
        let places = match places {
            Some(places) => {
                let held = Held::read(app, (&member.org_id(), room_id)).await?;
                let gone = seats.extract_if(.., |seat| is_out(app, (&places, &held), seat));
                sent_away(app, gone.collect()).await?;
                Some((places, held))
            }
            None => None,
        };
        let Some(after) = seats.iter().map(|seat| seat.memory.after_seq).min() else {
            return Ok(None);
        };
        let (server, id) = (member.server(), room_id.to_string());
        let (last, stream) = beside(move || opened(&server, &id, after)).await?;
        let (tell, told) = mpsc::unbounded_channel();
        std::thread::Builder::new()
            .name("org-room".into())
            .spawn(move || {
                let _ = read_events(stream, |line| {
                    let told = match line {
                        // Where a room was read to stands with who sits in it.
                        Line::Alive | Line::At(_) => Told::Alive,
                        Line::Event(event) => match heard_of(&event.name, &event.data) {
                            Some(told) => told,
                            None => return ControlFlow::Continue(()),
                        },
                    };
                    match tell.send(told) {
                        Ok(()) => ControlFlow::Continue(()),
                        // Nobody hears any more.
                        Err(_) => ControlFlow::Break(()),
                    }
                });
            })
            .map_err(|why| OrgRefusal::new(503, "not_followed", why.to_string()))?;
        let key = member.joined().org_public_key;
        let mut recent = Vec::new();
        for message in &last {
            recent.extend(verify_message(message, room_id, 0, &key));
        }
        let hearing = Self {
            member: member.clone(),
            room_id: room_id.to_string(),
            told,
            recent,
        };
        if let Some(room) = room {
            hearing.settle(app, &seats, &room, places).await;
        }
        hearing.takes_up(app).await?;
        Ok(Some(hearing))
    }

    /// Has the agents here answer what they were asked and had not read yet when this computer
    /// stopped. What they have answered there by then is not answered again.
    async fn takes_up(&self, app: &App) -> Result<(), OrgRefusal> {
        let joined = self.member.joined();
        for seat in seats_in(app, &joined.org_id, &self.room_id).await? {
            let key = seat.key();
            let turns = &app.org.rooms().turns;
            if turns.goes_on(&key) {
                continue;
            }
            // It is not asked again what it has read. While that cannot be written down nobody here
            // is asked anything.
            if let Some(upto) = turns.has_in_mind(&key) {
                change(app, &key, |seat| seat.memory.has_read(upto)).await?;
                turns.is_written_down(&key);
            }
            // Read after that: what a turn has read is taken out before the turn is over.
            let Some(seat) = held_seat(app, &key).await? else {
                continue;
            };
            let first = seat.memory.asked.first().map(|question| question.seq);
            let (Some(first), Some(agent)) = (first, present(app, &seat)) else {
                continue;
            };
            let (server, id) = (self.member.server(), self.room_id.clone());
            let raw = beside(move || {
                let mut raw = history::last(&server, &id, Some(first), SHOWN)?;
                raw.extend(history::since(&server, &id, first, usize::MAX)?);
                Ok(raw)
            });
            let (before, org_key) = (seat.reads_after(), &joined.org_public_key);
            let mut said = Vec::new();
            for message in &raw.await? {
                said.extend(verify_message(message, &self.room_id, before, org_key));
            }
            let place = Place {
                user_id: &joined.user_id,
                agent: seat.name_of(&agent.record),
                handles: &seat.handles,
                wake: seat.wake,
                max_hops: seat.max_hops,
            };
            let asked = seat.memory.still_asked(&said, &place);
            change(app, &key, |seat| {
                seat.memory
                    .asked
                    .retain(|question| asked.contains(question));
            })
            .await?;
            if asked.is_empty() {
                continue;
            }
            // What came since is told by the room's stream, and heard from there.
            said.retain(|message| message.seq <= seat.memory.after_seq);
            let turn = ToAnswer::new(said, &asked, &joined.user_id);
            app.org.rooms().turns.add(app, &key, turn);
        }
        Ok(())
    }

    /// Takes in how the room stands now: what it is called, how often agents may answer each
    /// other in it, from where on each may read it, and whether it was halted while nobody here
    /// heard.
    async fn settle(
        &self,
        app: &App,
        seats: &[Seat],
        room: &Value,
        places: Option<(Places, Held)>,
    ) {
        let last = self.recent.last().map_or(0, |message| message.ts_ms);
        let joined = self.member.joined();
        for seat in seats {
            let key = seat.key();
            let directory = app.fleet.directory();
            let let_in = match (&places, directory.member_by_id(&seat.agent_id)) {
                (Some((places, held)), Some(agent)) => places.of(&agent.record, held).cloned(),
                // One that is not known here now may come back, and was let in as before.
                (Some(_), None) => seat.let_in.clone(),
                (None, _) => None,
            };
            let changed = change(app, &key, |seat| seat.takes(room, &joined, let_in));
            if let Err(why) = changed.await {
                app.fleet.unkept(super::SEATS, &why.0);
            }
            if room["stopped"] == true && seat.memory.stopped.is_none() {
                self.halted(app, seat, last).await;
            }
        }
    }

    /// The room was halted at its server: who sits here says nothing more until it goes on.
    async fn halted(&self, app: &App, seat: &Seat, ts_ms: i64) {
        let key = seat.key();
        let stopped = change(app, &key, |seat| {
            let went_on = seat.memory.stopped.is_none();
            seat.memory.stop(StoppedBy::Room, ts_ms);
            went_on
        });
        let stopped = stopped.await;
        super::full_access::withdraw_waiting(app, &seat.org_id, Some(&key)).await;
        app.org.rooms().turns.halt(&key);
        // Halted after it was written down: what is woken in between finds the seat halted.
        follow::halted(app, seat);
        match stopped {
            Ok(Some(true)) => {
                let entry = Entry::by_hand("stopped", &self.room_id, "the whole room was halted");
                audit::note(app, &seat.org_id, entry.agent(&seat.agent_id)).await;
            }
            Ok(_) => {}
            Err(why) => app.fleet.unkept(super::SEATS, &why.0),
        }
    }

    /// Hears the room until its stream ends, or nobody sits in it, or it is to be looked at anew.
    /// That waits for whatever was heard already: a message is taken in whole, or read again.
    async fn hear_on(&mut self, app: &App, anew: &Notify, refused: &mut Refused) -> Ended {
        loop {
            let told = tokio::select! {
                told = tokio::time::timeout(SILENT_MOST, self.told.recv()) => told,
                () = anew.notified() => return Ended::Anew,
            };
            let Ok(Some(told)) = told else {
                return Ended::Over;
            };
            let org_id = self.member.org_id();
            if self.member.has_left() {
                return Ended::Over;
            }
            let seats = match seats_in(app, &org_id, &self.room_id).await {
                Ok(seats) if seats.is_empty() => return Ended::Empty,
                Ok(seats) => seats,
                Err(why) => {
                    app.fleet.unread(super::SEATS, &why.0);
                    return Ended::Over;
                }
            };
            match told {
                Told::Alive => {}
                Told::Stopped(ts_ms) => {
                    for seat in &seats {
                        self.halted(app, seat, ts_ms).await;
                    }
                }
                // What could not be kept is asked for again from the last that was.
                Told::Message(raw) => {
                    if !self.hear(app, seats, &raw, refused).await {
                        return Ended::Over;
                    }
                }
            }
        }
    }

    /// Has everybody who sits here hear one message. `false`: what was heard could not be kept.
    async fn hear(
        &mut self,
        app: &App,
        seats: Vec<Seat>,
        raw: &Value,
        refused: &mut Refused,
    ) -> bool {
        let joined = self.member.joined();
        for seat in seats {
            let after = seat.memory.after_seq;
            let message = match verify_message(raw, &self.room_id, after, &joined.org_public_key) {
                Ok(message) => message,
                Err(NotTaken::AlreadyHeard) => continue,
                // It is no message of the room's: nobody hears it, and it moves nothing on.
                Err(why) => {
                    if refused.is_new(raw) {
                        let entry = Entry::not_taken(&self.room_id, raw, why);
                        audit::note(app, &joined.org_id, entry).await;
                    }
                    return true;
                }
            };
            if !self.one_hears(app, &joined.user_id, &seat, &message).await {
                return false;
            }
            if self.recent.last().is_none_or(|last| last.seq < message.seq) {
                self.recent.push(message);
                let over = self.recent.len().saturating_sub(SHOWN);
                self.recent.drain(..over);
            }
        }
        true
    }

    async fn one_hears(&self, app: &App, user_id: &str, seat: &Seat, message: &Verified) -> bool {
        // Who works for somebody else by now hears nothing. Who was put away, or moved to another
        // computer, goes on with the room, and is asked nothing here: not now, and not about this
        // once it is back.
        let Some(agent) = belongs_there(app, &seat.agent_id, &seat.org_id) else {
            return true;
        };
        let is_away = is_away(&agent);
        let key = seat.key();
        let handles = seat.mentioned_by(&agent.record);
        let name = seat.name_of(&agent.record);
        let heard = async {
            // Who follows the room hears all of it.
            let follows = follow::of_seat(app, seat).await?.is_some();
            if follows && message.from_agent.is_none() {
                follow::a_person_wrote(app, seat).await?;
            }
            change(app, &key, |seat| {
                let place = Place {
                    user_id,
                    agent: name,
                    handles: &handles,
                    wake: if follows { Wake::Every } else { seat.wake },
                    max_hops: seat.max_hops,
                };
                match is_away {
                    true => seat.memory.overhears(message, &place),
                    false => seat.memory.hears(message, &place),
                }
            })
            .await
        };
        let heard = match heard.await {
            Ok(Some(heard)) => heard,
            Ok(None) => return true,
            Err(why) => {
                app.fleet.unkept(super::SEATS, &why.0);
                return false;
            }
        };
        let turns = &app.org.rooms().turns;
        if matches!(heard, Heard::Quiet(_)) {
            turns.hears(&key, message);
        }
        let kind = match heard {
            Heard::Answer { hop } => {
                let before = self.recent.iter();
                let before = before.filter(|said| said.seq > seat.reads_after());
                let question = Question {
                    seq: message.seq,
                    hop,
                };
                let said = before.chain([message]).cloned();
                turns.add(app, &key, ToAnswer::new(said, &[question], user_id));
                return true;
            }
            Heard::Stop => {
                turns.halt(&key);
                follow::halted(app, seat);
                "stopped"
            }
            Heard::Resume => {
                if let Err(why) = follow::goes_on(app, seat).await {
                    app.fleet.unread(follow::KIND, &why.0);
                }
                "resumed"
            }
            Heard::Quiet(Quiet::HopLimit) => "hop_limit",
            Heard::Quiet(_) => return true,
        };
        let entry = Entry::of(kind, &seat.room_id, message).agent(&seat.agent_id);
        audit::note(app, &seat.org_id, entry).await;
        true
    }
}

/// Whether the agent of this seat is in the chat no more. One that is not known here now is left
/// where it is: it hears nothing.
fn is_out(app: &App, (places, held): (&Places, &Held), seat: &Seat) -> bool {
    let directory = app.fleet.directory();
    let agent = directory.member_by_id(&seat.agent_id);
    agent.is_some_and(|agent| places.of(&agent.record, held).is_none())
}

/// What an event of a room's stream says; `None` for one that concerns nobody here.
fn heard_of(name: &str, data: &str) -> Option<Told> {
    let data: Value = serde_json::from_str(data).ok()?;
    match name {
        "message" => Some(Told::Message(Box::new(data))),
        "room-stopped" => Some(Told::Stopped(data["ts_ms"].as_i64().unwrap_or_default())),
        _ => None,
    }
}
