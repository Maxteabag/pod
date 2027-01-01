//! Links from an agent's command line: `pod-agent-artifacts link`, `links` and `end-link`.
//!
//! A link lets anybody in who has it, and what an agent reads can tell it to make one. So it
//! makes and ends links only in a turn in which its user wrote to it themselves, and not where a
//! room, another agent or a schedule began it. It is given the links it made, and of the others
//! only how they stand.

use clarp_actor::conversation::Which;
use serde_json::{Value, json};

use super::making::{self, Wish};
use super::routes::{DEFAULT_LIFE, end_link, looked_at};
use super::{link_row, of_artifact};
use crate::artifact_tool::parse;
use crate::edge::{ApiError, App};
use crate::janitors::reading;
use crate::library;
use crate::tools::ToolCall;
use crate::turn_identity::TURN_ENV;

const NOT_ASKED: &str = "only your user can ask for this, in a message of their own to you. Tell \
    them what you would share and why; they can also do it with Share on the artifact";
/// So many rows are read at a time to find what a turn was told.
const ROWS: usize = 200;

fn told(error: ApiError) -> String {
    error.message().to_owned()
}

/// The session of the agent that calls, and whether its user wrote to it in this turn.
async fn caller(app: &App, call: &ToolCall) -> Result<(String, bool), String> {
    let token = call.env.get(TURN_ENV).map(|token| token.trim());
    let claimed = crate::coordination::token_of(app, token).await;
    let Some((agent_id, turn)) = claimed.map_err(told)? else {
        return Err("this needs a turn of an agent's own".to_owned());
    };
    let (session, agent) = {
        let directory = app.fleet.directory();
        let member = directory.by_id(&agent_id);
        let member = member.ok_or("this agent is not here any more")?;
        (member.record.session.clone(), member.agent.clone())
    };
    let mut page = agent.tail(ROWS, Which::All).await;
    loop {
        let read = page.map_err(|why| why.0)?;
        let of_it = |number: Option<u64>| number == Some(turn);
        let asked = read.entries.iter().any(|row| {
            let into = row.read_into.as_ref().map(|into| into.turn);
            reading::by_user(row) && (of_it(row.turn_number) || of_it(into))
        });
        let older = read.entries.iter().any(|row| {
            let number = row.turn_number;
            number.is_some_and(|number| number < turn)
        });
        let first = read.entries.first().map(|row| row.entry.id().to_owned());
        let (Some(first), false, false, true) = (first, asked, older, read.has_more) else {
            return Ok((session, asked));
        };
        match agent.before(first, ROWS, Which::All).await {
            Ok(Some(next)) => page = Ok(next),
            Ok(None) => return Ok((session, false)),
            Err(why) => return Err(why.0),
        }
    }
}

async fn asked_for(app: &App, call: &ToolCall) -> Result<String, String> {
    match caller(app, call).await? {
        (session, true) => Ok(session),
        (_, false) => Err(NOT_ASKED.to_owned()),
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

/// `link ARTIFACT_ID [--expires 7d] [--one-person] [--from NAME]`
pub(crate) async fn link(app: &App, call: &ToolCall, args: &[String]) -> Result<Value, String> {
    let options = ["--expires", "--from"];
    let parsed = parse(args, &options, &["--one-person"], &["artifact_id"])?;
    let life = parsed.option("--expires").map_or(Ok(DEFAULT_LIFE), life)?;
    let artifact_id = &parsed.positional[0];
    let session = asked_for(app, call).await?;
    may_read(app, call, artifact_id).await?;
    let now = app.clock.now_ms();
    let wish = Wish {
        expires_at: now.saturating_add(life),
        one_person: parsed.flags.contains("--one-person"),
        from_name: parsed.option("--from").unwrap_or_default().to_owned(),
    };
    let made = making::make(app, artifact_id, wish, &session).await;
    let (row, private) = made.map_err(told)?;
    let place = app.share_links.place().map_err(told)?;
    Ok(json!({
        "link": link_row(place, &row, now, true),
        "looks_private": private.row(),
    }))
}

/// `links ARTIFACT_ID`
pub(crate) async fn links(app: &App, call: &ToolCall, args: &[String]) -> Result<Value, String> {
    let parsed = parse(args, &[], &[], &["artifact_id"])?;
    let artifact_id = &parsed.positional[0];
    let (session, _) = caller(app, call).await?;
    may_read(app, call, artifact_id).await?;
    let place = app.share_links.place().map_err(told)?;
    let checked = looked_at(app, of_artifact(place, artifact_id)).await;
    let now = app.clock.now_ms();
    let rows: Vec<Value> = of_artifact(place, artifact_id)
        .iter()
        .map(|row| link_row(place, row, now, row.made_by == session))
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
