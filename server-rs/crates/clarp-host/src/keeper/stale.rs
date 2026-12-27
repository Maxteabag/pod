//! A deterministic question for a durable goal. Only the user's choice changes the goal.
use super::{cut, rules};
use crate::agent::{plan_shown, with_goals};
use crate::edge::App;
use crate::features::goals::module_janitor;
use crate::fleet::{AgentRecord, Directory, Member};
use crate::library::{self, Want};
use clarp_actor::{Actor, ActorError, Kept, Outputs};
use clarp_kernel::artifacts::{Artifact, ArtifactBook, Refused, Why, decisions::Ask};
use clarp_kernel::goals::{GoalBook, Plan, ledger::Author};
use clarp_protocol::module_policy::ModulePolicy;
use serde_json::{Value, json};
use std::collections::HashMap;

pub(crate) const KEY: &str = "goal_stale_triage";
const DAY: i64 = 86_400_000;
const MAX_STALE_AGE_MS: i64 = 14 * DAY;
const MAX_PENDING_STALE_DECISIONS_GLOBAL: usize = 3;
const MAX_PENDING_STALE_DECISIONS_PER_AGENT: usize = 1;

fn eligible(record: &AgentRecord) -> bool {
    record.archived_at_ms.is_none()
        && record.deleted_at_ms.is_none()
        && !record.bound()
        && !record.is_janitor
        && !record.is_oracle_internal
        && !record.is_test
        && !record.is_helper_chat()
        && record.parent_agent_id.is_none()
}

// Snoozing hides a pending decision temporarily. It still occupies a slot.
fn pending(book: &ArtifactBook, now: i64) -> usize {
    book.artifacts()
        .filter(|a| {
            is_card(a)
                && a.archived_at.is_none()
                && a.deleted_at.is_none()
                && a.decision.as_ref().is_some_and(|d| d.open(now))
        })
        .count()
}

pub(super) fn capacity(directory: &Directory, now: i64) -> usize {
    let total = directory
        .all()
        .map(|m| pending(&m.agent.view().books.artifacts, now))
        .sum::<usize>();
    MAX_PENDING_STALE_DECISIONS_GLOBAL.saturating_sub(total)
}

fn reference(plan: &Plan) -> String {
    format!("goal-stale:{}:r{}", plan.plan_id, plan.revision)
}

// A reference stays spent even when archived, dismissed, withdrawn or answered.
fn covered(book: &ArtifactBook, reference: &str) -> bool {
    book.artifacts()
        .any(|a| a.reference_id == reference && a.decision.is_some())
}

fn current<'a>(goals: &'a GoalBook, meta: &Value, id: &str) -> Option<&'a Plan> {
    let plan = goals.plan(meta["plan_id"].as_str()?)?;
    let matches = match meta["status"].as_str()? {
        "paused" => plan.status == "paused",
        "stalled" => matches!(plan.status.as_str(), "active" | "blocked"),
        _ => false,
    };
    (matches && plan.goal.is_some() && meta["revision"] == plan.revision && reference(plan) == id)
        .then_some(plan)
}

pub(crate) fn can_ask(actor: &Actor, record: &AgentRecord, ask: &Ask, now: i64) -> bool {
    let Some(meta) = ask.payload.as_ref().and_then(|v| v.get(KEY)) else {
        return false;
    };
    actor.moved().is_none()
        && eligible(record)
        && pending(actor.artifacts(), now) < MAX_PENDING_STALE_DECISIONS_PER_AGENT
        && current(actor.goals(), meta, &ask.reference_id)
            .is_some_and(|p| p.agent_id == record.agent_id)
        && !covered(actor.artifacts(), &ask.reference_id)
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

/// The last explicit pause survives later checkpoint writes. Dormant views can
/// omit history but retain the continuation's observation of the pause.
fn stale_since<'a>(
    plan: &'a Plan,
    world: Option<&rules::World<'_>>,
    now: i64,
) -> Option<(&'static str, i64, &'a str)> {
    let goal = plan.goal.as_ref()?;
    let wake = &goal.continuation;
    let state = wake.get("state").and_then(Value::as_str);
    let reason = wake
        .get("reason")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let updated = if plan.updated_at > 0 {
        plan.updated_at
    } else {
        plan.created_at
    };
    let (status, since, why) = match plan.status.as_str() {
        "paused" => {
            let pause = goal.history.iter().rev().find(|e| e["kind"] == "pause");
            let at = pause
                .and_then(|e| e["at"].as_i64())
                .or_else(|| {
                    wake.get("observed_at")
                        .filter(|_| state == Some("paused"))
                        .and_then(Value::as_i64)
                })
                .unwrap_or(updated);
            let why = pause
                .and_then(|e| e["detail"]["reason"].as_str())
                .unwrap_or(reason);
            ("paused", at, why)
        }
        "blocked" => ("stalled", updated, reason),
        "active" => {
            let world = world?;
            let last_edit = goal
                .history
                .iter()
                .rev()
                .find(|e| e["kind"] != "updater")
                .and_then(|e| e["at"].as_i64())
                .unwrap_or(updated);
            let last = last_edit
                .max(plan.created_at)
                .max(world.last_written.unwrap_or(0))
                .max(
                    world
                        .jobs
                        .iter()
                        .filter_map(|job| job.terminal_at)
                        .max()
                        .unwrap_or(0),
                );
            if world
                .jobs
                .iter()
                .any(|j| matches!(j.status.as_str(), "queued" | "running"))
            {
                return None;
            }
            if matches!(state, Some("blocked" | "attention")) {
                (
                    "stalled",
                    last.max(wake.get("observed_at").and_then(Value::as_i64).unwrap_or(0)),
                    reason,
                )
            } else if let Some(stall) = rules::stall(world, now) {
                // Preserve the kernel's three-day idle rule. A provider failure
                // can be flagged earlier, but still needs a full day.
                ("stalled", last.max(stall.since), stall.cause)
            } else {
                // A keeper checkpoint can outlive the interrupted turn that
                // explained it. Never revive an old flag after work resumed.
                let updater = goal.fields.get("updater")?;
                let at = updater["at"].as_i64()?;
                let progress = updater["progress"].as_str()?;
                if updater["by"] != rules::ROLE
                    || at < last
                    || !progress.starts_with("Stalled since ")
                    || state == Some("waiting")
                    || wake
                        .get("due_at")
                        .and_then(Value::as_i64)
                        .is_some_and(|due| due > now)
                {
                    return None;
                }
                ("stalled", at, progress)
            }
        }
        _ => return None,
    };
    let elapsed = now.saturating_sub(since);
    ((DAY..=MAX_STALE_AGE_MS).contains(&elapsed)).then_some((status, since, why))
}

fn question(plan: &Plan, status: &str, elapsed: i64, reason: &str) -> Ask {
    let age = if elapsed >= 2 * DAY {
        format!("{} days", elapsed / DAY)
    } else {
        format!("{} hours", elapsed / 3_600_000)
    };
    let label = if status == "paused" {
        "Paused"
    } else {
        "Stalled"
    };
    let done = plan
        .items
        .iter()
        .filter(|item| item.status == "completed")
        .count();
    let mut summary = format!(
        "“{}” has been {status} for {age}. {done}/{} steps done.",
        plan.title,
        plan.items.len()
    );
    if !reason.trim().is_empty() {
        summary.push_str(&format!(
            " Reason: {}.",
            cut(reason.trim(), 200).trim_end_matches('.')
        ));
    }
    summary.push_str(" What would you like to do with it?");
    Ask {
        reference_id: reference(plan),
        title: format!("{label} goal: {}", cut(&plan.title, 100)),
        question: json!(summary),
        response_type: json!("single_choice"),
        response_effort: json!("quick"),
        allow_custom_text: Some(json!(true)),
        options: Some(json!([
            {"id":"resume","label":"Resume goal","description":"Unpause and let the agent continue working on it"},
            {"id":"complete","label":"Mark done","description":"Mark this goal completed and close it out"},
            {"id":"cancel","label":"Cancel & clear","description":"Close this goal and remove it from the active banner"}
        ])),
        payload: Some(
            json!({(KEY): {"plan_id":plan.plan_id,"revision":plan.revision,"status":status}}),
        ),
        ..Ask::default()
    }
}

pub(super) struct Sweep<'a> {
    pub app: &'a App,
    pub janitor: &'a str,
    pub generation: u64,
    pub policy: &'a ModulePolicy,
    pub now: i64,
    pub remaining: &'a mut usize,
    /// Owner id to stale timestamp and question for its freshest eligible goal.
    pub candidates: HashMap<String, (i64, Ask)>,
}

impl Sweep<'_> {
    pub fn consider(&mut self, owner: &Member, plan: &Plan, world: Option<&rules::World<'_>>) {
        if *self.remaining == 0 || !eligible(&owner.record) {
            return;
        }
        let Some((status, since, why)) = stale_since(plan, world, self.now) else {
            return;
        };
        let view = owner.agent.view();
        let id = &owner.record.agent_id;
        if self.now.saturating_sub(view.last_activity_ms) > MAX_STALE_AGE_MS
            || self
                .candidates
                .get(id)
                .is_some_and(|(best, _)| *best >= since)
            || covered(&view.books.artifacts, &reference(plan))
        {
            return;
        }
        // Only the freshest uncovered goal of each owner can win a slot.
        self.candidates.insert(
            id.clone(),
            (since, question(plan, status, self.now - since, why)),
        );
    }

    pub async fn publish(mut self) {
        let mut candidates: Vec<_> = self.candidates.drain().collect();
        candidates.sort_unstable_by(|(a, (at_a, _)), (b, (at_b, _))| at_b.cmp(at_a).then(a.cmp(b)));
        for (id, (since, ask)) in candidates {
            if *self.remaining == 0 || !self.enabled().await {
                break;
            }
            let directory = self.app.fleet.directory();
            let Some(owner) = directory.by_id(&id) else {
                continue;
            };
            let now = self.app.clock.now_ms();
            let view = owner.agent.view();
            if !eligible(&owner.record)
                || !(DAY..=MAX_STALE_AGE_MS).contains(&now.saturating_sub(since))
                || now.saturating_sub(view.last_activity_ms) > MAX_STALE_AGE_MS
                || pending(&view.books.artifacts, now) >= MAX_PENDING_STALE_DECISIONS_PER_AGENT
            {
                continue;
            }
            if capacity(&directory, now) == 0 {
                break;
            }
            let request = Want::GoalQuestion(Box::new(ask));
            match library::publish_request(self.app, owner, request).await {
                Ok(_) => *self.remaining -= 1,
                Err(error) if error.message() == "decision source changed" => {}
                Err(_) => {
                    // The owner may have committed before the reply failed.
                    *self.remaining = 0;
                    eprintln!("clarp-host: Goal keeper could not publish a goal decision");
                }
            }
        }
    }

    async fn enabled(&self) -> bool {
        let app = self.app;
        let enabled = app
            .janitors
            .read(app, |book, world, _| {
                book.configs
                    .get(self.janitor)
                    .is_some_and(|cfg| cfg.generation == self.generation)
                    && book
                        .eligible(rules::ROLE, world)
                        .iter()
                        .any(|id| id == self.janitor)
            })
            .await
            .unwrap_or(false);
        enabled && module_janitor::runtime_policy(app).as_ref() == Some(self.policy)
    }

    pub async fn reconcile(&self, owner: &Member) {
        let view = owner.agent.view();
        for card in view.books.artifacts.artifacts().filter(|a| is_card(a)) {
            let Some(d) = card.decision.as_ref().filter(|d| d.open(self.now)) else {
                continue;
            };
            if current(&view.books.goals, &card.payload[KEY], &card.reference_id).is_none() {
                let path = format!("{}/withdraw", d.decision_id);
                let data = [("session".into(), json!(card.session))]
                    .into_iter()
                    .collect();
                // Use normal withdrawal so pending pushes are retracted too.
                if library::decide(self.app, &path, None, None, &data)
                    .await
                    .is_err()
                {
                    eprintln!("clarp-host: Goal keeper could not withdraw an obsolete decision");
                }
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
        if let Some(plan) = current(actor.goals(), &card.payload[KEY], &card.reference_id)
            && plan.agent_id == record.agent_id
        {
            let who = match d.resolved_by.as_str() {
                agent if agent.starts_with("agent:") => agent,
                _ => "User",
            };
            let reason = format!("{who} chose {action} via Goal keeper stale-goal decision");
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
