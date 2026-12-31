//! Following a room: its server's stream, read on a thread of its own, and heard in order.

use std::io::Read;
use std::ops::ControlFlow;
use std::sync::Arc;
use std::time::Duration;

use clarp_org::{Heard, NotTaken, Quiet, Seat as Place, StoppedBy, Verified, verify_message};
use serde_json::Value;
use tokio::sync::mpsc;

use super::{Seat, ToAnswer, change, held, present, seats_in};
use crate::edge::App;
use crate::org::audit::{self, Entry};
use crate::org::members::Membership;
use crate::org::routes::beside;
use crate::org::server::{Line, OrgRefusal, Server, read_events};

/// How soon a stream that ended is opened again: at first, and at most, where it keeps failing.
const AGAIN_SOONEST: Duration = Duration::from_millis(500);
const AGAIN_LATEST: Duration = Duration::from_secs(30);
/// A server says something at least this often, if only that it is there. One that does not is
/// taken to be gone.
const SILENT_MOST: Duration = Duration::from_secs(90);
/// How many of the room's last messages an agent is shown with the one it answers.
const SHOWN: usize = 40;

/// A room that is followed.
pub(super) struct Follower {
    /// Has a stream that waits to be opened again opened at once.
    again: Arc<tokio::sync::Notify>,
}

/// Follows a room from here on, unless it is followed already.
pub(super) fn follow(app: &App, org_id: &str, room_id: &str) {
    let at = (org_id.to_string(), room_id.to_string());
    let mut followed = held(&app.org.rooms().followed);
    if let Some(follower) = followed.get(&at) {
        follower.again.notify_one();
        return;
    }
    let again = Arc::new(tokio::sync::Notify::new());
    let follower = Follower {
        again: again.clone(),
    };
    followed.insert(at.clone(), follower);
    drop(followed);
    let app = app.clone();
    tokio::spawn(async move {
        follow_on(&app, &at.0, &at.1, &again).await;
        held(&app.org.rooms().followed).remove(&at);
        // Somebody may have sat down while this ended.
        let seated = seats_in(&app, &at.0, &at.1).await;
        let member = app.org.reach(&at.0);
        if member.is_some() && seated.is_ok_and(|seated| !seated.is_empty()) {
            follow(&app, &at.0, &at.1);
        }
    });
}

async fn follow_on(app: &App, org_id: &str, room_id: &str, again: &tokio::sync::Notify) {
    let mut waits = AGAIN_SOONEST;
    loop {
        let Some(member) = app.org.reach(org_id).filter(|member| !member.has_left()) else {
            return;
        };
        let seats = match seats_in(app, org_id, room_id).await {
            Ok(seats) if seats.is_empty() => return,
            Ok(seats) => seats,
            Err(why) => {
                app.fleet.unread(super::SEATS, &why.0);
                Vec::new()
            }
        };
        match Hearing::open(app, &member, room_id, &seats).await {
            Ok(mut hearing) => {
                waits = AGAIN_SOONEST;
                hearing.hear_on(app).await;
            }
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
            () = again.notified() => {}
        }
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

/// What is asked of the server before the stream is opened.
struct Opened {
    room: Option<Value>,
    recent: Vec<Value>,
    stream: Box<dyn Read + Send>,
}

fn opened(server: &Server, room_id: &str, after: u64) -> Result<Opened, OrgRefusal> {
    Ok(Opened {
        room: room(server, room_id)?,
        recent: until(server, room_id, after, SHOWN)?,
        stream: Box::new(server.events(&format!("/v1/rooms/{room_id}/events"), Some(after))?),
    })
}

/// A room of this member's, as its server lists it.
pub(super) fn room(server: &Server, room_id: &str) -> Result<Option<Value>, OrgRefusal> {
    let said = server.get("/v1/rooms")?;
    let rooms = said["rooms"].as_array().cloned().unwrap_or_default();
    Ok(rooms.into_iter().find(|room| room["room_id"] == room_id))
}

/// The most messages the server gives at once.
const PAGE: u64 = 500;

/// Every message of a room after `after`, oldest first.
pub(super) fn since(
    server: &Server,
    room_id: &str,
    mut after: u64,
    most: usize,
) -> Result<Vec<Value>, OrgRefusal> {
    let mut messages: Vec<Value> = Vec::new();
    loop {
        let path = format!("/v1/rooms/{room_id}/history?after_seq={after}&limit={PAGE}");
        let mut said = server.get(&path)?;
        let page = match said["messages"].take() {
            Value::Array(page) => page,
            _ => return Err(OrgRefusal::unreadable(server.base())),
        };
        let last = page.last().and_then(|message| message["seq"].as_u64());
        let full = page.len() as u64 >= PAGE;
        messages.extend(page);
        match last.filter(|last| *last > after && full && messages.len() < most) {
            Some(last) => after = last,
            None => {
                messages.truncate(most);
                return Ok(messages);
            }
        }
    }
}

/// The last `most` messages of a room.
pub(super) fn newest(
    server: &Server,
    room_id: &str,
    most: usize,
) -> Result<Vec<Value>, OrgRefusal> {
    let mut messages = since(server, room_id, 0, usize::MAX)?;
    let skipped = messages.len().saturating_sub(most);
    Ok(messages.split_off(skipped))
}

/// One message of a room, by its id.
pub(super) fn find(server: &Server, room_id: &str, id: &str) -> Result<Value, OrgRefusal> {
    let messages = since(server, room_id, 0, usize::MAX)?;
    let found = messages
        .into_iter()
        .rev()
        .find(|message| message["id"] == id);
    found.ok_or_else(|| {
        let why = format!("There is no message {id} in this room.");
        OrgRefusal::new(404, "message_not_found", why)
    })
}

/// The last `most` messages of a room up to and with `upto`. Its server lists them from the
/// oldest on, and numbers those of all its rooms together: so it is asked from a place shortly
/// before, and from further back until there are enough.
fn until(server: &Server, room_id: &str, upto: u64, most: usize) -> Result<Vec<Value>, OrgRefusal> {
    let mut back = PAGE;
    loop {
        let from = upto.saturating_sub(back);
        let mut found = since(server, room_id, from, usize::MAX)?;
        found.retain(|message| message["seq"].as_u64().is_some_and(|seq| seq <= upto));
        if found.len() >= most || from == 0 {
            let skipped = found.len().saturating_sub(most);
            return Ok(found.split_off(skipped));
        }
        back = back.saturating_mul(8);
    }
}

impl Hearing {
    async fn open(
        app: &App,
        member: &Arc<Membership>,
        room_id: &str,
        seats: &[Seat],
    ) -> Result<Self, OrgRefusal> {
        let after = seats.iter().map(|seat| seat.memory.after_seq).min();
        let after = after.unwrap_or_default();
        let (server, id) = (member.server(), room_id.to_string());
        let opened = beside(move || opened(&server, &id, after)).await?;
        let (tell, told) = mpsc::unbounded_channel();
        std::thread::Builder::new()
            .name("org-room".into())
            .spawn(move || {
                let _ = read_events(opened.stream, |line| {
                    let told = match line {
                        Line::Alive => Told::Alive,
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
        for message in &opened.recent {
            recent.extend(verify_message(message, room_id, 0, &key));
        }
        let hearing = Self {
            member: member.clone(),
            room_id: room_id.to_string(),
            told,
            recent,
        };
        if let Some(room) = opened.room {
            hearing.settle(app, seats, &room).await;
        }
        Ok(hearing)
    }

    /// Takes in how the room stands now: what it is called, how often agents may answer each
    /// other in it, and whether it was halted while nobody here heard.
    async fn settle(&self, app: &App, seats: &[Seat], room: &Value) {
        let last = self.recent.last().map_or(0, |message| message.ts_ms);
        for seat in seats {
            let key = seat.key();
            let changed = change(app, &key, |seat| {
                if let Some(name) = room["name"].as_str() {
                    seat.room_name = name.to_string();
                }
                seat.group_slug = room["group_slug"].as_str().map(str::to_string);
                seat.max_hops = room["max_hops"].as_u64().unwrap_or(seat.max_hops);
            });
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
        app.org.rooms().turns.halt(&key);
        let stopped = change(app, &key, |seat| {
            let went_on = seat.memory.stopped.is_none();
            seat.memory.stop(StoppedBy::Room, ts_ms);
            went_on
        });
        match stopped.await {
            Ok(Some(true)) => {
                let entry = Entry::by_hand("stopped", &self.room_id, "the whole room was halted");
                audit::note(app, &seat.org_id, entry.agent(&seat.agent_id)).await;
            }
            Ok(_) => {}
            Err(why) => app.fleet.unkept(super::SEATS, &why.0),
        }
    }

    /// Hears the room until its stream ends, or nobody sits in it.
    async fn hear_on(&mut self, app: &App) {
        while let Ok(Some(told)) = tokio::time::timeout(SILENT_MOST, self.told.recv()).await {
            let org_id = self.member.org_id();
            if self.member.has_left() {
                return;
            }
            let seats = match seats_in(app, &org_id, &self.room_id).await {
                Ok(seats) if seats.is_empty() => return,
                Ok(seats) => seats,
                Err(why) => {
                    app.fleet.unread(super::SEATS, &why.0);
                    return;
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
                    if !self.hear(app, seats, &raw).await {
                        return;
                    }
                }
            }
        }
    }

    /// Has everybody who sits here hear one message. `false`: what was heard could not be kept.
    async fn hear(&mut self, app: &App, seats: Vec<Seat>, raw: &Value) -> bool {
        let joined = self.member.joined();
        for seat in seats {
            let after = seat.memory.after_seq;
            let message = match verify_message(raw, &self.room_id, after, &joined.org_public_key) {
                Ok(message) => message,
                Err(NotTaken::AlreadyHeard) => continue,
                // It is no message of the room's: nobody hears it, and it moves nothing on.
                Err(why) => {
                    let entry = Entry::not_taken(&self.room_id, raw, why);
                    audit::note(app, &joined.org_id, entry).await;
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
        // Who was put away, or works for somebody else by now, hears nothing.
        let Some(agent) = present(app, seat) else {
            return true;
        };
        let key = seat.key();
        let handles = seat.mentioned_by(&agent.record);
        let heard = change(app, &key, |seat| {
            let place = Place {
                user_id,
                agent: &agent.record.persona,
                handles: &handles,
                wake: seat.wake,
                max_hops: seat.max_hops,
            };
            seat.memory.hears(message, &place)
        });
        let heard = match heard.await {
            Ok(Some(heard)) => heard,
            Ok(None) => return true,
            Err(why) => {
                app.fleet.unkept(super::SEATS, &why.0);
                return false;
            }
        };
        let turns = &app.org.rooms().turns;
        let kind = match heard {
            Heard::Answer { hop } => {
                let turn = ToAnswer {
                    asked: message.clone(),
                    before: self.recent.clone(),
                    hop,
                };
                turns.add(app, &key, turn);
                return true;
            }
            Heard::Stop => {
                turns.halt(&key);
                "stopped"
            }
            Heard::Resume => "resumed",
            Heard::Quiet(Quiet::HopLimit) => "hop_limit",
            Heard::Quiet(_) => return true,
        };
        let entry = Entry::of(kind, &seat.room_id, message).agent(&seat.agent_id);
        audit::note(app, &seat.org_id, entry).await;
        true
    }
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
