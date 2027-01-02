//! Running a room or subscription turn in the agent's own conversation when the owner enabled
//! `room_full_access` for the organization.
//!
//! Only turns started by teammates (`Outside::Member`) run here; external guests stay on the
//! sandboxed model path. The turn runs as an automated trigger (`in_person: false`), so actions
//! that require the owner's own turn still ask on a card, while the agent has full access to its
//! conversation, files, tools, and accounts.

use std::fmt::Write as _;
use std::future::Future;

use clarp_actor::TurnFate;
use clarp_kernel::conversation::Message;
use clarp_kernel::turn::{Admission, Origin};
use clarp_org::{plain_name, sha256_hex};

use super::turn::{At, Behind, Now, Part, Said, has_read, transcript};
use super::turns::ToAnswer;
use crate::edge::App;
use crate::fleet::Member;
use crate::org::follow;

/// Runs a teammate's room message in the agent's own conversation and awaits its final reply.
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
        "[Organization room message — full access enabled by your owner]\n\
         You are answering as {} in room \"{}\" (room_id: {}) of organization {} (org_id: {}).\n\
         Your owner enabled full access for teammate turns in this organization, so you may use \
         your own conversation, files, accounts and tools.",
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
    let reply = in_conversation(
        &now.agent,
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

/// Sends `prompt` as an automated (non-owner) turn in `agent`'s own conversation and waits
/// event-driven on its view watch until the turn reaches a terminal fate or `still` turns false.
pub(in crate::org) async fn in_conversation<F, Fut>(
    agent: &Member,
    client_id: String,
    prompt: String,
    mut still: F,
) -> Result<String, String>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let mut views = agent.agent.views();
    let (id, marked) = Message::filed(&client_id);
    let message = Message {
        id: id.clone(),
        marked,
        text: prompt,
        origin: Origin::Trigger {
            name: "automation".to_string(),
        },
        unminted: true,
        ..Message::default()
    };
    agent
        .agent
        .send(message, Admission::Background)
        .await
        .map_err(|why| why.0)?;
    loop {
        views.mark_unchanged();
        match agent.agent.fate(id.clone()).await.map_err(|why| why.0)? {
            TurnFate::Ended { status, text, .. } if status == "completed" => return Ok(text),
            TurnFate::Ended { status, text, .. } => {
                let detail = if text.trim().is_empty() { status } else { text };
                return Err(detail);
            }
            TurnFate::Gone | TurnFate::Unknown => return Ok(String::new()),
            TurnFate::Waits | TurnFate::Runs => {}
        }
        if !still().await {
            return Ok(String::new());
        }
        if views.changed().await.is_err() {
            return Err("the agent closed while answering in an organization".to_string());
        }
    }
}

/// Runs a followed-change turn in the agent's own conversation when `room_full_access` is on and
/// the change came from a teammate (`Outside::Member`).
pub(in crate::org) async fn at_a_change<F, Fut>(
    app: &App,
    agent: &Member,
    sub_id: &str,
    part: &Part<'_>,
    asked: String,
    behind: &mut Behind<'_>,
    still: F,
) -> Result<String, String>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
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
        "[Organization subscription update — full access enabled by your owner]\n\
         You are {}, following {follows} in organization {}.\n\
         Your owner enabled full access for teammate turns in this organization, so you may use \
         your own conversation, files, accounts and tools.",
        plain_name(part.agent),
        plain_name(part.organization),
    );
    if !part.brief.trim().is_empty() {
        let _ = write!(prompt, "\n\nWhat you follow it for: {}", part.brief.trim());
    }
    let dest = match room {
        Some(room) => format!(
            "Your final reply text will be posted in room \"{}\" (leave it empty if nothing needs \
             to be said).",
            plain_name(room)
        ),
        None => "Your final reply text will be shown to your owner (leave it empty if nothing \
                 needs to be told)."
            .to_string(),
    };
    let _ = write!(prompt, "\n\n{dest}\n\n{asked}");
    let tag = sha256_hex(format!("{sub_id} {asked}").as_bytes());
    in_conversation(agent, format!("org-follow-{tag}"), prompt, still).await
}
