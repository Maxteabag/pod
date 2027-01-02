//! The user's yes to an answer that the Live Agent suggests for a card.
//!
//! The yes is the user's own answer. So the line they say yes to is the card's and never the
//! model's: the Host writes it, for the card as it is then ([`suggest`]). And the Host gives the
//! answer, as `POST /decisions/{id}/resolve` and `/dismiss` take it from whoever tapped
//! ([`answer`]). No app is asked to: the phone that records may be off, or an agent may be using it.
use super::act::{Done, heard_aloud};
use super::book::{Action, Status};
use crate::edge::{App, Principal};
use crate::library;
use clarp_artifacts::model::approval_options;
use clarp_kernel::artifacts::{decisions::Decision, shared::Side};
use serde_json::{Map, Value, json};

const RESOLVE: &str = "decision.resolve";
const DISMISS: &str = "decision.dismiss";

const ITSELF: &str = "Answer the card itself";
const NOT_BY_HAND: &str = "An agent paired this app or is using it: answer the card itself";

/// Whether an action answers a card, or puts it away without an answer.
pub(super) fn answers(action: &str) -> bool {
    matches!(action, RESOLVE | DISMISS)
}

/// What the model is told of it, in place of what the app says of its own command. Words of the
/// model's would reach whoever asks as the user's: those are written on the card itself.
pub(super) fn can(action: &str) -> Option<(&'static str, Value)> {
    (action == RESOLVE).then(|| {
        (
            "Suggest an answer to a card that waits for them. Their tap gives it. option_id is the id of one of its options, or accepted or rejected where it asks for a yes or a no. An answer in words of their own they write on the card itself.",
            json!({"id": "string", "option_id": "string"}),
        )
    })
}

/// The card that is meant and the option, `None` to put it away. Nothing else that the model says
/// of it counts.
fn meant(action: &Action) -> Option<(&str, Option<&str>)> {
    let said = |key: &str| {
        let said = action.params[key].as_str().map(str::trim);
        said.filter(|said| !said.is_empty())
    };
    let id = said("id").filter(|id| !id.contains('/'))?;
    if action.what == DISMISS {
        return Some((id, None));
    }
    let option = said("option_id").filter(|_| said("custom_text").is_none())?;
    Some((id, Some(option)))
}

/// The words of an option, and how `POST /decisions/{id}/resolve` takes it.
fn option(asked: &Decision, option: &str) -> Option<(String, Map<String, Value>)> {
    let (options, id, answer) = if asked.response_type == "approval" {
        let choice = library::approval_choice(option)?;
        let options = approval_options(&asked.yes_label, &asked.no_label);
        (options, choice, ("choice", json!(choice)))
    } else {
        let answer = json!({"option_id": option});
        (asked.options.clone(), option, ("answer", answer))
    };
    let chosen = options.iter().find(|known| known["id"] == id)?;
    let label = chosen["label"].as_str()?.to_owned();
    Some((label, Map::from_iter([(answer.0.to_owned(), answer.1)])))
}

/// Why a card takes no answer any more. `None` while it does.
fn closed(asked: &Decision, now: i64) -> Option<&'static str> {
    if asked.open(now) {
        return None;
    }
    Some(match asked.status.as_str() {
        "accepted" | "rejected" | "answered" => "This card has been answered already",
        "pending" | "expired" => "The time to answer this card is over",
        _ => "This card was closed without an answer",
    })
}

/// Why a card does not take what was suggested for it as it was at `revision`.
fn changed(asked: &Decision, revision: i64, now: i64) -> Option<&'static str> {
    closed(asked, now).or_else(|| {
        (asked.revision != revision).then(|| {
            if asked.active_snooze(now).is_some() {
                "You have put this card off since: answer the card itself"
            } else {
                "This card has changed since: answer the card itself"
            }
        })
    })
}

/// Makes an answer to a card what the user can say yes to, or says why it cannot be: then nothing
/// waits for their tap, and the model sees that it was tried. The line says why, as it is all that
/// an app may show.
pub(super) async fn suggest(app: &App, action: &mut Action) {
    if !answers(&action.what) {
        return;
    }
    match offer(app, action).await {
        Ok((line, revision)) => {
            action.chip = line;
            action.card_revision = Some(revision);
        }
        Err(why) => {
            action.chip = why.to_owned();
            action.status = Status::Failed;
            action.asks = None;
            action.error = Some(why.to_owned());
        }
    }
}

/// The line, and the revision of the card that it was read from.
async fn offer(app: &App, action: &Action) -> Result<(String, i64), &'static str> {
    let (id, chosen) = meant(action).ok_or(ITSELF)?;
    // It may be a card of another computer that the phone shows too.
    let card = library::card_now(app, id).await.ok_or(ITSELF)?;
    let asked = card.decision.as_ref().ok_or(ITSELF)?;
    if let Some(why) = closed(asked, app.clock.now_ms()) {
        return Err(why);
    }
    let label = match chosen {
        Some(chosen) => option(asked, chosen).ok_or(ITSELF)?.0,
        None => "Dismiss".to_owned(),
    };
    Ok((line(&label, &asked.question), asked.revision))
}

/// The answer, then the whole question. The app shows what fits, and the rest where it is opened.
fn line(answer: &str, question: &str) -> String {
    let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    format!("{}: {}", words(answer), words(question))
}

/// Gives the answer that the user said yes to. `user`: who tapped, where it is the user in an app
/// of their own that no agent is using. `phone`: what the app that records last said of itself.
/// Where the card does not take it, the line says why.
pub(super) async fn answer(
    app: &App,
    action: &mut Action,
    phone: &Value,
    user: Option<&Principal>,
) -> Done {
    let given = match user {
        Some(user) => give(app, action, phone, user).await,
        None => Err(NOT_BY_HAND.to_owned()),
    };
    match given {
        Ok(receipt) => Done::applied(receipt, None),
        Err(why) => {
            action.chip = format!("{why} · {}", action.chip);
            Done::failed(why)
        }
    }
}

/// What came of it holds the card's id and not its words: the model reads that.
async fn give(
    app: &App,
    action: &Action,
    phone: &Value,
    user: &Principal,
) -> Result<Value, String> {
    // Without one it was suggested before the Host wrote the line, in the model's words.
    let revision = action.card_revision.ok_or(ITSELF)?;
    let (id, chosen) = meant(action).ok_or(ITSELF)?;
    let card = library::card_now(app, id).await.ok_or(ITSELF)?;
    let asked = card.decision.as_ref().ok_or(ITSELF)?;
    if let Some(why) = changed(asked, revision, app.clock.now_ms()) {
        return Err(why.to_owned());
    }
    let (how, mut given) = match chosen {
        Some(chosen) => {
            let (_, mut given) = option(asked, chosen).ok_or(ITSELF)?;
            // As the app asks for it with an answer on the card.
            given.insert("synthesize_audio".to_owned(), json!(heard_aloud(phone)));
            ("resolve", given)
        }
        None => ("dismiss", Map::new()),
    };
    // The card's book compares it again in the same step as it takes the answer.
    given.insert("expected_revision".to_owned(), json!(revision));
    let path = format!("{id}/{how}");
    let said = library::decide(app, &path, (None, Side::Owner), Some(user), &given)
        .await
        .map_err(|why| why.message().to_owned())?;
    Ok(json!({"decision_id": id, "status": said["artifact"]["decision"]["status"]}))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "card_tests.rs"]
mod tests;
