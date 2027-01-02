//! Links from an agent's command line: `pod-agent-artifacts link`, `links` and `end-link`.
//!
//! A link lets anybody in who has it, and what an agent reads can tell it to make one. So it
//! makes and ends links only in a turn in which its user wrote to it themselves, for as long as
//! that turn runs, and not where a room, another agent or a schedule began it. There it can ask
//! them for one on a card ([`super::asking`]). It is given the links it made, and of the others
//! only how they stand.

use std::sync::Arc;

use clarp_actor::conversation::{Versioned, Which};
use clarp_kernel::conversation::Entry;
use clarp_kernel::turn_identity::Standing;
use serde_json::{Value, json};

use super::asking::{self, Asking};
use super::making::{self, Wish};
use super::routes::{DEFAULT_LIFE, end_link, looked_at};
use super::{link_row, of_artifact};
use crate::artifact_tool::parse;
use crate::edge::{ApiError, App};
use crate::fleet::Member;
use crate::janitors::reading;
use crate::library;
use crate::tools::ToolCall;
use crate::turn_identity::TURN_ENV;

const NOT_ASKED: &str = "this is your user's to decide: a link is made without asking only in a turn \
    in which they wrote to you, and while it runs. Ask them on a card for one link, and go on with \
    your other work: link ARTIFACT_ID --ask [--to WHOM] with the same options";
const UNCHECKED: &str = "No link was made. Whether it goes all the same is your user's to say, on a \
    card: link ARTIFACT_ID --ask with the same options";
const NOT_ASKED_TO_END: &str = "only your user can ask for this, in a message of their own to you, and \
    while that turn runs. Tell them which link you would end, and go on with your other work";
/// So many rows are read at a time to find what a turn was told.
const ROWS: usize = 200;

fn told(error: ApiError) -> String {
    error.message().to_owned()
}

/// The agent or the janitor that calls, and whether its user wrote to it in this turn.
async fn caller(app: &App, call: &ToolCall) -> Result<(Arc<Member>, bool), String> {
    let token = call.env.get(TURN_ENV).map(|token| token.trim());
    whose_turn(app, token).await
}

/// Whether the user wrote this row themselves, also where the front desk handed on to the worker,
/// word for word, what they wrote while it worked. What an agent's tool sent or asked for stands as
/// theirs where it names no agent, and is none of their words.
fn wrote(row: &Versioned) -> bool {
    let Entry::Message(said) = &row.entry else {
        return false;
    };
    let by_the_front_desk = said.origin.is_front_desk() && said.sender.is_none();
    let is_handed_on = by_the_front_desk && row.coordination.is_none();
    (reading::by_user(row) || is_handed_on) && !said.by_a_tool
}

/// The agent or the janitor whose turn shows itself by this, and whether its user wrote to it in
/// that turn, which still runs. By the same rule it hands on to an organization what came by a
/// link. Once the turn is over, neither what it left running nor what the agent goes on with by
/// itself does that on the user's word. One that waits for a tool, a job or a card is not over.
pub(crate) async fn whose_turn(
    app: &App,
    token: Option<&str>,
) -> Result<(Arc<Member>, bool), String> {
    let claimed = crate::coordination::token_of(app, token).await;
    let Some((agent_id, turn)) = claimed.map_err(told)? else {
        return Err("this needs a turn of an agent's own".to_owned());
    };
    let directory = app.fleet.directory();
    let oracle = directory.oracle_internal();
    let member = directory.anyone(&agent_id);
    let member = member.or(oracle.filter(|member| member.record.agent_id == agent_id));
    let member = member.cloned();
    let member = member.ok_or("this agent is not here any more")?;
    let agent = member.agent.clone();
    if agent.standing(turn).await.map_err(|why| why.0)? != Standing::Live {
        return Ok((member, false));
    }
    let mut page = agent.tail(ROWS, Which::All).await;
    loop {
        let read = page.map_err(|why| why.0)?;
        let of_it = |number: Option<u64>| number == Some(turn);
        let asked = read.entries.iter().any(|row| {
            let into = row.read_into.as_ref().map(|into| into.turn);
            wrote(row) && (of_it(row.turn_number) || of_it(into))
        });
        let older = read.entries.iter().any(|row| {
            let number = row.turn_number;
            number.is_some_and(|number| number < turn)
        });
        let first = read.entries.first().map(|row| row.entry.id().to_owned());
        let (Some(first), false, false, true) = (first, asked, older, read.has_more) else {
            return Ok((member, asked));
        };
        match agent.before(first, ROWS, Which::All).await {
            Ok(Some(next)) => page = Ok(next),
            Ok(None) => return Ok((member, false)),
            Err(why) => return Err(why.0),
        }
    }
}

async fn asked_for(app: &App, call: &ToolCall) -> Result<String, String> {
    match caller(app, call).await? {
        (member, true) => Ok(member.record.session.clone()),
        (_, false) => Err(NOT_ASKED_TO_END.to_owned()),
    }
}

/// An agent shares nothing it may not read itself.
async fn may_read(app: &App, call: &ToolCall, artifact_id: &str) -> Result<(), String> {
    let reader = crate::bound_privacy::reader_of_call(app, call, false);
    let reader = reader.await.map_err(told)?;
    let found = library::readable(app, &reader, artifact_id).await;
    found.map_err(told)?.ok_or("artifact not found")?;
    Ok(())
}

/// `7d`, `12h` or `30m`, in milliseconds.
fn life(given: &str) -> Result<i64, String> {
    let wrong = || format!("--expires is like 7d, 12h or 30m, not {given}");
    let unit = given.chars().last().ok_or_else(wrong)?;
    let count: i64 = given[..given.len() - unit.len_utf8()]
        .parse()
        .map_err(|_| wrong())?;
    let minutes = match unit {
        'd' => 24 * 60,
        'h' => 60,
        'm' => 1,
        _ => return Err(wrong()),
    };
    count
        .checked_mul(minutes * 60_000)
        .filter(|life| *life > 0)
        .ok_or_else(wrong)
}

/// `link ARTIFACT_ID [--expires 7d] [--one-person] [--from NAME] [--ask [--to WHOM]]`
pub(crate) async fn link(app: &App, call: &ToolCall, args: &[String]) -> Result<Value, String> {
    let options = ["--expires", "--from", "--to"];
    let flags = ["--one-person", "--ask"];
    let parsed = parse(args, &options, &flags, &["artifact_id"])?;
    let life = parsed.option("--expires").map_or(Ok(DEFAULT_LIFE), life)?;
    let artifact_id = &parsed.positional[0];
    let (member, asked) = caller(app, call).await?;
    may_read(app, call, artifact_id).await?;
    let one_person = parsed.flags.contains("--one-person");
    let from_name = parsed.option("--from").unwrap_or_default().to_owned();
    if parsed.flags.contains("--ask") {
        let asking = Asking {
            artifact_id: artifact_id.clone(),
            life,
            one_person,
            from_name,
            whom: parsed.option("--to").unwrap_or_default().to_owned(),
        };
        return asking::ask(app, &member, asking).await;
    }
    if parsed.option("--to").is_some() {
        return Err("--to goes with --ask".to_owned());
    }
    if !asked {
        return Err(NOT_ASKED.to_owned());
    }
    let now = app.clock.now_ms();
    let wish = Wish {
        expires_at: now.saturating_add(life),
        one_person,
        from_name,
        says: None,
        asked: String::new(),
        unchecked: String::new(),
    };
    let made = making::make(app, artifact_id, wish, &member.record.session).await;
    let (row, said) = made.map_err(|why| match why.told()["error"] == making::UNCHECKED {
        true => format!("{} {UNCHECKED}", told(why)),
        false => told(why),
    })?;
    let place = app.share_links.place().map_err(told)?;
    let mut answer = said.row();
    answer["link"] = link_row(place, &row, now, true);
    Ok(answer)
}

/// `links ARTIFACT_ID`
pub(crate) async fn links(app: &App, call: &ToolCall, args: &[String]) -> Result<Value, String> {
    let parsed = parse(args, &[], &[], &["artifact_id"])?;
    let artifact_id = &parsed.positional[0];
    let (member, _) = caller(app, call).await?;
    may_read(app, call, artifact_id).await?;
    let place = app.share_links.place().map_err(told)?;
    let checked = looked_at(app, of_artifact(place, artifact_id)).await;
    let now = app.clock.now_ms();
    let rows: Vec<Value> = of_artifact(place, artifact_id)
        .iter()
        .map(|row| link_row(place, row, now, row.made_by == member.record.session))
        .collect();
    Ok(json!({ "artifact_id": artifact_id, "checked": checked, "links": rows }))
}

/// `end-link ARTIFACT_ID LINK_ID`
pub(crate) async fn end(app: &App, call: &ToolCall, args: &[String]) -> Result<Value, String> {
    let parsed = parse(args, &[], &[], &["artifact_id", "link_id"])?;
    let [artifact_id, link_id] = &parsed.positional[..] else {
        return Err("end-link needs an artifact and a link".to_owned());
    };
    let session = asked_for(app, call).await?;
    may_read(app, call, artifact_id).await?;
    let row = end_link(app, artifact_id, link_id).await.map_err(told)?;
    let place = app.share_links.place().map_err(told)?;
    let with_url = row.made_by == session;
    Ok(json!({ "link": link_row(place, &row, app.clock.now_ms(), with_url) }))
}
