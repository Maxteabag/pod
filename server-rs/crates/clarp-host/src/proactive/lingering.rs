//! Track B, Lingering: one shared background mind, never one per agent. Now and then, outside
//! quiet hours, it reads the exchanges that are new since it last read them in the chats where it
//! is on, keeps one plain notebook, and rarely taps the user on the shoulder in the chat its
//! thought is about. With nothing new to read it asks no model.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use clarp_actor::conversation::Which;
use serde_json::Value;

use super::{Settings, Track, exchanges, ledger};
use crate::config::EffectiveGateway;
use crate::edge::App;
use crate::fleet::Member;

/// The prompt of the eval of 25 Dec 2026 (4 taps in 14 real days, all 4 useful), with the user
/// unnamed, the notebook given and answered in place of a file, and the window it reads named.
const PROMPT: &str = "You're a sharp teammate who quietly follows the user's chats with their AI \
agents, the way a good colleague keeps thinking about things after the conversation ends. It is now \
{now} (local time).

You keep a private notebook, shown below. Write whatever you want to remember there, in whatever form \
suits you, and give it back whole as `notebook` (or empty to keep it as it is). You can search the \
web. Below are the new messages since you last looked, across {chats} of their chats (the user's \
messages verbatim, agent replies as short excerpts).

Silence is the default; the user already gets plenty of messages. Tap them on the shoulder only if \
something is genuinely worth it now. A tap goes into the chat it names.

<notebook>
{notebook}
</notebook>

<new>
{new}
</new>";

const SCHEMA: &str = r#"{"type":"object","additionalProperties":false,"required":["messages","notebook","private_note"],"properties":{"messages":{"type":"array","items":{"type":"object","additionalProperties":false,"required":["chat","text"],"properties":{"chat":{"type":"string"},"text":{"type":"string"}}},"description":"taps to send the user now; usually empty"},"notebook":{"type":"string","description":"the whole notebook as it should be from now on; empty keeps it unchanged"},"private_note":{"type":"string","description":"one or two lines for the log"}}}"#;

/// How often it looks whether it is time to think.
const TICK: Duration = Duration::from_secs(15 * 60);
/// The least time between two times it asks its model.
const SWEEP_EVERY_MS: i64 = 6 * 60 * 60 * 1000;
/// A chat it reads for the first time is read back this far.
const FIRST_LOOK_MS: i64 = 24 * 60 * 60 * 1000;
/// How many rows of a chat are read, and the most exchanges one sweep reads.
const ROWS: usize = 240;
const MOST_EXCHANGES: usize = 200;
/// How long one sweep may take.
const WITHIN: Duration = Duration::from_secs(15 * 60);

pub(super) fn start(app: &App) {
    let app = app.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            if let Some(outcome) = sweep(&app).await {
                eprintln!("clarp-host: lingering: {outcome}");
            }
        }
    });
}

/// One chat's new exchanges.
struct Chat {
    member: Arc<Member>,
    head: u64,
    new: Vec<exchanges::Exchange>,
}

/// Thinks once if it is time and there is something new; `None` where it did not even look.
async fn sweep(app: &App) -> Option<String> {
    let directory = app.fleet.directory();
    let settings = Settings::of(&directory);
    let candidates: Vec<Arc<Member>> = directory
        .members
        .iter()
        .filter(|member| super::runs_for(&directory, &settings, Track::Lingering, &member.record))
        .cloned()
        .collect();
    drop(directory);
    if candidates.is_empty() || EffectiveGateway::for_app(app).profiles_only() {
        return None;
    }
    let local = super::local_now(app);
    let now_ms = app.clock.now_ms();
    if settings.quiet_at(super::hour_of(&local)) {
        return None;
    }
    let day = super::day_of(&local);
    let (cursors, last_sweep, taps) = ledger::with(app, |ledger| {
        (
            (
                ledger.cursors.clone(),
                ledger.last_sweep_ms,
                ledger.taps_on(&day),
            ),
            false,
        )
    });
    if now_ms - last_sweep < SWEEP_EVERY_MS || taps >= settings.daily_budget {
        return None;
    }
    let chats = new_exchanges(candidates, &cursors, now_ms).await;
    if chats.iter().all(|chat| chat.new.is_empty()) {
        return None;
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
    let mut lines: Vec<(i64, String)> = chats
        .iter()
        .flat_map(|chat| {
            chat.new.iter().map(|exchange| {
                (
                    exchange.ts_ms,
                    exchanges::excerpt(&chat.member.record.session, exchange, when),
                )
            })
        })
        .collect();
    lines.sort_by_key(|(at, _)| *at);
    let skip = lines.len().saturating_sub(MOST_EXCHANGES);
    let new: Vec<String> = lines.into_iter().skip(skip).map(|(_, line)| line).collect();
    let read: Vec<&Chat> = chats.iter().filter(|chat| !chat.new.is_empty()).collect();
    let dir = app.config.data_dir.clone();
    let notebook = ledger::notebook(&dir);
    let prompt = PROMPT
        .replace("{now}", &local.strftime("%A %Y-%m-%d %H:%M").to_string())
        .replace("{chats}", &read.len().to_string())
        .replace("{notebook}", notebook.trim())
        .replace("{new}", &new.join("\n\n"));
    let reading = clarp_backend::Reading {
        instructions: String::new(),
        asked: prompt,
        schema: SCHEMA.to_owned(),
        model: Some(settings.model.clone()),
        effort: None,
        read_dir: None,
        web: true,
    };
    let answer = crate::once::read_on(app, &settings.provider, &reading, WITHIN).await;
    // What was read is read, answered or not: the next sweep begins after it, and the next
    // attempt waits its time.
    let heads: BTreeMap<String, u64> = chats
        .iter()
        .map(|chat| (chat.member.record.agent_id.clone(), chat.head))
        .collect();
    ledger::with(app, |ledger| {
        ledger.last_sweep_ms = now_ms;
        if answer.is_ok() {
            ledger.cursors.extend(heads);
        }
        ((), true)
    });
    let answer = match answer {
        Ok(answer) => answer,
        Err(why) => return Some(format!("no answer: {}", why.words())),
    };
    let Some(answered) = Answer::read(&answer) else {
        return Some("an answer that was no JSON object".to_owned());
    };
    if !answered.notebook.trim().is_empty()
        && let Err(why) = ledger::keep_notebook(&dir, &answered.notebook)
    {
        eprintln!("clarp-host: lingering's notebook was not written: {why}");
    }
    let mut spoke = 0;
    for (chat, text) in &answered.messages {
        let name = chat.trim().trim_start_matches('#');
        let Some(chat) = read.iter().find(|read| read.member.record.session == name) else {
            continue;
        };
        let row_id = format!(
            "{}{}-{}-{}",
            super::ROW_PREFIX,
            Track::Lingering.word(),
            chat.member.record.agent_id,
            crate::ids::hex(6)
        );
        if super::deliver(app, &chat.member, row_id, text).await {
            spoke += 1;
        }
    }
    Some(format!(
        "read {} exchanges in {} chats, {} of {} taps delivered",
        new.len(),
        read.len(),
        spoke,
        answered.messages.len()
    ))
}

/// The exchanges each candidate has had since Lingering last read it.
async fn new_exchanges(
    candidates: Vec<Arc<Member>>,
    cursors: &BTreeMap<String, u64>,
    now_ms: i64,
) -> Vec<Chat> {
    let mut chats = Vec::new();
    for member in candidates {
        let head = member.agent.view().status.head_revision;
        let cursor = cursors.get(&member.record.agent_id).copied();
        if cursor.is_some_and(|cursor| head <= cursor) {
            continue;
        }
        let Some(page) = member
            .agent
            .tail_without_waking(ROWS, Which::WithoutAutomatedOrCoordination)
            .await
        else {
            continue;
        };
        let new = fresh(exchanges::pair(&page.entries), cursor, now_ms);
        chats.push(Chat {
            member,
            head: page.head_revision.max(head),
            new,
        });
    }
    chats
}

/// The exchanges a reader that read up to `cursor` has not read whole and that have an answer;
/// for a chat never read, those of the last day.
pub(crate) fn fresh(
    all: Vec<exchanges::Exchange>,
    cursor: Option<u64>,
    now_ms: i64,
) -> Vec<exchanges::Exchange> {
    all.into_iter()
        .filter(|exchange| !exchange.reply().is_empty())
        .filter(|exchange| match cursor {
            Some(cursor) => exchange.revision > cursor,
            None => exchange.ts_ms >= now_ms - FIRST_LOOK_MS,
        })
        .collect()
}

/// What a sweep's model answered.
pub(crate) struct Answer {
    pub messages: Vec<(String, String)>,
    pub notebook: String,
}

impl Answer {
    pub(crate) fn read(answer: &str) -> Option<Self> {
        let answer = Value::Object(clarp_kernel::router::extract_json(answer).ok()?);
        let messages = answer["messages"]
            .as_array()
            .map(|messages| {
                messages
                    .iter()
                    .filter_map(|message| {
                        let chat = message["chat"].as_str()?.trim();
                        let text = message["text"].as_str()?.trim();
                        (!chat.is_empty() && !text.is_empty())
                            .then(|| (chat.to_owned(), text.to_owned()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(Self {
            messages,
            notebook: answer["notebook"].as_str().unwrap_or_default().to_owned(),
        })
    }
}
