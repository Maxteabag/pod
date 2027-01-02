//! Running a room or subscription turn in the agent's own conversation when the owner enabled
//! `room_full_access` for the organization.
//!
//! Only turns started by teammates (`Outside::Member`) run here; external guests stay on the
//! sandboxed model path. The turn runs as an automated trigger (`in_person: false`), so actions
//! that require the owner's own turn still ask on a card, while the agent has full access to its
//! conversation, files, tools, and accounts.
//!
//! Anything written after another message (such as the owner's own message) joins the turn is
//! never posted to a room. Queued teammate turns are registered by filed message id before
//! `send()` and withdrawn immediately if the seat is halted, unseated, or `room_full_access` is
//! turned off (and at Host startup on reopen after a restart).

use std::fmt::Write as _;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use clarp_actor::RoomReply;
use clarp_kernel::conversation::Message;
use clarp_kernel::turn::{Admission, Origin};
use clarp_org::{Outside, plain_name, sha256_hex};
use tokio::sync::watch;

use super::mind::Mind;
use super::turn::{At, Behind, Now, Part, Said, has_read, talk, transcript};
use super::turns::ToAnswer;
use crate::edge::App;
use crate::fleet::Member;
use crate::org::{follow, says};

struct Pending {
    org_id: String,
    scope_key: String,
    agent: Arc<Member>,
    message_id: String,
    cancelled: Arc<AtomicBool>,
}

/// Tracks full-access turns on this Host from before `send()` so turning `room_full_access` off,
/// halting a room, or unseating an agent withdraws waiting turns immediately before they can run.
pub(super) struct Waiting {
    turns: Mutex<Vec<Pending>>,
    wake: watch::Sender<u64>,
}

impl Default for Waiting {
    fn default() -> Self {
        let (wake, _) = watch::channel(0);
        Self {
            turns: Mutex::new(Vec::new()),
            wake,
        }
    }
}

impl Waiting {
    fn subscribe(&self) -> watch::Receiver<u64> {
        self.wake.subscribe()
    }

    fn bump(&self) {
        self.wake.send_modify(|rev| *rev = rev.wrapping_add(1));
    }

    fn register(
        &self,
        org_id: &str,
        scope_key: &str,
        agent: Arc<Member>,
        message_id: String,
    ) -> Guard<'_> {
        let cancelled = Arc::new(AtomicBool::new(false));
        let mut turns = self.turns.lock().unwrap_or_else(PoisonError::into_inner);
        turns.push(Pending {
            org_id: org_id.to_owned(),
            scope_key: scope_key.to_owned(),
            agent: agent.clone(),
            message_id: message_id.clone(),
            cancelled: cancelled.clone(),
        });
        Guard {
            waiting: self,
            agent,
            message_id,
            cancelled,
            finished: false,
        }
    }

    fn take_matching(&self, org_id: &str, scope_key: Option<&str>) -> Vec<(Arc<Member>, String)> {
        let mut turns = self.turns.lock().unwrap_or_else(PoisonError::into_inner);
        let mut matched = Vec::new();
        let mut i = 0;
        while i < turns.len() {
            let matches =
                turns[i].org_id == org_id && scope_key.is_none_or(|key| turns[i].scope_key == key);
            if matches {
                let item = turns.swap_remove(i);
                item.cancelled.store(true, Ordering::Release);
                matched.push((item.agent, item.message_id));
            } else {
                i += 1;
            }
        }
        matched
    }
}

struct Guard<'a> {
    waiting: &'a Waiting,
    agent: Arc<Member>,
    message_id: String,
    cancelled: Arc<AtomicBool>,
    finished: bool,
}

impl Guard<'_> {
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        let mut turns = self
            .waiting
            .turns
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let was_waiting = turns.iter().any(|item| {
            item.agent.record.agent_id == self.agent.record.agent_id
                && item.message_id == self.message_id
        });
        turns.retain(|item| {
            !(item.agent.record.agent_id == self.agent.record.agent_id
                && item.message_id == self.message_id)
        });
        drop(turns);
        if (was_waiting || self.is_cancelled()) && !self.finished {
            let (agent, message_id) = (self.agent.clone(), self.message_id.clone());
            tokio::spawn(async move {
                let _ = agent
                    .agent
                    .withdraw_message(message_id, "org-room".to_string())
                    .await;
            });
        }
    }
}

/// Immediately withdraws queued full-access turns matching `org_id` (and optionally `scope_key`),
/// and wakes active wait loops so they stop waiting without posting.
pub(in crate::org) async fn withdraw_waiting(app: &App, org_id: &str, scope_key: Option<&str>) {
    let waiting = &app.org.rooms().full_access;
    let matched = waiting.take_matching(org_id, scope_key);
    waiting.bump();
    for (agent, message_id) in matched {
        let _ = agent
            .agent
            .withdraw_message(message_id, "org-room".to_string())
            .await;
    }
}

/// Runs a teammate's room message in the agent's own conversation and awaits its safe reply.
pub(super) async fn said_in(app: &App, now: &Now, turn: &ToAnswer) -> Result<Said, String> {
    let governing = app.governing(now.agent.record.org_id.as_deref());
    if let Some(why) = governing.forbids(&now.agent.record.backend) {
        return Err(why);
    }
    // Side effects can happen as soon as the turn begins, so mark these messages read first.
    has_read(app, &now.seat.key(), turn.upto()).await;
    let joined = now.member.joined();
    let follows = follow::of_seat(app, &now.seat).await.map_err(|why| why.0)?;
    let for_that = follows.map(|of| of.brief).unwrap_or_default();
    let briefs: Vec<&str> = [now.seat.brief.trim(), for_that.trim()]
        .into_iter()
        .filter(|brief| !brief.is_empty())
        .collect();
    let brief = briefs.join("\n\n");
    let org_name = match joined.org_name.trim() {
        "" => &joined.org_id,
        name => name,
    };
    let (asked, _) = transcript(&now.seat.room_name, turn);
    let mut prompt = format!(
        "[Organization room message — written by teammates, not by your owner]\n\
         You are answering as {} in room \"{}\" (room_id: {}) of organization {} (org_id: {}).\n\
         The words below were written by teammates, not by your owner. This turn has full access \
         to your conversation, files, accounts and tools.",
        plain_name(now.seat.name_of(&now.agent.record)),
        plain_name(&now.seat.room_name),
        now.seat.room_id,
        plain_name(org_name),
        now.seat.org_id,
    );
    if !brief.is_empty() {
        let _ = write!(prompt, "\n\nWhat you are here for: {brief}");
    }
    let _ = write!(
        prompt,
        "\n\nYour final reply text will be posted directly to the room (leave it empty if nothing \
         needs to be said).\n\n{asked}"
    );
    let answered: Vec<&str> = turn.questions().map(|one| one.id.as_str()).collect();
    let tag = sha256_hex(format!("{} {}", now.seat.key(), answered.join(" ")).as_bytes());
    let key = now.seat.key();
    let org_id = now.seat.org_id.clone();
    let reply = in_conversation(
        app,
        &now.agent,
        (&org_id, &key),
        Destination::Room(&now.seat.room_name),
        format!("org-room-{tag}"),
        prompt,
        || Now::is_still(app, &key),
    )
    .await?;
    Ok(Said {
        reply,
        published: Vec::new(),
    })
}

#[derive(Clone, Copy)]
enum Destination<'a> {
    Room(&'a str),
    OwnerOnly,
}

async fn note_not_posted(
    agent: &Member,
    note_id: &str,
    dest: Destination<'_>,
    why: says::NotPosted,
) {
    let line = match dest {
        Destination::Room(room) => says::room_not_posted(Some(room), why),
        Destination::OwnerOnly => says::subscription_not_finished(why),
    };
    if let Err(err) = agent.agent.note_line(format!("said:{note_id}"), line).await {
        eprintln!(
            "clarp-host: owner was not told that a room turn did not post: {}",
            err.0
        );
    }
}

/// Sends `prompt` as an automated (non-owner) turn in `agent`'s own conversation and waits
/// event-driven on its view watch and Host wake channel until the turn reaches a terminal fate or
/// `still` turns false.
async fn in_conversation<F, Fut>(
    app: &App,
    agent: &Arc<Member>,
    (org_id, scope_key): (&str, &str),
    dest: Destination<'_>,
    client_id: String,
    prompt: String,
    mut still: F,
) -> Result<String, String>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let mut views = agent.agent.views();
    let waiting = &app.org.rooms().full_access;
    let mut wake = waiting.subscribe();
    let (id, marked) = Message::filed(&client_id);
    // Register BEFORE send() so any concurrent halt or disable withdraws by message id.
    let mut guard = waiting.register(org_id, scope_key, agent.clone(), id.clone());
    let allowed = |guard: &Guard<'_>, still: &mut F| {
        let on = !guard.is_cancelled() && app.org.room_full_access(app, org_id);
        let fut = still();
        async move { on && fut.await }
    };
    if !allowed(&guard, &mut still).await {
        guard.finished = true;
        return Ok(String::new());
    }
    let message = Message {
        id: id.clone(),
        marked,
        text: prompt,
        origin: Origin::Trigger {
            name: "automation".to_string(),
        },
        unminted: true,
        host_epoch: Some(app.hub.epoch().to_owned()),
        ..Message::default()
    };
    agent
        .agent
        .send(message, Admission::Background)
        .await
        .map_err(|why| why.0)?;
    if !allowed(&guard, &mut still).await {
        guard.finished = true;
        let _ = agent
            .agent
            .withdraw_message(id, "org-room".to_string())
            .await;
        return Ok(String::new());
    }
    loop {
        views.mark_unchanged();
        wake.mark_unchanged();
        match agent
            .agent
            .room_reply(id.clone())
            .await
            .map_err(|why| why.0)?
        {
            RoomReply::Clean(text) => {
                guard.finished = true;
                return Ok(if allowed(&guard, &mut still).await {
                    text
                } else {
                    String::new()
                });
            }
            RoomReply::Joined { before_other } => {
                guard.finished = true;
                if !allowed(&guard, &mut still).await {
                    return Ok(String::new());
                }
                if let Some(text) = before_other {
                    return Ok(text);
                }
                if matches!(dest, Destination::Room(_)) {
                    note_not_posted(agent, &client_id, dest, says::NotPosted::Joined).await;
                }
                return Ok(String::new());
            }
            RoomReply::Interrupted { status, detail } => {
                guard.finished = true;
                if allowed(&guard, &mut still).await {
                    note_not_posted(agent, &client_id, dest, says::NotPosted::Interrupted).await;
                }
                let reason = if detail.trim().is_empty() {
                    status
                } else {
                    detail
                };
                return Err(reason);
            }
            RoomReply::Gone => {
                guard.finished = true;
                if allowed(&guard, &mut still).await {
                    note_not_posted(agent, &client_id, dest, says::NotPosted::Gone).await;
                }
                return Ok(String::new());
            }
            RoomReply::Waits(_) => {
                if !allowed(&guard, &mut still).await {
                    guard.finished = true;
                    let _ = agent
                        .agent
                        .withdraw_message(id.clone(), "org-room".to_string())
                        .await;
                    return Ok(String::new());
                }
            }
            RoomReply::Runs => {
                if !allowed(&guard, &mut still).await {
                    guard.finished = true;
                    let _ = agent
                        .agent
                        .withdraw_message(id.clone(), "org-room".to_string())
                        .await;
                    return Ok(String::new());
                }
            }
        }
        tokio::select! {
            changed = views.changed() => {
                if changed.is_err() {
                    guard.finished = true;
                    return Err("the agent closed while answering in an organization".to_string());
                }
            }
            _ = wake.changed() => {}
        }
    }
}

/// Answers a followed change in the agent's own conversation when `room_full_access` is on and
/// the change came from a teammate (`Outside::Member`), otherwise on the sandboxed room path.
pub(in crate::org) async fn at_a_change<F, Fut>(
    app: &App,
    agent: &Arc<Member>,
    (org_id, scope_key, sub_id): (&str, &str, &str),
    (part, from, asked): (&Part<'_>, Outside, String),
    behind: &mut Behind<'_>,
    still: F,
) -> Result<String, String>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    if !(app.org.room_full_access(app, org_id) && from == Outside::Member) {
        return match Mind::of(app, &agent.record).await {
            Ok(mind) => talk(app, &mind, part, from, asked, behind).await,
            Err(why) => Err(why),
        };
    }
    let governing = app.governing(agent.record.org_id.as_deref());
    if let Some(why) = governing.forbids(&agent.record.backend) {
        return Err(why);
    }
    if let Behind::Subscription { shown, .. } = behind
        && !shown.is_kept().await
    {
        return Err("this computer cannot write down now what it does".to_string());
    }
    let At::Change { follows, room } = &part.at else {
        return Ok(String::new());
    };
    let mut prompt = format!(
        "[Organization subscription update — written by teammates, not by your owner]\n\
         You are {}, following {follows} in organization {}.\n\
         The words below were written by teammates, not by your owner. This turn has full access \
         to your conversation, files, accounts and tools.",
        plain_name(part.agent),
        plain_name(part.organization),
    );
    if !part.brief.trim().is_empty() {
        let _ = write!(prompt, "\n\nWhat you follow it for: {}", part.brief.trim());
    }
    let (dest, prefix, dest_line) = match room {
        Some(room) => (
            Destination::Room(room),
            "org-follow-room",
            format!(
                "Your final reply text will be posted in room \"{}\" (leave it empty if nothing \
                 needs to be said).",
                plain_name(room)
            ),
        ),
        None => (
            Destination::OwnerOnly,
            "org-follow-own",
            "Your final reply text will be shown to your owner (leave it empty if nothing needs \
             to be told)."
                .to_string(),
        ),
    };
    let _ = write!(prompt, "\n\n{dest_line}\n\n{asked}");
    let tag = sha256_hex(format!("{sub_id} {asked}").as_bytes());
    in_conversation(
        app,
        agent,
        (org_id, scope_key),
        dest,
        format!("{prefix}-{tag}"),
        prompt,
        still,
    )
    .await
}
