//! Casual is opt-in. Short answers never acquire the worker; work keeps
//! the same model, admission checks and steering as an ordinary owner send.
mod chatter;
mod mirror;
mod topics;

use crate::{agent::Unavailable, fleet::Member};
use clarp_kernel::chat_view::Action;
use serde_json::Value;

pub(crate) async fn decide(
    app: &crate::edge::App,
    member: &Member,
    text: &str,
) -> Result<(Action, String), Unavailable> {
    let words = text.trim_end_matches(['.', '!', '?']).trim().to_lowercase();
    if matches!(
        words.as_str(),
        "stop"
            | "cancel"
            | "stop that"
            | "cancel that"
            | "stop now"
            | "please stop"
            | "stopp"
            | "avbryt"
    ) {
        return Ok((Action::Cancel, String::new()));
    }
    let mut mirror = mirror::snapshot(member).await?;
    mirror["direct_helpers"] = app
        .fleet
        .directory()
        .members
        .iter()
        .filter(|m| {
            m.record.parent_agent_id.as_deref() == Some(member.record.agent_id.as_str())
                && m.record.archived_at_ms.is_none()
        })
        .count()
        .into();
    if !member.record.bound()
        && !crate::features::package_control::managed(app)
        && let Some(decision) = chatter::ask(mirror.clone(), text.to_owned()).await
    {
        return Ok(decision);
    }
    if let Some(decision) = topics::answer(text, &mirror) {
        return Ok(decision);
    }
    Ok(local(&words, &mirror))
}

fn local(words: &str, mirror: &Value) -> (Action, String) {
    let active = mirror["work"]["active"] == true;
    let answer = match words {
        "hi" | "hello" | "hey" => "Hey! What's on your mind?",
        "hei" | "hallo" => "Hei! Hva tenker du på?",
        "thanks" | "thank you" => "Anytime!",
        "takk" => "Bare hyggelig!",
        "status" | "how's it going" | "any update" | "any progress" | "any updates"
        | "what are you doing" | "progress" => {
            if let Some(result) = mirror["milestones"]
                .as_array()
                .into_iter()
                .flatten()
                .rev()
                .filter(|m| m["current"] == true)
                .find_map(|m| m["result"].as_str())
                .filter(|s| s.starts_with("test result:") && chatter::clean(s))
            {
                return (
                    Action::Answer,
                    format!("The latest test run reported {result}"),
                );
            }
            if active {
                if let Some(file) = mirror["work"]["tools"][0]["file"]
                    .as_str()
                    .filter(|s| !s.is_empty() && chatter::clean(s))
                {
                    return (
                        Action::Answer,
                        format!("I'm working on `{file}` right now."),
                    );
                }
                "I'm still working on it. No confirmed result yet."
            } else if mirror["work"]["jobs"][0].is_array() {
                "There's still work running in the background."
            } else {
                "Nothing's running right now."
            }
        }
        _ if active
            && [
                "actually ",
                "instead ",
                "change ",
                "switch ",
                "no, ",
                "rather ",
                "stop and ",
                "leave ",
                "don't ",
                "do not ",
                "scratch that",
                "forget that",
                "make that ",
            ]
            .iter()
            .any(|s| words.starts_with(s)) =>
        {
            return (Action::Steer, "Got it, I'll change course.".into());
        }
        _ => {
            return (
                Action::Work,
                if active {
                    "I'll take that into account."
                } else {
                    "Let me check."
                }
                .into(),
            );
        }
    };
    (Action::Answer, answer.into())
}

pub(crate) fn project(rows: &mut Vec<Value>) {
    rows.retain_mut(|row| {
        if row["origin"] == "system" {
            if row["failure_kind"].is_null() {
                return false;
            }
            row["text"] = "I couldn't finish that. Want me to try again?".into();
        }
        row["view"] = "casual".into();
        if row["role"] == "assistant"
            && let Some(obj) = row.as_object_mut()
        {
            obj.insert("display_cells".into(), Value::Array(Vec::new()));
            for field in [
                "tools",
                "tool_calls",
                "tool_input",
                "tool_output",
                "session_rows",
            ] {
                obj.remove(field);
            }
        }
        true
    });
}
