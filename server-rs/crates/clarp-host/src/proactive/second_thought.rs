//! Track A, Second Thought: when a turn the user asked for completes in a chat where it is on, a
//! frontier model re-reads the conversation read-only, with the web to verify, and speaks up in
//! that chat only when it found something that would change what the user does. Silent, it
//! leaves nothing in the chat.
//!
//! It is woken by the chat's own events, so an agent nobody talks to costs nothing.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use clarp_actor::conversation::Which;
use clarp_kernel::turn::{Outcome, Settled};
use serde_json::Value;
use tokio::sync::broadcast::error::RecvError;

use super::{Settings, Track, exchanges, ledger};
use crate::config::EffectiveGateway;
use crate::edge::App;
use crate::fleet::Member;
use crate::hub::PreviewKind;

/// The prompt of the eval of 25 Dec 2026 (13 of 15 spoken checks useful on the frontier model, none
/// harmful), with the user unnamed and the Host's own zone.
const PROMPT: &str = "You're a sharp teammate of the user's, lingering on an answer one of their AI \
agents just gave them. Below is the real conversation up to and including that agent's quick reply \
(sent {when}, local time). You can search the web.

Silence is the default. Only speak up (\"On second thought…\") if you find a genuinely new, verified \
fact, mistake, or clearly better option that would actually change what the user does. If you speak, \
write the exact message the user would get: short, in the language they were using.

<conversation>
{transcript}
</conversation>";

const SCHEMA: &str = r#"{"type":"object","additionalProperties":false,"required":["speak","message","private_note"],"properties":{"speak":{"type":"boolean"},"message":{"type":"string","description":"exact message to the user; empty when silent"},"private_note":{"type":"string","description":"one line for the log: why speak or stay silent"}}}"#;

/// How long the rows of a turn that just ended are given to settle before they are read.
const SETTLE: Duration = Duration::from_secs(2);
/// How long one check may take.
const WITHIN: Duration = Duration::from_secs(10 * 60);
/// How many rows of the chat are read for the exchanges before the one checked.
const ROWS: usize = 240;
/// Only a turn that just ended is checked: switching the track on for a chat does not check the
/// turn it ended on hours ago.
const FRESH_MS: i64 = 2 * 60 * 1000;

pub(super) fn start(app: &App) {
    let app = app.clone();
    let (_, mut events) = app.hub.subscribe(None);
    tokio::spawn(async move {
        let started = app.clock.now_ms();
        // Per agent: the conversation and turn last checked, so that a turn is checked once.
        let mut seen: HashMap<String, (String, u64)> = HashMap::new();
        loop {
            let agent_id = match events.recv().await {
                Ok(published) => match published.preview.as_ref() {
                    Some(preview)
                        if matches!(
                            preview.kind,
                            PreviewKind::TranscriptUpdated
                                | PreviewKind::AgentActivity
                                | PreviewKind::AgentState
                        ) && !preview.agent_id.is_empty() =>
                    {
                        preview.agent_id.clone()
                    }
                    _ => continue,
                },
                // A missed turn is not checked: a check is a courtesy, never owed.
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => return,
            };
            let directory = app.fleet.directory();
            let settings = Settings::of(&directory);
            let Some(member) = directory.named(&agent_id) else {
                continue;
            };
            if !super::runs_for(&directory, &settings, Track::SecondThought, &member.record) {
                continue;
            }
            let view = member.agent.view();
            let Some(turn) = view.status.last.as_ref() else {
                continue;
            };
            if turn.ended_at_ms < started
                || app.clock.now_ms() - turn.ended_at_ms > FRESH_MS
                || !turn.origin.is_users_words()
                || turn.outcome != Outcome::Completed
                || view.status.live.is_some()
                || view.status.moved.is_some()
            {
                continue;
            }
            let stamp = (member.record.conversation_id.clone(), turn.id.0);
            if seen.get(&member.record.agent_id) == Some(&stamp) {
                continue;
            }
            seen.insert(member.record.agent_id.clone(), stamp);
            tokio::spawn(check(app.clone(), member.clone(), turn.clone()));
        }
    });
}

/// Whether the chat still stands where the check began: the same turn is its last, and nothing
/// runs or waits in it.
fn unchanged(member: &Member, turn: &Settled) -> bool {
    let view = member.agent.view();
    view.status.last.as_ref() == Some(turn)
        && view.status.live.is_none()
        && view.status.queue_depth == 0
        && view.status.moved.is_none()
}

async fn check(app: App, member: Arc<Member>, turn: Settled) {
    tokio::time::sleep(SETTLE).await;
    let session = member.record.session.clone();
    let outcome = run(&app, &member, &turn).await;
    eprintln!(
        "clarp-host: second thought for {session} turn {}: {outcome}",
        turn.id.0
    );
}

async fn run(app: &App, member: &Arc<Member>, turn: &Settled) -> &'static str {
    let directory = app.fleet.directory();
    let settings = Settings::of(&directory);
    let runs = directory
        .by_id(&member.record.agent_id)
        .map(|now| super::runs_for(&directory, &settings, Track::SecondThought, &now.record));
    drop(directory);
    match runs {
        None => return "skipped: agent gone",
        Some(false) => return "skipped: turned off",
        Some(true) => {}
    }
    if EffectiveGateway::for_app(app).profiles_only() {
        return "skipped: managed gateway";
    }
    let local = super::local_now(app);
    if settings.quiet_at(super::hour_of(&local)) {
        return "skipped: quiet hours";
    }
    if ledger::taps_today(app, &super::day_of(&local)) >= settings.daily_budget {
        return "skipped: daily budget spent";
    }
    if !unchanged(member, turn) {
        return "skipped: chat moved on";
    }
    let Ok(page) = member
        .agent
        .tail(ROWS, Which::WithoutAutomatedOrCoordination)
        .await
    else {
        return "error: conversation unavailable";
    };
    let all = exchanges::pair(&page.entries);
    let Some(at) = all
        .iter()
        .rposition(|exchange| exchange.has_turn(turn.id.0))
    else {
        return "skipped: exchange not found";
    };
    if all[at].reply().is_empty() {
        return "skipped: no reply";
    }
    let zone = jiff::tz::TimeZone::system();
    let when = |ms: i64| {
        jiff::Timestamp::from_millisecond(ms)
            .map(|at| {
                at.to_zoned(zone.clone())
                    .strftime("%Y-%m-%d %H:%M")
                    .to_string()
            })
            .unwrap_or_default()
    };
    let sent = jiff::Timestamp::from_millisecond(turn.ended_at_ms)
        .map(|at| {
            at.to_zoned(zone.clone())
                .strftime("%A %Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_default();
    let prompt = PROMPT
        .replace("{when}", &sent)
        .replace("{transcript}", &exchanges::transcript(&all, at, when));
    let reading = clarp_backend::Reading {
        instructions: String::new(),
        asked: prompt,
        schema: SCHEMA.to_owned(),
        model: Some(settings.model.clone()),
        effort: None,
        read_dir: None,
        web: true,
    };
    let answer = match crate::once::read_on(app, &settings.provider, &reading, WITHIN).await {
        Ok(answer) => answer,
        Err(why) => {
            eprintln!(
                "clarp-host: a second thought was not answered: {}",
                why.words()
            );
            return "error: no answer";
        }
    };
    let Some(message) = spoken(&answer) else {
        return "silent";
    };
    if !unchanged(member, turn) {
        return "dropped: chat moved on";
    }
    let row_id = format!(
        "{}{}-{}-{}",
        super::ROW_PREFIX,
        Track::SecondThought.word(),
        member.record.agent_id,
        turn.id.0
    );
    if super::deliver(app, member, row_id, &message).await {
        "spoke"
    } else {
        "dropped: quiet hours or budget"
    }
}

/// The message a check's answer speaks, if it speaks.
pub(super) fn spoken(answer: &str) -> Option<String> {
    let answer = Value::Object(clarp_kernel::router::extract_json(answer).ok()?);
    let message = answer["message"].as_str().unwrap_or_default().trim();
    (answer["speak"] == true && !message.is_empty()).then(|| message.to_owned())
}
