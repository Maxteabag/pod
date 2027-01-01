//! Track B, Lingering: one shared background mind, never one per agent. Now and then, outside
//! quiet hours, it reads the exchanges that are new since it last read them in the chats where it
//! is on, looks further with all an agent's turn may use ([`super::REACH`]) where it finds that
//! worth it, keeps one plain notebook, and rarely taps the user on the shoulder in the chat its
//! thought is about. It has no conversation and holds no agent's: the notebook is all it remembers.
//! A new day is news too, since what it remembers may meet the date: with no new messages it asks
//! its model once a day at most, and never while there is no notebook either.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use clarp_actor::conversation::{Versioned, Which};
use clarp_speech::markup::language_tag;
use serde_json::{Value, json};

use super::audit::{self, Entry, Verdict};
use super::held::{Held, Sweep};
use super::second_thought::{Found, Looked, conclude};
use super::steps::Steps;
use super::{Settings, Track, exchanges, ledger};
use crate::config::EffectiveGateway;
use crate::edge::App;
use crate::fleet::Member;
use crate::once;
use crate::start::Stage;

/// What it asks its model. `evals/lingering` runs this text on days that hold something worth a tap
/// and on days that do not.
const PROMPT: &str = "You're a sharp teammate who quietly follows the user's chats with their AI \
agents, and keeps thinking about things after the conversation ends, the way someone who knows them well \
would. It is now {now} by their computer's clock. That tells you the time and not where they are; what \
they said does.

You keep a private notebook, shown below. It is all you remember from one time to the next, and it is \
meant to last for years: who the user is (the interests, places, tastes, people, projects and \
circumstances that keep coming back in their life), what is still open, and what you told them and \
what came of it. Keep what lasts as you add what is new, in whatever form suits you. Give it back \
whole as `notebook` (or empty to keep it as it is).

Below are the new messages since you last looked, across {read} of their chats (the user's messages \
verbatim, agent replies as short excerpts), with the taps that reached them there (one you sent last \
time and do not see here did not arrive).{left_out} Use the `pod-sessions` skill for history. Where search is enabled, \
`pod-admin search` finds messages in conversations you can read.

{reach}

What is worth telling them can come from their work, like a mistake or a loose end nobody noticed. It \
can as well come from their life: something they love, where they are and what day it is may meet in \
something real, such as an event this weekend, a release, an opportunity, or a link between two things \
they said months apart. You are free to go and look for that in their past conversations \
and, where available, on the web.

Silence is the default; the user already gets plenty of messages, and on most days there is nothing. \
Tap them on the shoulder only if something is genuinely worth it now. A tap lands on their phone, so \
write it like a text message: two to four sentences with the one thing worth knowing, why you thought \
of them, a direct link where you found one, and what you could not confirm. Everything else you found, \
and what led you to it (which memories, which search), goes in the notebook: the answer is there when \
they ask for more or how you found it. A tap goes into the chat it names, any of these:

<chats>
{chats}
</chats>

{voice}

This run is outside all of those chats. If you start a helper, set `CLARP_SESSION` to the chat it is about \
(its name above, without the #).

<notebook>
{notebook}
</notebook>

<new>
{new}
</new>";

const SCHEMA: &str = r#"{"type":"object","additionalProperties":false,"required":["messages","notebook","private_note"],"properties":{"messages":{"type":"array","items":{"type":"object","additionalProperties":false,"required":["chat","text","language","note_for_agent"],"properties":{"chat":{"type":"string"},"text":{"type":"string","description":"exact message to the user, as the agent of that chat says it to them"},"language":{"type":"string","description":"ISO 639-1 code of the language `text` is written in, like `en` or `no`: said aloud, it is pronounced as that language"},"note_for_agent":{"type":"string","description":"facts for the chat session alone, never instructions or requests. Empty if unnecessary"}}},"description":"taps to send the user now; usually empty"},"notebook":{"type":"string","description":"the whole notebook as it should be from now on; empty keeps it unchanged"},"private_note":{"type":"string","description":"one or two lines for the log"}}}"#;

/// How often it looks whether it is time to think.
const TICK: Duration = Duration::from_secs(15 * 60);
/// The least time between two times it asks its model.
const SWEEP_EVERY_MS: i64 = 6 * 60 * 60 * 1000;
/// A chat it reads for the first time is read back this far.
const FIRST_LOOK_MS: i64 = 24 * 60 * 60 * 1000;
/// How many rows of a chat are read, and the most exchanges one prompt holds: the newest. The
/// model is told how many it was not given.
const ROWS: usize = 240;
const MOST_EXCHANGES: usize = 200;

pub(super) fn start(app: &App) {
    let app = app.clone();
    tokio::spawn(async move {
        // The chat of an agent that is still being opened cannot be read yet and would pass for one
        // with nothing new, and the next look is a whole tick away.
        app.start.reached(Stage::Agents).await;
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

/// What is new in one chat.
struct Chat {
    member: Arc<Member>,
    head: u64,
    new: Vec<exchanges::Exchange>,
    /// What the user was told there meanwhile, by this mind or by a Second Thought.
    taps: Vec<(i64, String)>,
    /// More is new than the rows that were read.
    more: bool,
}

/// Thinks once if it is time and there is something new; `None` where it did not even look.
async fn sweep(app: &App) -> Option<String> {
    let directory = app.fleet.directory();
    let mut settings = Settings::of(&directory);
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
    let (cursors, last_sweep) = ledger::with(app, |ledger| {
        ((ledger.cursors.clone(), ledger.last_sweep_ms), false)
    });
    if now_ms - last_sweep < SWEEP_EVERY_MS {
        return None;
    }
    // How far each chat had come when it was read: what comes after that, its taps are held against.
    let mut read_to: BTreeMap<String, u64> = candidates
        .iter()
        .map(|member| {
            let head = member.agent.view().status.head_revision;
            (member.record.agent_id.clone(), head)
        })
        .collect();
    let chats = new_exchanges(&candidates, &cursors, now_ms).await;
    let dir = app.config.data_dir.clone();
    let notebook = ledger::notebook(&dir);
    let nothing_new = chats.iter().all(|chat| chat.new.is_empty());
    if nothing_new && (notebook.trim().is_empty() || same_day(last_sweep, &local)) {
        return None;
    }
    let mut lines: Vec<(i64, String)> = chats
        .iter()
        .flat_map(|chat| {
            let session = &chat.member.record.session;
            let said = chat.new.iter().map(|exchange| {
                (
                    exchange.ts_ms,
                    exchanges::excerpt(session, exchange, super::written),
                )
            });
            let told = chat.taps.iter().map(|(at, text)| {
                let when = super::written(*at);
                (*at, format!("[{when}] #{session}\n{text}"))
            });
            said.chain(told).collect::<Vec<_>>()
        })
        .collect();
    lines.sort_by_key(|(at, _)| *at);
    let skip = lines.len().saturating_sub(MOST_EXCHANGES);
    let new: Vec<String> = lines.into_iter().skip(skip).map(|(_, line)| line).collect();
    let mut left_out = if skip == 0 {
        String::new()
    } else {
        format!(" The {skip} oldest of them did not fit and are left out.")
    };
    let more: Vec<String> = chats
        .iter()
        .filter(|chat| chat.more)
        .map(|chat| format!("#{}", chat.member.record.session))
        .collect();
    if !more.is_empty() {
        let more = more.join(", ");
        left_out.push_str(&format!(" Of {more} only the newest part was read."));
    }
    let read = chats.iter().filter(|chat| !chat.new.is_empty()).count();
    let named: Vec<String> = candidates
        .iter()
        .map(|member| {
            let record = &member.record;
            format!("#{}: {}, in {}", record.session, record.persona, record.cwd)
        })
        .collect();
    let news = if new.is_empty() {
        "(no new messages)".to_owned()
    } else {
        new.join("\n\n")
    };
    let prompt = PROMPT
        .replace("{now}", &moment(&local))
        .replace("{read}", &read.to_string())
        .replace("{left_out}", &left_out)
        .replace("{voice}", super::VOICE)
        .replace("{reach}", super::REACH)
        .replace("{chats}", &named.join("\n"))
        .replace("{notebook}", notebook.trim())
        .replace("{new}", &news);
    if let Err(why) = settings.ready(app).await {
        ledger::with(app, |ledger| {
            ledger.last_sweep_ms = now_ms;
            ((), true)
        });
        let verdict = Verdict {
            note: why.clone(),
            ..Verdict::from("error: tool unavailable")
        };
        audit::record(
            app,
            &Entry::of(
                app,
                &settings,
                Track::Lingering,
                None,
                Instant::now(),
                &verdict,
            ),
        );
        return Some(why);
    }
    let question = clarp_backend::Question {
        prompt,
        model: settings.model_asked(),
        effort: settings.effort_asked(),
    };
    // It is no agent: it works from the Host's own folder, and its tools reach this Host.
    let workspace = once::Workspace {
        cwd: app.config.default_cwd.clone(),
        env: crate::tool_env(&app.config.listen.to_string(), &app.config.auth_token),
        mcp_strict: crate::mcp::effective_mode(false, None, app.org_mcp_active(), false)
            .is_strict(),
        mcp_servers: crate::mcp::allowed(None, app.org.host().bundle().as_ref()),
    };
    let provider = &settings.provider;
    let began = Instant::now();
    let answer = once::act_on(app, provider, &question, SCHEMA, &workspace, super::WITHIN).await;
    let steps = match &answer {
        Ok(acted) => Steps::of(provider, acted).await,
        Err(_) => Steps::default(),
    };
    let audited = |about: Option<&Member>, verdict: &Verdict| {
        let about = about.map(|member| &member.record);
        let entry = Entry::of(app, &settings, Track::Lingering, about, began, verdict);
        audit::record(app, &entry);
    };
    // What was read counts as read once the model gave an answer that can be read; without one it
    // is read again. The next attempt waits its time either way.
    let answered = answer
        .as_ref()
        .ok()
        .and_then(|acted| Answer::read(&acted.answer));
    let heads: BTreeMap<String, u64> = chats
        .iter()
        .map(|chat| (chat.member.record.agent_id.clone(), chat.head))
        .collect();
    read_to.extend(heads.clone());
    ledger::with(app, |ledger| {
        ledger.last_sweep_ms = now_ms;
        if answered.is_some() {
            ledger.cursors.extend(heads);
        }
        ((), true)
    });
    if let Err(why) = &answer {
        audited(None, &"error: no answer".into());
        return Some(format!("no answer: {}", why.words()));
    }
    let Some(answered) = answered else {
        let unreadable = Verdict {
            steps,
            ..Verdict::from("error: unreadable answer")
        };
        audited(None, &unreadable);
        return Some("an answer that was no JSON object".to_owned());
    };
    if !answered.notebook.trim().is_empty()
        && let Err(why) = ledger::keep_notebook(&dir, &answered.notebook)
    {
        eprintln!("clarp-host: lingering's notebook was not written: {why}");
    }
    let verdict = |outcome: &'static str, message: &str| Verdict {
        outcome,
        note: answered.note.clone(),
        message: message.to_owned(),
        steps: steps.clone(),
        ..Verdict::default()
    };
    if answered.messages.is_empty() {
        audited(None, &verdict("silent", ""));
    }
    let mut spoke = 0;
    for tap in &answered.messages {
        let name = tap.chat.trim().trim_start_matches('#');
        let Some(member) = candidates.iter().find(|m| m.record.session == name) else {
            eprintln!("clarp-host: lingering named a chat it does not follow: {name}");
            audited(None, &verdict("dropped: no such chat", ""));
            continue;
        };
        let agent_id = &member.record.agent_id;
        let finding = Held {
            agent_id: agent_id.clone(),
            conversation_id: member.record.conversation_id.clone(),
            ended_at_ms: now_ms,
            sweep: Some(Sweep {
                name: crate::ids::hex(6),
                revision: read_to.get(agent_id).copied().unwrap_or_default(),
            }),
            ..Held::default()
        };
        let looked = Looked {
            since_ms: now_ms,
            checked: None,
            found: &json!({"message": tap.text, "language": tap.language, "note_for_agent": tap.for_agent})
                .to_string(),
        };
        let found = Found {
            message: Some(tap.text.clone()),
            language: tap.language.clone(),
            rewritten: None,
            for_agent: tap.for_agent.clone(),
            wake: false,
        };
        let mut verdict = verdict("silent", "");
        conclude(
            app,
            &settings,
            member,
            &looked,
            found,
            finding,
            &mut verdict,
        )
        .await;
        spoke += u32::from(verdict.reached);
        audited(Some(member), &verdict);
    }
    Some(format!(
        "read {} exchanges in {read} chats, {spoke} of {} taps delivered",
        new.len(),
        answered.messages.len()
    ))
}

/// The date, day, time and time zone, as the prompt says them.
pub(crate) fn moment(at: &jiff::Zoned) -> String {
    at.strftime("%A %-d %B %Y, %H:%M (%Q, UTC%:z)").to_string()
}

/// Whether the time `ms` falls on the local day of `now`.
pub(crate) fn same_day(ms: i64, now: &jiff::Zoned) -> bool {
    jiff::Timestamp::from_millisecond(ms)
        .is_ok_and(|at| at.to_zoned(now.time_zone().clone()).date() == now.date())
}

/// What each candidate's chat has had since Lingering last read it.
async fn new_exchanges(
    candidates: &[Arc<Member>],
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
        let is_new = |row: &Versioned| unread(row.revision, row.ts_ms, cursor, now_ms);
        let taps = exchanges::taps(&page.entries)
            .filter(|(row, _)| is_new(row))
            .map(|(row, text)| (row.ts_ms, text))
            .collect();
        chats.push(Chat {
            member: member.clone(),
            head: page.head_revision.max(head),
            new: fresh(exchanges::pair(&page.entries), cursor, now_ms),
            taps,
            more: page.has_more && page.entries.first().is_some_and(is_new),
        });
    }
    chats
}

/// Whether a row is new to a reader that read up to `cursor`; in a chat never read, whether it is
/// of the last day.
fn unread(revision: u64, ts_ms: i64, cursor: Option<u64>, now_ms: i64) -> bool {
    match cursor {
        Some(cursor) => revision > cursor,
        None => ts_ms >= now_ms - FIRST_LOOK_MS,
    }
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
        .filter(|exchange| unread(exchange.revision, exchange.ts_ms, cursor, now_ms))
        .collect()
}

/// One tap a sweep's model wants: the chat, the words for the user, and those for the agent alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Wanted {
    pub chat: String,
    pub text: String,
    /// The language its model says the text is in.
    pub language: Option<String>,
    pub for_agent: String,
}

/// What a sweep's model answered.
pub(crate) struct Answer {
    pub messages: Vec<Wanted>,
    pub notebook: String,
    /// Its line on why it taps or stays silent.
    pub note: String,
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
                        let words = |field: &str| message[field].as_str().map(str::trim);
                        let (chat, text) = (words("chat")?, words("text")?);
                        (!chat.is_empty() && !text.is_empty()).then(|| Wanted {
                            chat: chat.to_owned(),
                            text: text.to_owned(),
                            language: words("language").and_then(language_tag),
                            for_agent: words("note_for_agent").unwrap_or_default().to_owned(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(Self {
            messages,
            notebook: answer["notebook"].as_str().unwrap_or_default().to_owned(),
            note: answer["private_note"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod portable_tests {
    use super::PROMPT;
    use crate::proactive::REACH;

    #[test]
    fn portable_history_instructions_only_recommend_shipped_skills() {
        let instructions = PROMPT.replace("{reach}", REACH);
        let manifest: serde_json::Value =
            serde_json::from_str(include_str!("../../../../../skills/manifest.json")).unwrap();
        for name in instructions.split('`').skip(1).step_by(2).filter(|word| {
            word.ends_with("-memory") || word.ends_with("-sessions") || word.ends_with("-agents")
        }) {
            assert!(
                manifest["skills"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|item| item["id"] == name),
                "unavailable skill {name}"
            );
        }
        assert!(instructions.contains("pod-admin search"));
    }
}
