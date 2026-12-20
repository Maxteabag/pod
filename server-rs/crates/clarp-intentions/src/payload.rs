//! The `GET /intentions` payload: tracked items, uncaptured live activity and the summary.

use std::collections::{BTreeMap, HashMap, HashSet};

#[cfg(test)]
use serde_json::Value;

use crate::model::*;
use crate::ops::*;
use crate::text::*;

/// Maximum number of projected `uncaptured_activity` rows returned by `GET /intentions`.
pub const UNCAPTURED_ACTIVITY_MAX: usize = 25;
/// Maximum title length for projected `uncaptured_activity` items in `GET /intentions`.
pub const UNCAPTURED_TITLE_MAX_CHARS: usize = 200;
/// Maximum summary/checkpoint snippet length for projected `uncaptured_activity` items.
pub const UNCAPTURED_SNIPPET_MAX_CHARS: usize = 300;

pub fn clip_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut clipped: String = text.chars().take(max_chars).collect();
    clipped.push('…');
    clipped
}
#[cfg(test)]
pub fn extract_goal_checkpoint(plan: &Value) -> (usize, usize, String) {
    let mut completed = 0usize;
    let mut total = 0usize;
    let mut active_title: Option<String> = None;
    let mut pending_title: Option<String> = None;
    let mut last_done_title: Option<String> = None;

    if let Some(items) = plan.get("items").and_then(Value::as_array) {
        for item in items {
            let status = item.get("status").and_then(Value::as_str).unwrap_or("");
            let title = item
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            total += 1;
            match status {
                "completed" | "done" => {
                    completed += 1;
                    if !title.is_empty() {
                        last_done_title = Some(title.to_string());
                    }
                }
                "in_progress" | "active" => {
                    if active_title.is_none() && !title.is_empty() {
                        active_title = Some(title.to_string());
                    }
                }
                _ => {
                    if pending_title.is_none() && !title.is_empty() {
                        pending_title = Some(title.to_string());
                    }
                }
            }
            if let Some(subs) = item.get("subtasks").and_then(Value::as_array) {
                for sub in subs {
                    let sub_status = sub.get("status").and_then(Value::as_str).unwrap_or("");
                    total += 1;
                    if matches!(sub_status, "completed" | "done") {
                        completed += 1;
                    }
                }
            }
        }
    }

    let checkpoint = active_title
        .map(|t| format!("In progress: {t}"))
        .or_else(|| pending_title.map(|t| format!("Next: {t}")))
        .or_else(|| last_done_title.map(|t| format!("Completed: {t}")))
        .unwrap_or_default();
    (completed, total, checkpoint)
}

#[derive(Debug, Clone)]
pub struct LiveMemberMeta {
    pub session: String,
    pub owner_name: String,
    pub worker_sessions: Vec<String>,
    pub live_state: String,
    pub active_workers: Vec<IntentionLiveWorker>,
    pub active_jobs: Vec<IntentionLiveJob>,
}

pub const LIVE_LIMIT: usize = 6;

fn project_activity(item: &mut IntentionView, member: Option<&LiveMemberMeta>) {
    if matches!(item.status.as_str(), "done" | "verified_done" | "closed") {
        return;
    }
    if let Some(meta) = member {
        item.active_workers
            .extend(meta.active_workers.iter().take(LIVE_LIMIT).cloned());
        item.active_jobs
            .extend(meta.active_jobs.iter().take(LIVE_LIMIT).cloned());
    }
    let summary = if let Some(job) = item.active_jobs.first() {
        format!("Running: {}", job.label)
    } else if !item.active_workers.is_empty() {
        let names = item
            .active_workers
            .iter()
            .map(|w| w.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let count = item.active_workers.len();
        let noun = if count == 1 { "helper" } else { "helpers" };
        format!("Working · {count} {noun}: {names}")
    } else if item.live_state == "working" {
        "Working now".into()
    } else {
        clip_chars(item.checkpoint.trim(), 180)
    };
    item.live_summary = clip_chars(&summary.replace(['\r', '\n'], " "), 180);
}

pub fn summarize_payload(items: &[IntentionView], uncaptured_count: usize) -> IntentionsSummary {
    let mut summary = IntentionsSummary {
        total: items.len(),
        uncaptured_count,
        ..IntentionsSummary::default()
    };
    for item in items {
        match item.status.as_str() {
            "captured" => summary.captured += 1,
            "triaged" => summary.triaged += 1,
            "active" => summary.active += 1,
            "verify" => summary.verify += 1,
            "blocked" | "waiting_on_you" | "possibly_dropped" => summary.blocked += 1,
            "done" | "verified_done" => summary.done += 1,
            "closed" => summary.closed += 1,
            _ => summary.captured += 1,
        }
    }
    summary.in_flight = summary.triaged + summary.active;
    summary.attention = summary.blocked + summary.verify;
    summary
}

pub fn assemble_payload(
    tracked: Vec<TrackedIntentionRecord>,
    meta_by_session: &HashMap<String, LiveMemberMeta>,
    meta_by_persona: &HashMap<String, LiveMemberMeta>,
    live_goals_by_id: BTreeMap<String, LiveGoalInfo>,
    now_ms: i64,
) -> IntentionsPayload {
    let mut covered_plan_ids: HashSet<String> = HashSet::new();
    let mut items: Vec<IntentionView> = Vec::with_capacity(tracked.len());

    for rec in tracked {
        let status = normalize_status(&rec.status).to_string();
        let matched_meta = (!rec.owner_session.is_empty())
            .then(|| meta_by_session.get(&rec.owner_session.to_ascii_lowercase()))
            .flatten()
            .or_else(|| {
                (!rec.owner_name.is_empty())
                    .then(|| meta_by_persona.get(&rec.owner_name.to_ascii_lowercase()))
                    .flatten()
            });

        let kind = normalized_kind(&rec.kind).unwrap_or("task");
        // Owner activity is fleet-wide. It cannot identify which question
        // a helper or job is answering. Preserve explicit item links only.
        let activity = matched_meta.filter(|_| kind != "question");
        let mut owner_session = rec.owner_session.clone();
        let mut owner_name = rec.owner_name.clone();
        let mut worker_sessions = rec.worker_sessions.clone();
        let mut live_state = "idle".to_string();

        if let Some(meta) = matched_meta {
            owner_session = meta.session.clone();
            if owner_name.is_empty() {
                owner_name = meta.owner_name.clone();
            }
        }
        if let Some(meta) = activity {
            live_state = meta.live_state.clone();
            if worker_sessions.is_empty()
                && !matches!(status.as_str(), "done" | "verified_done" | "closed")
            {
                for worker in &meta.worker_sessions {
                    if !worker_sessions.contains(worker) {
                        worker_sessions.push(worker.clone());
                    }
                }
            }
        }

        let mut completed_steps = rec.completed_steps;
        let mut total_steps = rec.total_steps;
        let mut checkpoint = rec.checkpoint.clone();
        let mut updated_at = rec.updated_at;

        if !rec.linked_plan_id.is_empty()
            && let Some(live_goal) = live_goals_by_id.get(&rec.linked_plan_id)
        {
            if status != "closed" {
                covered_plan_ids.insert(rec.linked_plan_id.clone());
            }
            if live_goal.total_steps > 0 {
                completed_steps = live_goal.completed_steps;
                total_steps = live_goal.total_steps;
            }
            if !live_goal.checkpoint.is_empty()
                && (checkpoint.is_empty() || live_goal.updated_at >= rec.updated_at)
            {
                checkpoint = live_goal.checkpoint.clone();
            }
            updated_at = updated_at.max(live_goal.updated_at);
            // Goals carry the same owner-wide activity as the member.
            if kind != "question" && live_state == "idle" {
                live_state = live_goal.live_state.clone();
            }
            if kind != "question"
                && worker_sessions.is_empty()
                && !matches!(status.as_str(), "done" | "verified_done" | "closed")
            {
                for worker in &live_goal.worker_sessions {
                    if !worker_sessions.contains(worker) {
                        worker_sessions.push(worker.clone());
                    }
                }
            }
        }

        let progress = compute_progress(
            &status,
            completed_steps,
            total_steps,
            rec.progress,
            !rec.evidence.is_empty() || (rec.kind == "question" && !rec.answer.trim().is_empty()),
        );

        let mut item = IntentionView {
            source_kind: rec.source_kind,
            live_summary: String::new(),
            active_workers: Vec::new(),
            active_jobs: Vec::new(),
            kind: kind.into(),
            answer: rec.answer,
            answered_at: rec.answered_at,
            answer_message_id: rec.answer_message_id,
            id: rec.id,
            title: rec.title,
            summary: rec.summary,
            status,
            source: "tracked".to_string(),
            source_prompts: rec.source_prompts,
            prompt_entries: rec.prompt_entries,
            status_history: rec.status_history,
            owner_session,
            owner_name,
            worker_sessions,
            live_state,
            progress,
            completed_steps,
            total_steps,
            checkpoint,
            evidence: rec.evidence,
            linked_plan_id: rec.linked_plan_id,
            superseded_by: rec.superseded_by,
            created_at: rec.created_at,
            updated_at,
        };
        project_activity(&mut item, activity);
        items.push(item);
    }

    let mut uncaptured_activity: Vec<IntentionView> = Vec::new();
    for goal in live_goals_by_id.into_values() {
        if covered_plan_ids.contains(&goal.plan_id) {
            continue;
        }
        let progress = compute_progress(
            &goal.status,
            goal.completed_steps,
            goal.total_steps,
            None,
            false,
        );
        let mut item = IntentionView {
            source_kind: String::new(),
            live_summary: String::new(),
            active_workers: Vec::new(),
            active_jobs: Vec::new(),
            kind: "task".into(),
            answer: String::new(),
            answered_at: None,
            answer_message_id: String::new(),
            id: format!("goal:{}", goal.plan_id),
            title: goal.title,
            summary: goal.checkpoint.clone(),
            status: goal.status,
            source: "projected".to_string(),
            source_prompts: Vec::new(),
            prompt_entries: Vec::new(),
            status_history: Vec::new(),
            owner_session: goal.owner_session,
            owner_name: goal.owner_name,
            worker_sessions: goal.worker_sessions,
            live_state: goal.live_state,
            progress,
            completed_steps: goal.completed_steps,
            total_steps: goal.total_steps,
            checkpoint: goal.checkpoint,
            evidence: Vec::new(),
            linked_plan_id: goal.plan_id,
            superseded_by: None,
            created_at: goal.created_at,
            updated_at: goal.updated_at,
        };
        let member = meta_by_session.get(&item.owner_session.to_ascii_lowercase());
        project_activity(&mut item, member);
        uncaptured_activity.push(item);
    }

    let sort_views = |list: &mut [IntentionView]| {
        list.sort_by(|a, b| {
            status_rank(&a.status)
                .cmp(&status_rank(&b.status))
                .then_with(|| b.updated_at.cmp(&a.updated_at))
                .then_with(|| a.id.cmp(&b.id))
        });
    };
    sort_views(&mut items);
    sort_views(&mut uncaptured_activity);

    let summary = summarize_payload(&items, uncaptured_activity.len());
    let question = items.iter().filter(|item| item.kind == "question").count();
    IntentionsPayload {
        by_kind: KindCounts {
            task: items.len() - question,
            question,
        },
        items,
        uncaptured_activity,
        summary,
        updated_at: now_ms,
    }
}

impl IntentionsPayload {
    /// Keep fleet-wide tracked counts for both badges while narrowing the status summary.
    pub fn filter_kind(&mut self, raw: Option<&str>) -> Result<(), &'static str> {
        let Some(raw) = raw else { return Ok(()) };
        if raw.trim().eq_ignore_ascii_case("all") {
            return Ok(());
        }
        let kind = normalized_kind(raw).ok_or("kind must be task, question or all")?;
        self.items.retain(|item| item.kind == kind);
        if kind == "question" {
            self.uncaptured_activity.clear();
        }
        self.summary = summarize_payload(&self.items, self.uncaptured_activity.len());
        Ok(())
    }
}
