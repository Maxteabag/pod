//! Observe a settled turn once, independent of the agent and the Intentions module.
//! Runs as a real Pod-agent janitor (`clarp-storyteller-janitor`, `is_janitor: true`)
//! with vision/tool access, on the Fast Janitor Default. It judges every such turn, also
//! when the chat has gone on since, and it judges the spacing: it is shown what the agent
//! posted lately. `StoryGuard` keeps who may have Stories, one Story a turn, and the owner's
//! ceiling.

use std::collections::HashMap;
use std::sync::{Arc, atomic::Ordering};
use std::time::Duration;

use clarp_actor::conversation::{Versioned, Which};
use clarp_kernel::artifacts::ArtifactBook;
use clarp_kernel::artifacts::history::Author;
use clarp_kernel::conversation::{Entry, ToolStatus};
use clarp_kernel::turn::{Outcome, Settled};
use clarp_protocol::module_policy::{Hook, JanitorConfig, ModulePolicy};
use clarp_speech::markup::clean_for_display;
use clarp_stories::{
    StorySlideInput, build_media_slide_body, build_text_story_body, payload::StoryPublishMeta,
};
use serde_json::{Value, json};

use super::visuals;
use crate::edge::App;
use crate::features::inbox::{self, Inbox, Signal};
use crate::features::janitor_defaults::Tier;
use crate::features::package_control::{record, runtime_config};
use crate::fleet::Member;
use crate::janitors::agent_runner::{self, JanitorIdentity};
use crate::janitors::reading;
use crate::library::{self, StoryGuard};

const MODULE: &str = "stories";
const ID: &str = "storyteller";

const IDENTITY: JanitorIdentity = JanitorIdentity {
    agent_id: "d0b6a4c3-9e5f-5b1c-c3d4-e5f6071829ab",
    session: "clarp-storyteller-janitor",
    persona: "Storyteller",
    trigger_prefix: "storyteller",
    tier: Tier::Fast,
    session_tokens: agent_runner::EACH_BY_ITSELF,
};

#[derive(Debug, PartialEq, Eq)]
enum Failure {
    Tool(String),
    Skipped(&'static str),
    Error(&'static str, Option<u64>),
}

type Check<T> = Result<T, Failure>;

/// What a Story card holds. The model is told all of it (`storyteller-trigger.txt`).
const TITLE_WORDS: std::ops::RangeInclusive<usize> = 3..=6;
const TITLE_CHARS: usize = 100;
const CAPTION_CHARS: usize = 320;
/// How far back the model is shown what the agent posted.
const RECENT_MS: i64 = 7 * 86_400_000;
const HOUR_MS: i64 = 3_600_000;

pub(super) fn start(app: &App) -> Inbox {
    let started = app.clock.now_ms();
    let app = app.clone();
    let (sender, mut events, overflow) = inbox::channel();
    tokio::spawn(async move {
        let mut seen = HashMap::new();
        while let Some(event) = events.recv().await {
            let directory = app.fleet.directory();
            let mut observe = |member: &Arc<Member>| {
                if !StoryGuard::eligible(&member.record) || member.agent.is_dormant() {
                    return;
                }
                let view = member.agent.view();
                let Some(turn) = &view.status.last else {
                    return;
                };
                if turn.ended_at_ms < started
                    || !turn.origin.is_user_send()
                    || turn.outcome != Outcome::Completed
                    || view.status.moved.is_some()
                {
                    return;
                }
                let key = &member.record.agent_id;
                let stamp = (&member.record.conversation_id, turn.id);
                if seen
                    .get(key)
                    .is_some_and(|(conversation, id)| (conversation, *id) == stamp)
                {
                    return;
                }
                seen.insert(key.clone(), (stamp.0.clone(), stamp.1));
                tokio::spawn(observe_turn(app.clone(), member.clone(), turn.clone()));
            };
            if overflow.swap(false, Ordering::Relaxed) || matches!(event, Signal::Lagged) {
                for member in &directory.members {
                    observe(member);
                }
            } else if let Signal::Dirty(id) = event
                && let Some(member) = directory.named(&id)
            {
                observe(member);
            }
        }
    });
    sender
}

fn config(app: &App) -> Option<(JanitorConfig, ModulePolicy)> {
    runtime_config(app, MODULE, ID).filter(|(cfg, _)| {
        matches!(
            cfg.hook,
            Hook::OnTurnFinished | Hook::OnMessageOrTurnSettled
        )
    })
}

async fn observe_turn(app: App, member: Arc<Member>, turn: Settled) {
    let Some((settings, _)) = config(&app) else {
        return;
    };
    tokio::time::sleep(Duration::from_secs(settings.debounce_seconds)).await;
    let Some(settings) = config(&app) else { return };
    let mut usage = Usage::default();
    let result = run(&app, &member, &turn, &settings, &mut usage).await;
    let (outcome, reason) = match result {
        Ok(outcome) => (outcome, None),
        Err(Failure::Skipped(reason)) => ("skipped", Some(reason.to_owned())),
        Err(Failure::Tool(reason)) => ("error", Some(reason)),
        Err(Failure::Error(reason, tokens)) => {
            usage.tokens = tokens.or(usage.tokens);
            ("error", Some(reason.to_owned()))
        }
    };
    record(
        &app,
        MODULE,
        ID,
        outcome,
        usage.tokens,
        usage.latency,
        reason.as_deref(),
    );
}

#[derive(Default)]
struct Usage {
    tokens: Option<u64>,
    latency: u64,
}

struct Exchange {
    id: String,
    prompt: String,
    reply: String,
    sources: Vec<String>,
    /// What the user and the agent wrote after the reply, oldest first.
    since: Vec<Value>,
}

fn exchange(rows: &[Versioned], turn: u64) -> Check<Exchange> {
    let mut prompt = String::new();
    let mut final_reply = None;
    let mut sources = Vec::new();
    let mut since = Vec::new();
    for row in rows
        .iter()
        .rev()
        .filter(|v| !v.live && v.coordination.is_none())
    {
        let said = reading::said(row).filter(|said| !said.remark);
        if let Some(said) = said.filter(|said| said.by_user || said.turn != Some(turn))
            && final_reply.is_none()
        {
            let who = if said.by_user { "user" } else { "agent" };
            since.push(json!({"from": who, "text": said.text}));
        }
        if let Entry::Reply(r) = &row.entry
            && r.turn == turn
            && !row.commentary
            && r.origin.is_user_send()
            && final_reply.is_none()
        {
            final_reply = Some(r);
            sources.push(r.text.clone());
        }
        let asked = reading::said(row).filter(|said| said.by_user && said.turn == Some(turn));
        if let Some(asked) = asked.filter(|_| prompt.is_empty()) {
            prompt = asked.text;
        }
        let standalone = match &row.entry {
            Entry::Tool(t) => Some(t),
            _ => None,
        };
        for tool in row.tools.iter().rev().chain(standalone) {
            if tool.turn == turn
                && tool.status == ToolStatus::Ok
                && tool.origin.is_user_send()
                && let Some(output) = &tool.output
            {
                sources.push(output.clone());
            }
        }
    }
    let reply = final_reply
        .filter(|r| !r.id.is_empty())
        .ok_or(Failure::Skipped("reply_not_visible"))?;
    since.reverse();
    Ok(Exchange {
        id: reply.id.clone(),
        prompt,
        reply: clean_for_display(&reply.text, false).trim().to_owned(),
        sources,
        since,
    })
}

/// What this agent has posted lately and still has up, newest first.
fn recent_stories(book: &ArtifactBook, now: i64) -> Vec<Value> {
    let mut posted: Vec<_> = book
        .artifacts()
        .filter(|a| a.kind == "story" && a.deleted_at.is_none())
        .filter(|a| now.saturating_sub(a.created_at) < RECENT_MS)
        .collect();
    posted.sort_by_key(|a| std::cmp::Reverse(a.created_at));
    posted
        .into_iter()
        .map(|a| {
            let age = now.saturating_sub(a.created_at).max(0);
            json!({"title": a.title, "caption": a.summary, "hours_ago": age / HOUR_MS})
        })
        .collect()
}

/// What the user was brought from this chat lately that is no Story.
fn brought(book: &ArtifactBook, now: i64) -> Vec<Value> {
    let mut brought = reading::brought(book, now - reading::BROUGHT_MS, now);
    brought.retain(|told| told["kind"] != "story");
    brought
}

/// The instructions, what the payload means, and the payload.
fn prompt_of(instructions: &str, session: &str, cwd: &str, payload: &Value) -> String {
    let trigger = include_str!("storyteller-trigger.txt")
        .trim_end()
        .replace("{session}", session)
        .replace("{cwd}", cwd)
        .replace(
            "{title_words}",
            &format!("{} to {}", TITLE_WORDS.start(), TITLE_WORDS.end()),
        )
        .replace("{title_chars}", &TITLE_CHARS.to_string())
        .replace("{caption_chars}", &CAPTION_CHARS.to_string())
        .replace(
            "{payload}",
            &serde_json::to_string_pretty(payload).unwrap_or_default(),
        );
    format!("{instructions}\n\n{trigger}")
}

/// Asks the model once. `usage` adds up what a turn has cost.
async fn ask(app: &App, prompt: String, model: &str, usage: &mut Usage) -> Check<Value> {
    let before = usage.tokens;
    usage.tokens = None;
    let receipt = agent_runner::run_trigger(app, IDENTITY, "turn", prompt, "", model, "").await;
    usage.latency += receipt.latency_ms;
    usage.tokens = receipt.tokens.map(|used| used + before.unwrap_or(0));
    if receipt.outcome != "completed" {
        return Err(Failure::Tool(
            receipt.reason.unwrap_or_else(|| "agent_run_failed".into()),
        ));
    }
    let reply = receipt
        .reply_text
        .as_deref()
        .ok_or(Failure::Error("empty_verdict", usage.tokens))?;
    clarp_kernel::router::extract_json(reply)
        .map(Value::Object)
        .map_err(|_| Failure::Error("invalid_story", usage.tokens))
}

async fn run(
    app: &App,
    member: &Member,
    turn: &Settled,
    settings: &(JanitorConfig, ModulePolicy),
    usage: &mut Usage,
) -> Check<&'static str> {
    usage.tokens = Some(0);
    let agent = &member.record;
    // The chat may have gone on: a moment that has happened is not undone by the next message.
    let current = || {
        app.fleet
            .directory()
            .by_id(&agent.agent_id)
            .is_some_and(|m| {
                StoryGuard::eligible(&m.record)
                    && m.record.conversation_id == agent.conversation_id
                    && m.agent.view().status.moved.is_none()
            })
    };
    if !current() {
        return Err(Failure::Skipped("inactive_chat"));
    }
    let page = member
        .agent
        .tail(128, Which::WithoutAutomatedOrCoordination)
        .await
        .map_err(|_| Failure::Error("conversation_unavailable", None))?;
    let exchange = exchange(&page.entries, turn.id.0)?;
    let reference = format!("storyteller:{}:{}", agent.agent_id, exchange.id);
    let guard = StoryGuard {
        conversation: agent.conversation_id.clone(),
    };
    let ceiling = library::stories_a_day();
    let check = || {
        if !current() {
            return Err(Failure::Skipped("source_changed"));
        }
        if let Some(reason) = StoryGuard::blocked(
            &member.agent.view().books.artifacts,
            &reference,
            app.clock.now_ms(),
            ceiling,
        ) {
            return Err(Failure::Skipped(reason));
        }
        if config(app).as_ref() != Some(settings) {
            return Err(Failure::Skipped("settings_changed"));
        }
        Ok(())
    };
    check()?;
    let mut visuals = visuals::collect(app, member, turn, exchange.sources).await;
    if exchange.reply.is_empty() && visuals.is_empty() {
        return Err(Failure::Skipped("empty_reply"));
    }
    let persona = if agent.persona.is_empty() {
        &agent.session
    } else {
        &agent.persona
    };
    let personality = if agent.personality.is_empty() {
        clarp_kernel::personas::personality(persona)
    } else {
        &agent.personality
    };
    let books = member.agent.view().books.clone();
    let now = app.clock.now_ms();
    let input = json!({
        "session": agent.session,
        "cwd": agent.cwd,
        "persona": persona,
        "personality": personality,
        "user_prompt": exchange.prompt,
        "final_reply": exchange.reply,
        "said_since": exchange.since,
        "recent_stories": recent_stories(&books.artifacts, now),
        "brought_to_user": brought(&books.artifacts, now),
        "posts_left_today": StoryGuard::left(&books.artifacts, now, ceiling),
        "visual_candidates": visuals.keys().collect::<Vec<_>>(),
    });
    check()?;
    let prompt = prompt_of(&settings.0.prompt, &agent.session, &agent.cwd, &input);
    let model = &settings.0.model;
    let mut answer = ask(app, prompt.clone(), model, usage).await?;
    let mut copied = copy(&answer);
    if let Err(Unfit::Card(why)) = &copied {
        // The model wants this Story, so it is the model that makes it fit.
        eprintln!(
            "clarp-host: storyteller: a Story of {} {why}; asked again",
            agent.session
        );
        let again = format!(
            "{prompt}\n\nYou answered:\n{answer}\nThat Story {why}, so it was not posted. Say it \
             again so that it fits, as the same JSON object."
        );
        answer = ask(app, again, model, usage).await?;
        copied = copy(&answer);
    }
    let tokens = usage.tokens;
    let (title, caption) = match copied {
        Ok(Some(copy)) => copy,
        Ok(None) => return Ok("ignored"),
        Err(Unfit::Malformed) => return Err(Failure::Error("invalid_story", tokens)),
        Err(Unfit::Card(why)) => {
            eprintln!(
                "clarp-host: storyteller: a Story of {} {why}; not posted",
                agent.session
            );
            return Err(Failure::Error("story_does_not_fit", tokens));
        }
    };
    check().inspect_err(|why| {
        eprintln!(
            "clarp-host: storyteller: a Story of {} was not posted: {why:?}",
            agent.session
        );
    })?;
    let meta = StoryPublishMeta {
        session: &agent.session,
        explicit_title: &title,
        caption: &caption,
        link_url: None,
        thumbnail_url: None,
    };
    let body = if answer["media_path"].is_null() {
        build_text_story_body(&meta).map_err(|_| Failure::Error("invalid_story", tokens))?
    } else {
        let path = answer["media_path"].as_str().unwrap_or_default();
        let asset = visuals
            .remove(path)
            .ok_or(Failure::Error("unapproved_media", tokens))?
            .store(app, member, path, &caption)
            .await
            .ok_or(Failure::Error("media_unavailable", tokens))?;
        let slide = StorySlideInput {
            raw_path: path,
            asset,
            part_label: None,
        };
        build_media_slide_body(&meta, &slide, 0, 1, None)
    };
    check()?;
    let by = Author::Agent(IDENTITY.persona.to_owned());
    match library::publish_story(member, &body, reference, guard, by).await {
        Ok(()) => Ok("created"),
        Err(e) => match e.message() {
            "source_changed" => Err(Failure::Skipped("source_changed")),
            "already_posted" => Err(Failure::Skipped("already_posted")),
            "daily_cap" => Err(Failure::Skipped("daily_cap")),
            _ => Err(Failure::Error("story_creation_failed", tokens)),
        },
    }
}

/// Why a verdict cannot be posted as it is.
#[derive(Debug, PartialEq, Eq)]
enum Unfit {
    /// It is not a verdict.
    Malformed,
    /// It is a Story that the card does not hold: what is wrong with it, for the model.
    Card(String),
}

fn copy(answer: &Value) -> Result<Option<(String, String)>, Unfit> {
    match answer["action"].as_str() {
        Some("ignore") => return Ok(None),
        Some("post") => {}
        _ => return Err(Unfit::Malformed),
    }
    let field = |key: &str| {
        clean_for_display(answer[key].as_str().unwrap_or_default(), true)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let title = field("title");
    let caption = field("caption");
    let words = title.split_whitespace().count();
    let (title_chars, caption_chars) = (title.chars().count(), caption.chars().count());
    let mut wrong = Vec::new();
    if !TITLE_WORDS.contains(&words) {
        let (least, most) = (TITLE_WORDS.start(), TITLE_WORDS.end());
        wrong.push(format!(
            "has a title of {words} words, where {least} to {most} fit"
        ));
    }
    if title_chars > TITLE_CHARS {
        wrong.push(format!(
            "has a title of {title_chars} characters, where {TITLE_CHARS} fit"
        ));
    }
    if caption.is_empty() {
        wrong.push("has no caption".to_owned());
    }
    if caption_chars > CAPTION_CHARS {
        wrong.push(format!(
            "has a caption of {caption_chars} characters, where {CAPTION_CHARS} fit"
        ));
    }
    if wrong.is_empty() {
        Ok(Some((title, caption)))
    } else {
        Err(Unfit::Card(wrong.join(" and ")))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use clarp_kernel::conversation::{Message, Reply, ToolCall};

    #[test]
    fn storyteller_uses_only_the_visible_final_and_this_turns_successful_outputs() {
        let mut row = Versioned::of(
            Entry::Reply(Reply {
                id: "reply".into(),
                turn: 2,
                text: "final".into(),
                ..Default::default()
            }),
            2,
            10,
        );
        row.tools = vec![
            ToolCall {
                turn: 2,
                status: ToolStatus::Ok,
                output: Some("here.png".into()),
                ..Default::default()
            },
            ToolCall {
                turn: 1,
                status: ToolStatus::Ok,
                output: Some("old.png".into()),
                ..Default::default()
            },
            ToolCall {
                turn: 2,
                status: ToolStatus::Error,
                output: Some("failed.png".into()),
                ..Default::default()
            },
        ];
        let read = |r: &Versioned| exchange(std::slice::from_ref(r), 2);
        assert_eq!(read(&row).unwrap().sources, ["final", "here.png"]);
        row.live = true;
        assert!(read(&row).is_err());
        row.live = false;
        row.commentary = true;
        assert!(read(&row).is_err());
        row.commentary = false;
        row.coordination = Some("peer".into());
        assert!(read(&row).is_err());
    }

    #[test]
    fn a_turn_is_judged_with_what_was_said_after_it() {
        let reply = |turn, text: &str| {
            let reply = Reply {
                id: format!("r{turn}"),
                turn,
                text: text.into(),
                ..Default::default()
            };
            Versioned::of(Entry::Reply(reply), turn, 10)
        };
        let asked = |text: &str| {
            let message = Message {
                text: text.into(),
                ..Default::default()
            };
            Versioned::of(Entry::Message(message), 9, 10)
        };
        let rows = [
            reply(1, "an earlier answer"),
            reply(2, "the ghost frame is found"),
            asked("it is back"),
            reply(3, "then it was not that"),
        ];
        let judged = exchange(&rows, 2).unwrap();
        assert_eq!(judged.reply, "the ghost frame is found");
        assert_eq!(
            judged.since,
            [
                json!({"from": "user", "text": "it is back"}),
                json!({"from": "agent", "text": "then it was not that"}),
            ]
        );
        assert!(exchange(&rows, 3).unwrap().since.is_empty());
    }

    #[test]
    fn the_model_is_told_every_limit_its_story_is_held_to() {
        let prompt = prompt_of(
            "Judge.",
            "luna",
            "/srv/luna",
            &json!({"final_reply": "{cwd}"}),
        );
        assert!(
            prompt
                .starts_with("Judge.\n\n---\nTrigger: storyteller (session: luna, cwd: /srv/luna)")
        );
        assert!(prompt.contains("a title of 3 to 6 words (at most 100 characters)"));
        assert!(prompt.contains("a caption of at most 320 characters, spaces included"));
        assert!(
            prompt.contains("\"final_reply\": \"{cwd}\""),
            "the payload is as it was"
        );
        for named in ["said_since", "recent_stories", "posts_left_today"] {
            assert!(prompt.contains(named));
        }
    }

    #[test]
    fn a_story_that_does_not_fit_says_what_is_wrong_and_is_never_cut() {
        let story = |title: &str, caption: &str| {
            copy(&json!({"action": "post", "title": title, "caption": caption}))
        };
        let full = "å".repeat(320);
        assert_eq!(
            story("Three small words", &full),
            Ok(Some(("Three small words".into(), full)))
        );
        assert_eq!(
            story("Three small words", &"a".repeat(331)),
            Err(Unfit::Card(
                "has a caption of 331 characters, where 320 fit".into()
            ))
        );
        assert_eq!(
            story("Two words", " "),
            Err(Unfit::Card(
                "has a title of 2 words, where 3 to 6 fit and has no caption".into()
            ))
        );
        assert_eq!(copy(&json!({"action": "ignore"})), Ok(None));
        assert_eq!(copy(&json!({"action": "publish"})), Err(Unfit::Malformed));
    }
}
