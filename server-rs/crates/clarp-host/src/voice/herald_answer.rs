//! What the user's words were to the agents whose hands are up ([`super::herald`]).
//!
//! An agent that has something to say waits until its user turns to it. What the user says
//! meanwhile can be an answer to it ("yes, Mike", "ikke nå"), a message for the agent that is
//! open, or both, and a model reads which: the owner's Fast tier, with the words, who waits with
//! what, and what was last said in the open chat. Until 26 Dec 2026 lists of English words did,
//! and "Okay Mike, ship it" and "Deploy it later" were taken for a yes and a no and reached nobody.
//!
//! Words are never lost here. They are kept from being a message only where the model says that
//! they were an answer to who waits and nothing else. Where it does not answer in time, answers
//! wrongly, or may not be shown the words, they are a message, and who waits goes on waiting.

use std::time::Duration;

use clarp_actor::conversation::Which;
use clarp_backend::Reading;
use clarp_kernel::conversation::Entry;
use clarp_kernel::herald::Reply;
use serde::Deserialize;
use serde_json::{Value, json};

use super::HeldClip;
use super::barge_in_arbiter::{ArbiterRuntime, resolve_arbiter_runtime};
use crate::edge::App;
use crate::features::janitor_defaults::{self, Tier};
use crate::fleet::Member;

/// How long the user's words wait for the model: the app has nothing to send until then.
const WITHIN: Duration = Duration::from_secs(10);
/// How many of the last things said in the open chat are shown, and how much of one of them or
/// of what an agent wants to say, in signs. What is cut says how much is missing.
const RECENT: usize = 4;
const SHOWN: usize = 4_000;

const INSTRUCTIONS: &str = include_str!("herald-answer-prompt.txt");
const SCHEMA: &str = r#"{"type":"object","additionalProperties":false,"required":["play","dismiss","deliver","reason"],"properties":{"play":{"type":"array","items":{"type":"string"}},"dismiss":{"type":"array","items":{"type":"string"}},"deliver":{"type":"boolean"},"reason":{"type":"string"}}}"#;

/// The model's reading of the user's words.
#[derive(Debug, PartialEq, Eq, Deserialize)]
struct Verdict {
    play: Vec<String>,
    dismiss: Vec<String>,
    deliver: bool,
    reason: String,
}

/// The user said `words`, to the chat of `to` where one is known. Lets those speak whom the
/// user wants to hear. Answers whether the words were that and nothing more: they are then no
/// message for an agent, and the app sends nothing.
pub(crate) async fn taken(app: &App, words: &str, to: Option<&Member>) -> bool {
    let up = app.mouth.hands_up().await;
    if up.is_empty() {
        return false;
    }
    // What is said to an agent whose words stay with its own provider, or off the cloud, is
    // shown to no other model.
    let open = open_member(app);
    let private = |member: &Member| member.record.bound() || !member.record.speaks_to_cloud();
    if to.is_some_and(private) || open.as_deref().is_some_and(private) {
        return false;
    }
    match read(app, words, &up, open.as_deref()).await {
        Ok(verdict) => {
            let only_an_answer = !verdict.deliver;
            app.mouth.answered(&verdict.play, &verdict.dismiss).await;
            crate::voice_timeline::record(
                app,
                "herald_answer",
                json!({ "detail": {
                    "play": verdict.play, "dismiss": verdict.dismiss,
                    "deliver": verdict.deliver, "reason": verdict.reason,
                }}),
            );
            only_an_answer
        }
        Err(why) => {
            eprintln!(
                "clarp-host: what the user said while an agent waits to speak was not read ({why}); \
                 it goes on as a message"
            );
            false
        }
    }
}

fn open_member(app: &App) -> Option<std::sync::Arc<Member>> {
    let directory = app.fleet.directory();
    let open = directory.focus.as_deref()?;
    directory.by_id(open).cloned()
}

async fn read(
    app: &App,
    words: &str,
    up: &[Reply<HeldClip>],
    open: Option<&Member>,
) -> Result<Verdict, String> {
    let defaults = janitor_defaults::read(app, Tier::Fast);
    let fallback = janitor_defaults::resolve(app, Tier::Fast, "", "", "");
    let runtime = resolve_arbiter_runtime(None, &defaults, &fallback)
        .map_err(|_| "no tool on this computer can read it".to_string())?;
    let asked = async {
        let shown = shown(app, words, up, open).await;
        let reading = reading(&shown, &runtime);
        crate::once::read_on(app, &runtime.backend, &reading, WITHIN)
            .await
            .map_err(|why| why.words())
    };
    // The whole of it: also what is read of the open chat, and a wait for the tool's login.
    let raw = tokio::time::timeout(WITHIN, asked)
        .await
        .map_err(|_| "the model did not answer in time".to_string())??;
    let waiting: Vec<&str> = up.iter().map(|one| one.session.as_str()).collect();
    verdict(&raw, &waiting)
}

/// What the model is shown.
async fn shown(app: &App, words: &str, up: &[Reply<HeldClip>], open: Option<&Member>) -> Value {
    let now_ms = app.clock.now_ms();
    let ago = |at_ms: i64| (now_ms - at_ms).max(0) / 1000;
    let directory = app.fleet.directory();
    let waiting: Vec<Value> = up
        .iter()
        .map(|one| {
            let member = directory.by_session(&one.session);
            let open_words = member
                .is_some_and(|member| !member.record.bound() && member.record.speaks_to_cloud());
            let says: Vec<&str> = one.held.iter().map(|held| held.words.as_str()).collect();
            json!({
                "session": one.session,
                "name": member.map_or("", |member| member.record.persona.as_str()),
                "announced_seconds_ago": ago(one.since_ms),
                "wants_to_say": open_words.then(|| within(&says.join("\n"))),
                "put_off_seconds_ago": one.put_off_ms.map(ago),
            })
        })
        .collect();
    let recent = match open {
        Some(open) => recent(open).await,
        None => Vec::new(),
    };
    json!({
        "utterance": words,
        "waiting": waiting,
        "open_agent": open.map(|open| json!({
            "session": open.record.session, "name": open.record.persona,
        })),
        "recent": recent,
    })
}

/// The last things said in a chat, the oldest first. One that cannot be read shows none.
async fn recent(open: &Member) -> Vec<Value> {
    let Ok(page) = open.agent.tail(RECENT * 4, Which::WithoutAutomated).await else {
        return Vec::new();
    };
    let mut said: Vec<Value> = page
        .entries
        .iter()
        .rev()
        .filter_map(|row| match &row.entry {
            Entry::Message(message) if message.origin.is_user_send() => {
                Some(("user", message.text.as_str()))
            }
            Entry::Reply(reply) if !row.commentary => {
                Some((open.record.persona.as_str(), reply.text.as_str()))
            }
            _ => None,
        })
        .map(|(who, text)| (who, clarp_speech::markup::clean_for_display(text, true)))
        .filter(|(_, text)| !text.is_empty())
        .take(RECENT)
        .map(|(who, text)| json!({ "who": who, "text": within(&text) }))
        .collect();
    said.reverse();
    said
}

/// A text, or its end where it is long: a question to the user stands last.
fn within(text: &str) -> String {
    let signs = text.chars().count();
    if signs <= SHOWN {
        return text.to_string();
    }
    let missing = signs - SHOWN;
    let end: String = text.chars().skip(missing).collect();
    format!("[{missing} earlier characters are left out] {end}")
}

fn reading(shown: &Value, runtime: &ArbiterRuntime) -> Reading {
    Reading {
        instructions: INSTRUCTIONS.to_string(),
        asked: format!(
            "INPUT:\n{}",
            serde_json::to_string_pretty(shown).unwrap_or_else(|_| shown.to_string())
        ),
        schema: SCHEMA.to_string(),
        model: runtime.model.clone(),
        effort: runtime.effort.clone(),
        read_dir: None,
    }
}

/// The model's answer, taken as it is or not at all: one that names an agent that does not
/// wait, or that says the words were an answer to nobody, is none.
fn verdict(raw: &str, waiting: &[&str]) -> Result<Verdict, String> {
    let object = clarp_kernel::router::extract_json(raw)?;
    let verdict: Verdict = serde_json::from_value(Value::Object(object))
        .map_err(|why| format!("not the answer that was asked for: {why}"))?;
    let named = || verdict.play.iter().chain(&verdict.dismiss);
    if let Some(stranger) = named().find(|session| !waiting.contains(&session.as_str())) {
        return Err(format!("it names {stranger:?}, who does not wait"));
    }
    if verdict
        .play
        .iter()
        .any(|session| verdict.dismiss.contains(session))
    {
        return Err("it lets an agent speak and puts it off at once".to_string());
    }
    if !verdict.deliver && named().next().is_none() {
        return Err("it says that the words were for nobody".to_string());
    }
    Ok(verdict)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_is_taken_as_it_is_or_not_at_all() {
        let waiting = ["mike", "bella"];
        let read = |raw: &str| verdict(raw, &waiting);
        assert_eq!(
            read(r#"{"play":["bella","mike"],"dismiss":[],"deliver":true,"reason":"Both."}"#),
            Ok(Verdict {
                play: vec!["bella".into(), "mike".into()],
                dismiss: Vec::new(),
                deliver: true,
                reason: "Both.".into(),
            })
        );
        // A message for an agent, which has nothing to do with who waits.
        assert!(read(r#"{"play":[],"dismiss":[],"deliver":true,"reason":"A message."}"#).is_ok());
        for (raw, why) in [
            (
                r#"{"play":["rachel"],"dismiss":[],"deliver":false,"reason":"x"}"#,
                "does not wait",
            ),
            (
                r#"{"play":["mike"],"dismiss":["mike"],"deliver":false,"reason":"x"}"#,
                "at once",
            ),
            // The words would be nobody's: never.
            (
                r#"{"play":[],"dismiss":[],"deliver":false,"reason":"Noise."}"#,
                "for nobody",
            ),
            (r#"{"play":["mike"],"reason":"x"}"#, "not the answer"),
        ] {
            let refused = read(raw).unwrap_err();
            assert!(refused.contains(why), "{raw}: {refused}");
        }
        assert!(read("I think he said yes.").is_err());
    }

    #[test]
    fn the_schema_holds_what_is_read_and_every_field_is_required() {
        let schema: Value = serde_json::from_str(SCHEMA).unwrap();
        let fields: Vec<&String> = schema["properties"].as_object().unwrap().keys().collect();
        let required = schema["required"].as_array().unwrap();
        assert_eq!(fields.len(), required.len());
        assert!(fields.iter().all(|field| required.contains(&json!(field))));
        assert_eq!(schema["additionalProperties"], false);
    }

    #[test]
    fn a_long_text_is_shown_by_its_end_and_says_what_is_missing() {
        assert_eq!(within("Shall I?"), "Shall I?");
        let long = format!("{}Shall I deploy it?", "x".repeat(SHOWN));
        let shown = within(&long);
        assert!(
            shown.starts_with("[18 earlier characters are left out] x"),
            "{shown}"
        );
        assert!(shown.ends_with("Shall I deploy it?"));
    }
}
