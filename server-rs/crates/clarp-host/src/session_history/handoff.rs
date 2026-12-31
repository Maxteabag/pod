//! What a compacted chat opens with: written by the agent itself where its tool lets a copy of
//! its conversation be asked, else by its model from the Host's record of the chat.
//!
//! An agent on Antigravity writes its own (`evals/agy_long_conversation/`): the record of a long
//! chat is more than Antigravity passes on of one message, which lost the newest of it, and what
//! the agent read in files stands only in its own conversation.

use std::time::Duration;

use axum::response::{IntoResponse, Response};
use clarp_backend::transit::SUMMARY_MOST;

use super::routes::{conflict_response, is_agent_busy};
use super::*;

/// How long the agent has to write it: a conversation of a month takes a while to open.
const WRITTEN_WITHIN: Duration = Duration::from_secs(300);
/// How many bytes of messages the agent has not answered go along with the question.
/// Antigravity passes on 192,000 of one message.
const UNANSWERED_MOST: usize = 150_000;

/// The words the evaluation measured.
const ASK: &str = "[Clarp] This conversation is about to be replaced by a new one that begins \
with a summary you write now. Write it for yourself, to go on from: what the user wants and \
asked you to remember, decisions made and why, facts learned (from the user and from files and \
commands you read), files, paths, commands, ids, numbers and names that matter, exactly as they \
were, what was done and what is still open. Do not use any tool and do not change anything: \
answer with the summary alone, at most 1,500 words, plain text.";
const UNANSWERED: &str = "These messages came after your last answer, and may not have reached \
you. Do not answer them. Put what they say in the summary as still open:";

pub(super) const MOVED: &str = "Conversation changed while preparing the new session.";

/// What the agent is asked: with the messages after its last answer, which its own conversation
/// may not have (a turn that failed before the tool read its message). `Err`: they are too long.
fn asked(messages: &[SessionMessage]) -> Result<String, String> {
    let answered = messages.iter().rposition(|one| one.role == "assistant");
    let unanswered: Vec<&str> = messages[answered.map_or(0, |at| at + 1)..]
        .iter()
        .filter(|one| one.role == "user" && !one.text.trim().is_empty())
        .map(|one| one.text.as_str())
        .collect();
    if unanswered.is_empty() {
        return Ok(ASK.to_owned());
    }
    let unanswered = unanswered.join("\n\nUser: ");
    if unanswered.len() > UNANSWERED_MOST {
        return Err("the messages it has not answered are too long to go along".to_owned());
    }
    Ok(format!("{ASK}\n\n{UNANSWERED}\n\nUser: {unanswered}"))
}

/// The agent's own words, held to what a new chat opens with.
fn accepted(said: &str) -> Result<String, String> {
    let said = said.trim();
    if said.is_empty() {
        return Err("it was empty".to_owned());
    }
    if said.chars().count() > SUMMARY_MOST {
        return Err(format!("it was longer than {SUMMARY_MOST} characters"));
    }
    Ok(said.to_owned())
}

/// `None`: the agent's tool has no conversation to ask in a copy.
async fn by_the_agent(
    app: &App,
    member: &Member,
    messages: &[SessionMessage],
) -> Option<Result<String, String>> {
    let session = member.agent.view().status.backend_session.clone()?;
    // Such an organization lets nothing but its own profiles read a chat. It is refused below.
    let org_id = member.record.org_id.as_deref();
    if app.routing_of(org_id).profiles_only() {
        return None;
    }
    let prompt = match asked(messages) {
        Ok(prompt) => prompt,
        Err(why) => return Some(Err(why)),
    };
    let said = crate::once::ask_conversation(app, &member.record, &session, prompt, WRITTEN_WITHIN)
        .await?;
    Some(
        said.map_err(|why| why.words())
            .and_then(|said| accepted(&said)),
    )
}

/// Ends once the chat is not the one that is being summed up any more: a message, a note or a
/// turn came, and a summary without it would never be used.
pub(super) async fn moved_on(member: &Member, source: &RotationSource) {
    let mut views = member.agent.views();
    loop {
        if is_agent_busy(member) || member.agent.view().status.head_revision != source.head_revision
        {
            return;
        }
        if views.changed().await.is_err() {
            return std::future::pending().await;
        }
    }
}

async fn written(
    app: &App,
    member: &Member,
    messages: &[SessionMessage],
) -> Result<String, String> {
    if let Some(own) = by_the_agent(app, member, messages).await {
        return own.map_err(|why| {
            format!(
                "The agent could not write its handoff: {}. The current session is unchanged.",
                why.trim_end_matches('.')
            )
        });
    }
    let said = messages_to_transit_said(messages);
    crate::agent_transit::summarize_for_session_compaction(app, &member.record, &said)
        .await
        .ok_or_else(|| {
            "The agent could not summarize this conversation. The current session is unchanged."
                .to_owned()
        })
}

/// What the new chat opens with. `Err`: the answer to whoever asked for it; nothing changed.
pub(super) async fn summary(
    app: &App,
    member: &Member,
    source: &RotationSource,
    messages: &[SessionMessage],
) -> Result<String, Box<Response>> {
    let said = tokio::select! {
        said = written(app, member, messages) => said,
        () = moved_on(member, source) => return Err(Box::new(conflict_response(MOVED))),
    };
    said.map_err(|why| {
        eprintln!(
            "clarp-host: no handoff for {}: {why}",
            member.record.session
        );
        Box::new(ApiError::new(StatusCode::BAD_GATEWAY, why).into_response())
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn said(role: &str, text: &str) -> SessionMessage {
        SessionMessage {
            id: text.to_owned(),
            role: role.to_owned(),
            text: text.to_owned(),
            timestamp_ms: 1,
            origin: role.to_owned(),
            audience: None,
        }
    }

    #[test]
    fn the_agent_is_given_what_it_has_not_answered_and_nothing_else() {
        let mut chat = vec![said("user", "first"), said("assistant", "answer")];
        assert_eq!(asked(&chat).unwrap(), ASK);
        chat.extend([said("system", "a notice"), said("user", "ship on Friday")]);
        chat.push(said("user", "no, on Monday"));
        let prompt = asked(&chat).unwrap();
        assert!(prompt.starts_with(ASK));
        assert!(prompt.ends_with("User: ship on Friday\n\nUser: no, on Monday"));
        assert!(!prompt.contains("a notice") && !prompt.contains("first"));
        // Left out without a word they would be lost.
        chat.push(said("user", &"x".repeat(UNANSWERED_MOST)));
        assert!(asked(&chat).is_err());
    }

    #[test]
    fn an_empty_handoff_and_one_that_is_too_long_are_refused() {
        assert_eq!(accepted("  the port is 1 \n").unwrap(), "the port is 1");
        assert!(accepted(" \n").is_err());
        assert!(accepted(&"é".repeat(SUMMARY_MOST)).is_ok());
        assert!(accepted(&"é".repeat(SUMMARY_MOST + 1)).is_err());
    }
}
