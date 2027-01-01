//! The question the keeper's model puts to the user about a durable goal. The words, the buttons
//! and whether to ask at all are the model's. Here is what must be exact: a card is about the plan
//! as the model read it, a goal has one open card at a time, and only the user's choice changes
//! the goal.
use super::world::fitted;
use crate::agent::{plan_shown, with_goals};
use crate::edge::App;
use crate::fleet::{AgentRecord, Directory, Member};
use crate::library::{self, Want};
use clarp_actor::{Actor, ActorError, Kept, Outputs};
use clarp_kernel::artifacts::shared::Side;
use clarp_kernel::artifacts::{Artifact, ArtifactBook, Refused, Why, decisions::Ask};
use clarp_kernel::goals::{GoalBook, Plan, ledger::Author};
use serde_json::{Value, json};

pub(crate) const KEY: &str = "goal_stale_triage";
/// What the card's buttons do, by the ids of its options ([`resolve`]).
const ACTIONS: [&str; 3] = ["resume", "complete", "cancel"];
/// What a card holds of a title, a question, a button and what is said under it.
const TITLE_SIGNS: usize = 200;
const QUESTION_SIGNS: usize = 4_000;
const LABEL_SIGNS: usize = 80;
const DESCRIPTION_SIGNS: usize = 300;

/// Whether the user hears from the agent itself. A helper is its maker's to answer for, and what
/// an agent does whose words are kept apart is read by no model of the Host's.
pub(super) fn eligible(record: &AgentRecord) -> bool {
    record.archived_at_ms.is_none()
        && record.deleted_at_ms.is_none()
        && !record.kept_apart()
        && !record.is_janitor
        && !record.is_oracle_internal
        && !record.is_test
        && !record.is_helper_chat()
        && record.parent_agent_id.is_none()
}

/// The cards of a goal, or of every goal, the oldest first.
fn cards<'a>(book: &'a ArtifactBook, plan_id: Option<&str>) -> Vec<&'a Artifact> {
    let about = |card: &&Artifact| plan_id.is_none_or(|id| card.payload[KEY]["plan_id"] == id);
    let mut cards: Vec<_> = book
        .artifacts()
        .filter(|a| is_card(a))
        .filter(about)
        .collect();
    cards.sort_by_key(|card| card.created_at);
    cards
}

/// Snoozing hides a card for a while. It is still open.
fn open(card: &Artifact, now: i64) -> bool {
    card.archived_at.is_none()
        && card.deleted_at.is_none()
        && card.decision.as_ref().is_some_and(|d| d.open(now))
}

/// What the user was asked about this goal before, and what became of it.
pub(super) fn earlier(book: &ArtifactBook, plan_id: &str, now: i64) -> Vec<Value> {
    let told = |card: &&Artifact| {
        let d = card.decision.as_ref()?;
        let answer = match (&d.answer["option_id"], &d.answer["text"]) {
            (Value::String(chosen), _) => chosen.clone(),
            (_, Value::String(text)) => fitted(text, QUESTION_SIGNS),
            _ if open(card, now) => "not answered yet; the card is open".to_owned(),
            _ => d.resolved_choice.clone(),
        };
        let hours = now.saturating_sub(card.created_at) / 3_600_000;
        let question = fitted(&d.question, QUESTION_SIGNS);
        Some(json!({"asked_hours_ago": hours, "question": question, "answer": answer}))
    };
    cards(book, Some(plan_id)).iter().filter_map(told).collect()
}

/// How many cards about goals wait for the user, over all agents.
pub(super) fn waiting(directory: &Directory, now: i64) -> usize {
    let of = |member: &std::sync::Arc<Member>| {
        let view = member.agent.view();
        let all = cards(&view.books.artifacts, None);
        all.into_iter().filter(|card| open(card, now)).count()
    };
    directory.all().map(of).sum()
}

fn current<'a>(goals: &'a GoalBook, meta: &Value) -> Option<&'a Plan> {
    let plan = goals.plan(meta["plan_id"].as_str()?)?;
    let is_open = matches!(plan.status.as_str(), "active" | "paused" | "blocked");
    (is_open && plan.goal.is_some() && meta["revision"] == plan.revision).then_some(plan)
}

pub(crate) fn can_ask(actor: &Actor, record: &AgentRecord, ask: &Ask, now: i64) -> bool {
    let Some(meta) = ask.payload.as_ref().and_then(|v| v.get(KEY)) else {
        return false;
    };
    actor.moved().is_none()
        && eligible(record)
        && current(actor.goals(), meta).is_some_and(|plan| {
            plan.agent_id == record.agent_id
                && !cards(actor.artifacts(), Some(&plan.plan_id))
                    .into_iter()
                    .any(|card| open(card, now))
        })
}

pub(crate) fn is_card(card: &Artifact) -> bool {
    card.kind == "question"
        && card.reference_id.starts_with("goal-stale:")
        && card.payload.contains_key(KEY)
}

pub(crate) fn withdrawn(card: &Artifact) -> bool {
    is_card(card)
        && card
            .decision
            .as_ref()
            .is_some_and(|d| d.resolved_choice == "withdrawn")
}

/// The card as the model wrote it, or what a card cannot hold of it, in words for the model.
pub(super) fn drafted(written: &Value) -> Result<Option<Ask>, String> {
    if written.is_null() {
        return Ok(None);
    }
    let text = |value: &Value, what: &str, most: usize| -> Result<String, String> {
        let said = value.as_str().unwrap_or_default().trim().to_owned();
        match said.chars().count() {
            0 => Err(format!("its {what} is missing")),
            signs if signs > most => Err(format!(
                "its {what} has {signs} characters, where {most} fit"
            )),
            _ => Ok(said),
        }
    };
    let listed = written["options"].as_array().map_or(&[][..], Vec::as_slice);
    if !(2..=3).contains(&listed.len()) {
        return Err(format!("it has {} buttons, where 2 or 3 fit", listed.len()));
    }
    let mut options: Vec<Value> = Vec::new();
    for option in listed {
        let id = option["id"].as_str().unwrap_or_default();
        if !ACTIONS.contains(&id) || options.iter().any(|known| known["id"] == id) {
            return Err(format!(
                "the ids of its buttons have to be different ones of {}",
                ACTIONS.join(", ")
            ));
        }
        let mut kept = json!({"id": id, "label": text(&option["label"], "label", LABEL_SIGNS)?});
        if option["description"]
            .as_str()
            .is_some_and(|said| !said.trim().is_empty())
        {
            let under = text(&option["description"], "description", DESCRIPTION_SIGNS)?;
            kept["description"] = json!(under);
        }
        options.push(kept);
    }
    Ok(Some(Ask {
        title: text(&written["title"], "title", TITLE_SIGNS)?,
        question: json!(text(&written["question"], "question", QUESTION_SIGNS)?),
        response_type: json!("single_choice"),
        response_effort: json!("quick"),
        allow_custom_text: Some(json!(true)),
        options: Some(json!(options)),
        ..Ask::default()
    }))
}

/// Puts the card before the user, about the plan as the model read it. `Err`: why it was not.
pub(super) async fn publish(
    app: &App,
    owner: &Member,
    (plan_id, revision, status): (&str, i64, &str),
    mut ask: Ask,
) -> Result<(), String> {
    let asked = cards(&owner.agent.view().books.artifacts, Some(plan_id)).len();
    let again = if asked > 0 {
        format!(":{asked}")
    } else {
        String::new()
    };
    ask.reference_id = format!("goal-stale:{plan_id}:r{revision}{again}");
    let status = if status == "paused" {
        "paused"
    } else {
        "stalled"
    };
    ask.payload =
        Some(json!({(KEY): {"plan_id": plan_id, "revision": revision, "status": status}}));
    let request = Want::GoalQuestion(Box::new(ask));
    let said = library::publish_request(app, owner, request).await;
    said.map(drop).map_err(|why| match why.message() {
        "decision source changed" => {
            "the goal changed meanwhile, or a card about it is open".to_owned()
        }
        why => why.to_owned(),
    })
}

/// Takes back the cards of an agent whose goal is no longer as it was when they were written.
pub(super) async fn reconcile(app: &App, owner: &Member, now: i64) {
    let view = owner.agent.view();
    for card in cards(&view.books.artifacts, None) {
        let Some(d) = card.decision.as_ref().filter(|d| d.open(now)) else {
            continue;
        };
        if current(&view.books.goals, &card.payload[KEY]).is_none() {
            let path = format!("{}/withdraw", d.decision_id);
            let data = [("session".into(), json!(card.session))]
                .into_iter()
                .collect();
            // Use normal withdrawal so pending pushes are retracted too.
            if library::decide(app, &path, (None, Side::Agent), None, &data)
                .await
                .is_err()
            {
                eprintln!("clarp-host: Goal keeper could not withdraw an obsolete decision");
            }
        }
    }
}

/// One append commits the normalized answer, plan artifact and user ledger event.
/// A late tap closes only the question. Free text retains ordinary delivery.
pub(crate) fn resolve(
    actor: &mut Actor,
    record: &AgentRecord,
    card: &mut Artifact,
    now: i64,
) -> Result<Result<Outputs, Refused>, ActorError> {
    let mut change = None;
    if let Some(d) = &mut card.decision
        && let Some(action @ ("cancel" | "resume" | "complete")) = d.answer["option_id"].as_str()
    {
        d.delivery = None;
        if let Some(plan) = current(actor.goals(), &card.payload[KEY])
            && plan.agent_id == record.agent_id
        {
            let who = match d.resolved_by.as_str() {
                agent if agent.starts_with("agent:") => agent,
                _ => "User",
            };
            let reason = format!("{who} chose {action} via Goal keeper decision");
            let result = with_goals(actor, now, |book, world| {
                if action == "complete" {
                    book.complete_by_user(&plan.plan_id, plan.revision, &reason, now)
                } else {
                    book.act_for_user(
                        &plan.plan_id,
                        plan.revision,
                        action,
                        &json!({"reason":reason}),
                        world,
                    )
                }
            });
            match result {
                Ok(applied) => change = Some(applied),
                Err(why) => {
                    return Ok(Err(Refused {
                        why: Why::Value,
                        message: why.0,
                    }));
                }
            }
        }
    }
    let mut artifacts = vec![card.clone()];
    if let Some(goal) = &change {
        artifacts.extend(plan_shown(actor, record, goal, None, now));
    }
    actor
        .keep(
            &Kept {
                goal: change.as_ref(),
                author: Author::User,
                artifacts: &artifacts,
                ..Kept::default()
            },
            now,
        )
        .map(Ok)
}
