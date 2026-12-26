//! The tools of the fleet, as this Host does them for the Oracle's router.
//!
//! What a tool means and what it answers are the kernel's rules
//! ([`clarp_kernel::oracle::tools`]). Here they are done with this Host's fleet: an agent's
//! state and what it said are read from the agent itself, work is handed on through the
//! Oracle's book of delegations as any delegation is, and a stop is the book's stop of an
//! agent, with other work handed on in the place of what was stopped where that is asked.

use std::sync::Arc;
use std::time::Duration;

use clarp_actor::conversation::Which;
use clarp_kernel::oracle::INTERNAL_PRIMARY_SESSION;
use clarp_kernel::oracle::tools::{self as rules, Agent, Message, Plan, State as Doing};
use clarp_kernel::python;
use serde_json::{Value, json};

use super::delegations;
use crate::edge::App;
use crate::fleet::{AgentRecord, Directory, Member};
use crate::wire;

/// How many active top-level user agents are included in the voice prompt roster.
const VOICE_ROSTER_MOST: usize = clarp_oracle::VOICE_ROSTER_MOST;
/// How many active top-level user agents are included in the enriched router roster.
const ROUTER_ROSTER_MOST: usize = clarp_oracle::ROUTER_ROSTER_MOST;
/// Compact character cap for personality and each recent message snippet in the router roster.
const ROUTER_SNIPPET_SIGNS: usize = clarp_oracle::ROUTER_SNIPPET_SIGNS;
/// How many raw non-automated rows to tail to find recent talk rows.
const ROUTER_TAIL_ROWS: usize = clarp_oracle::ROUTER_TAIL_ROWS;
/// How long an agent has to say what it last talked of: the user waits in the call.
const ROSTER_ANSWERS_WITHIN: Duration = Duration::from_secs(1);

/// What came of a tool.
#[derive(Clone, Default)]
pub(super) struct Done {
    /// What it answered; nothing where it refused, or could not do it.
    pub receipt: Option<Value>,
    /// The agent that was told to leave what it was handed: none of that is told as a
    /// result of the call.
    pub left: Option<String>,
    /// The actual member whose chat was read. Keep this off the voice and live-call wires.
    pub transcript_agent: Option<String>,
}

/// An agent of this Host, as the tools of the fleet know one.
fn known(member: &Member) -> Agent<'_> {
    let record = &member.record;
    Agent {
        agent_id: &record.agent_id,
        persona: &record.persona,
        session: &record.session,
        backend: &record.backend,
        personality: &record.personality,
        archived: record.archived_at_ms.is_some(),
        janitor: record.is_janitor,
    }
}

/// The agents of this Host, as the tools of the fleet know them. Its janitors and internal
/// Oracle agent are apart from its roster, and no user-facing tool resolves or lists them.
fn agents(directory: &Directory) -> Vec<Agent<'_>> {
    let roster = directory.members.iter();
    roster.map(|member| known(member)).collect()
}

/// An exact user session, never a persona or an agent ID used as an alias.
pub(super) fn live_contact<'a>(directory: &'a Directory, session: &str) -> Option<&'a Arc<Member>> {
    directory
        .by_session(session)
        .filter(|member| member.record.archived_at_ms.is_none() && !member.record.is_janitor)
}

pub(super) fn pinned_contact(app: &App, session: &str, id: &str) -> Option<Arc<Member>> {
    live_contact(&app.fleet.directory(), session)
        .filter(|member| member.record.agent_id == id)
        .cloned()
}

/// Whether a record is a live, top-level user agent eligible for the recency-sorted voice and
/// router rosters.
fn is_top_level_user_agent(record: &AgentRecord) -> bool {
    clarp_oracle::is_top_level_user_agent(
        record.archived_at_ms.is_some(),
        record.is_janitor,
        record.is_oracle_internal,
        record.is_helper(),
        record.parent_agent_id.as_deref(),
    )
}

/// Most recent activity timestamp (epoch ms) observed for a member.
fn activity_ms(member: &Member) -> i64 {
    let view = member.agent.view();
    let mut best = member.record.created_at_ms;
    best = best.max(view.last_real_message_ms);
    best = best.max(view.latest_turn_start);
    if let Some(at) = view.latest_turn_activity {
        best = best.max(at);
    }
    if let Some(at) = view.status.completed_at_ms {
        best = best.max(at);
    }
    if let Some(live) = view.status.live.as_ref() {
        best = best.max(live.started_at_ms);
    }
    if let Some(last) = view.status.last.as_ref() {
        best = best.max(last.ended_at_ms);
    }
    if let Some(newest) = view.newest.as_ref() {
        best = best.max(newest.ts_ms);
    }
    best
}

/// Live top-level user agents ordered by most recent activity descending, then focus, then session.
fn active_top_level(directory: &Directory, limit: usize) -> Vec<(Arc<Member>, i64, bool)> {
    let focus = directory.focus.as_deref();
    let mut ranked: Vec<(Arc<Member>, i64, bool)> = directory
        .members
        .iter()
        .filter(|member| is_top_level_user_agent(&member.record))
        .map(|member| {
            let focused = focus == Some(member.record.agent_id.as_str());
            (member.clone(), activity_ms(member), focused)
        })
        .collect();
    ranked.sort_by(|a, b| {
        clarp_oracle::compare_roster_rank(
            (a.1, a.2, a.0.record.session.as_str()),
            (b.1, b.2, b.0.record.session.as_str()),
        )
    });
    ranked.truncate(limit);
    ranked
}

/// Compact recency-sorted roster for the voice prompt (top 40 top-level user agents).
/// Never exposes `oracle-internal` in `agents` or `oracle_contact`.
pub(super) fn voice_roster(directory: &Directory, contact: &str) -> Value {
    let ranked = active_top_level(directory, VOICE_ROSTER_MOST);
    let shown: Vec<Agent<'_>> = ranked.iter().map(|(member, _, _)| known(member)).collect();
    let shown_contact = clarp_oracle::shown_contact_session(contact, INTERNAL_PRIMARY_SESSION);
    let mut roster = rules::list_agents(&shown, shown_contact);
    if shown_contact.is_empty() {
        roster["has_internal_primary"] = json!(true);
    }
    roster
}

/// Enriched recency-sorted roster for the router (top 25 top-level user agents) with cwd, focus,
/// recency age, truncated personality, and up to 2 tightly-truncated recent user/assistant
/// messages (strictly gated on `speaks_to_cloud() && !bound()`). Never exposes `oracle-internal`.
pub(super) async fn router_roster(app: &App, contact: &str) -> Value {
    let now_ms = app.clock.now_ms();
    let ranked = {
        let directory = app.fleet.directory();
        active_top_level(&directory, ROUTER_ROSTER_MOST)
    };
    // Each agent answers from its own thread, which a slow disk can hold for seconds. They
    // are asked together, and one that does not answer is shown without its talk.
    let asked = ranked.iter().map(|(member, _, _)| {
        let member = member.clone();
        async move {
            let rows = said(&member, ROUTER_TAIL_ROWS);
            let rows = tokio::time::timeout(ROSTER_ANSWERS_WITHIN, rows).await;
            rows.ok().flatten().unwrap_or_default()
        }
    });
    let talks = futures_util::future::join_all(asked).await;
    let mut shown = Vec::with_capacity(ranked.len());
    for ((member, last_ms, focused), rows) in ranked.into_iter().zip(talks) {
        let record = &member.record;
        let last_activity_age = rules::age_text((last_ms > 0).then_some(last_ms), now_ms);
        let recent_messages = if permits_transcript(&member) {
            let talk: Vec<clarp_oracle::TalkMessage<'_>> = rows
                .iter()
                .map(|row| clarp_oracle::TalkMessage {
                    role: &row.role,
                    text: &row.text,
                })
                .collect();
            clarp_oracle::format_router_recent_messages(&talk, python::strip, python::first)
        } else {
            Vec::new()
        };
        shown.push(json!({
            "name": record.persona,
            "session": record.session,
            "backend": record.backend,
            "cwd": record.cwd,
            "focused": focused,
            "last_activity_age": last_activity_age,
            "personality": python::first(&record.personality, ROUTER_SNIPPET_SIGNS),
            "recent_messages": recent_messages,
        }));
    }
    clarp_oracle::build_router_roster_payload(shown, contact, INTERNAL_PRIMARY_SESSION)
}

/// A message of an agent's conversation, as it was read.
struct Said {
    id: String,
    role: String,
    text: String,
    timestamp: String,
    at_ms: i64,
}

pub(super) fn permits_transcript(member: &Member) -> bool {
    member.record.speaks_to_cloud() && !member.record.bound()
}

/// The newest messages of an agent's own talk, the oldest first: without what a watcher or
/// the Host's routine began.
///
/// The Oracle's voice is a provider's in the cloud: an agent whose words stay off the cloud
/// (`cloud_speech` off) is told of with none of them.
async fn said(member: &Member, most: usize) -> Option<Vec<Said>> {
    if !permits_transcript(member) {
        return Some(Vec::new());
    }
    let page = member
        .agent
        .tail(most, Which::WithoutAutomated)
        .await
        .ok()?;
    let rows = page.entries.iter().map(|entry| {
        let row = wire::row(entry);
        let of = |name: &str| row[name].as_str().unwrap_or("").to_string();
        Said {
            id: of("id"),
            role: of("role"),
            text: of("text"),
            timestamp: of("timestamp"),
            at_ms: entry.ts_ms,
        }
    });
    Some(rows.collect())
}

/// The newest messages between an agent and its user, the oldest first: whether the agent wrote
/// it, and its words.
pub(super) async fn newest_said(member: &Member, most: usize) -> Vec<(bool, String)> {
    let rows = said(member, most).await.unwrap_or_default();
    let talk = rows.into_iter().filter_map(|row| match row.role.as_str() {
        "assistant" => Some((true, row.text)),
        "user" => Some((false, row.text)),
        _ => None,
    });
    talk.collect()
}

fn messages(rows: &[Said]) -> Vec<Message<'_>> {
    let rows = rows.iter().map(|row| Message {
        id: &row.id,
        role: &row.role,
        text: &row.text,
        timestamp: &row.timestamp,
        at_ms: row.at_ms,
    });
    rows.collect()
}

/// What a tool is to do, without the agents it was found among: so that it can be done
/// while the fleet goes on.
enum Todo {
    Answer(Value),
    Status(Arc<Member>),
    Messages(Arc<Member>),
    Transcript(Arc<Member>, usize),
    Stop(Arc<Member>, Option<(String, String)>),
    Hand(Arc<Member>, String, String),
}

/// Does what a router wants done with a tool, for the one whose call it is.
pub(super) async fn execute(app: &App, who: (&str, &str), wanted: (&str, &Value, &str)) -> Done {
    execute_for_call(app, who, wanted, None).await
}

pub(super) async fn execute_for_call(
    app: &App,
    who: (&str, &str),
    wanted: (&str, &Value, &str),
    direct_agent_id: Option<&str>,
) -> Done {
    let mut done = Done::default();
    done.receipt = answered(app, who, wanted, direct_agent_id, &mut done).await;
    done
}

/// A refused tool can still have stopped an agent before its replacement failed.
async fn answered(
    app: &App,
    (principal, contact): (&str, &str),
    wanted: (&str, &Value, &str),
    direct_agent_id: Option<&str>,
    done: &mut Done,
) -> Option<Value> {
    if direct_agent_id.is_some() && wanted.0 != "investigate_with_oracle" {
        return None;
    }
    let todo = if wanted.0 == "list_agents" {
        let directory = app.fleet.directory();
        let agents = agents(&directory);
        let shown_contact = if contact == INTERNAL_PRIMARY_SESSION {
            ""
        } else {
            contact
        };
        let mut answer = rules::list_agents(&agents, shown_contact);
        answer["has_internal_primary"] = json!(true);
        Todo::Answer(answer)
    } else if wanted.0 == "investigate_with_oracle"
        && (direct_agent_id.is_some() || contact.is_empty() || contact == INTERNAL_PRIMARY_SESSION)
    {
        // Plan against the selected member alone. Another agent may now
        // answer to this session as a persona, even while both are live.
        let member = match direct_agent_id {
            Some(id) => pinned_contact(app, contact, id)?,
            None => super::ensure_internal_primary(app).await.ok()?,
        };
        let planned = {
            let target = [known(&member)];
            match rules::plan(wanted, principal, &target, &member.record.session).ok()? {
                Plan::Answer(answer) => Ok(answer),
                Plan::Hand {
                    operation_id,
                    request,
                    ..
                } => Err((operation_id, request)),
                _ => return None,
            }
        };
        match planned {
            Ok(answer) => Todo::Answer(answer),
            Err((operation_id, request)) => Todo::Hand(member, operation_id, request),
        }
    } else {
        let directory = app.fleet.directory();
        let agents = agents(&directory);
        let member = |agent: &Agent| directory.named(agent.agent_id).cloned();
        match rules::plan(wanted, principal, &agents, contact).ok()? {
            Plan::Answer(answer) => Todo::Answer(answer),
            Plan::Status(agent) => Todo::Status(member(agent)?),
            Plan::Messages(agent) => Todo::Messages(member(agent)?),
            Plan::Transcript(agent, limit) => Todo::Transcript(member(agent)?, limit),
            Plan::Stop { agent, follow } => Todo::Stop(member(agent)?, follow),
            Plan::Hand {
                agent,
                operation_id,
                request,
            } => Todo::Hand(member(agent)?, operation_id, request),
        }
    };
    let now_ms = app.clock.now_ms();
    match todo {
        Todo::Answer(answer) => Some(answer),
        Todo::Status(member) => {
            let rows = said(&member, rules::STATUS_MESSAGES).await?;
            let view = member.agent.view();
            let focused = false;
            let (newest, ended) = (view.newest.as_ref(), view.ended.as_ref());
            let row = wire::summary(
                &member.record,
                &view.status,
                view.backend,
                newest,
                ended,
                focused,
            );
            // What an agent bound to a provider of its own is doing (its tools, its commands)
            // is not told to the Oracle's model either: only that it works.
            let nothing = Value::Null;
            let latest = Doing {
                kind: row["latest_state"].as_str().unwrap_or(""),
                detail: if member.record.bound() {
                    &nothing
                } else {
                    &row["activity"]
                },
                at_ms: row["latest_state_ts"].as_i64().filter(|at| *at > 0),
            };
            let rows = messages(&rows);
            Some(rules::status(&known(&member), Some(latest), &rows, now_ms))
        }
        Todo::Messages(member) => {
            let rows = said(&member, 2 * rules::MESSAGES_READ).await?;
            done.transcript_agent = Some(member.record.agent_id.clone());
            Some(rules::messages(&known(&member), &messages(&rows), now_ms))
        }
        Todo::Transcript(member, limit) => {
            let rows = said(&member, 2 * limit).await?;
            done.transcript_agent = Some(member.record.agent_id.clone());
            let rows = messages(&rows);
            Some(rules::transcript(&known(&member), &rows, limit, now_ms))
        }
        Todo::Stop(member, follow) => {
            let session = member.record.session.as_str();
            delegations::called_off(app, principal, session)
                .await
                .ok()?;
            done.left = Some(session.to_string());
            let Some((operation_id, request)) = follow else {
                return Some(rules::stopped());
            };
            // What is handed on in the place of what was stopped is not held by the stop.
            member.agent.resume("oracle".to_string()).await.ok()?;
            handed(app, principal, (&operation_id, session, &request), None).await
        }
        Todo::Hand(member, operation_id, request) => {
            let session = member.record.session.as_str();
            let work = (operation_id.as_str(), session, request.as_str());
            handed(app, principal, work, direct_agent_id).await
        }
    }
}

/// Hands an agent work under a name, as a request for a delegation does: taken once
/// however often it is asked. Says what a router is answered; `None`: it was not taken.
async fn handed(
    app: &App,
    owner: &str,
    (operation_id, session, request): (&str, &str, &str),
    direct_agent_id: Option<&str>,
) -> Option<Value> {
    let work = (operation_id, session, request);
    let taken = delegations::handed_internal(app, owner, work, direct_agent_id)
        .await
        .ok()?;
    let status = taken["status"].as_str()?;
    let shown_session = clarp_oracle::shown_handed_session(session, INTERNAL_PRIMARY_SESSION);
    Some(rules::handed(status, operation_id, shown_session))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use futures_util::FutureExt;

    #[tokio::test]
    async fn direct_dispatch_rechecks_the_agent_id_after_waiting_for_the_book() {
        let place = crate::unkept::at_the_port::place("oracle-direct-reuse");
        let app = place.app().await;
        let create = |name: &str| {
            let request = serde_json::from_value(json!({
                "name": name, "session": "alpha", "backend": "scripted"
            }))
            .unwrap();
            app.fleet.create(request)
        };
        let original = create("Casey").await.unwrap().unwrap();
        let who = ("phone", "alpha");
        let args = json!({"request":"Check the pump."});
        let wanted = ("investigate_with_oracle", &args, "first");
        let pin = Some(original.agent_id.as_str());

        // Let the tool plan and ask for the message fate, but hold the book.
        // The next fate reply fences the first on the same agent's mailbox.
        let held = app.oracle.delegations.lock().await;
        let pending = execute_for_call(&app, who, wanted, pin);
        tokio::pin!(pending);
        assert!(pending.as_mut().now_or_never().is_none());
        let member = app.member("alpha").unwrap();
        assert_eq!(
            member.agent.fate("barrier".into()).await.unwrap(),
            clarp_actor::TurnFate::Unknown
        );
        assert!(pending.as_mut().now_or_never().is_none());

        assert!(app.fleet.remove("alpha".into()).await.unwrap());
        let replacement = create("Robin").await.unwrap().unwrap();
        assert_eq!(replacement.session, original.session);
        assert_ne!(replacement.agent_id, original.agent_id);
        drop(held);
        assert!(pending.await.receipt.is_none());
        // Further turns of the same call cannot use the replacement either.
        let next = ("investigate_with_oracle", &args, "second");
        assert!(
            execute_for_call(&app, who, next, pin)
                .await
                .receipt
                .is_none()
        );
        assert!(delegations::all(&app).await.unwrap().is_empty());
        // Even if replacement happens after the book check, the actual
        // receiver must carry the same identity at the dispatch boundary.
        let stale = clarp_protocol::requests::SendRequest {
            session: "alpha".into(),
            text: "Only for Casey".into(),
            ..Default::default()
        };
        assert!(
            crate::edge::send_oracle_message(
                &app,
                stale,
                crate::edge::OracleDestination::Direct(&original.agent_id)
            )
            .await
            .is_err()
        );
        let member = app.member("alpha").unwrap();
        let rows = member.agent.tail(10, Which::All).await.unwrap();
        assert!(rows.entries.is_empty());

        // The operator still accepts a persona explicitly picked by the user.
        let status = json!({"agent":"Robin"});
        let done = execute(&app, who, ("get_agent_status", &status, "status")).await;
        assert_eq!(done.receipt.unwrap()["session"], "alpha");
    }
}
