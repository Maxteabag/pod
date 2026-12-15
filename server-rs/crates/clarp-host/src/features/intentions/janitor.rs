//! Chat-scoped debounce and serialized application of structured janitor actions.

use std::time::{Duration, Instant};

use clarp_intentions::model::{
    IntentionEvidence, PromptEntry, TrackedIntentionRecord, UpsertIntentionRequest,
};
use clarp_intentions::ops::apply_upsert_record;
use clarp_intentions::store::{load_tracked_records, lock_store, save_tracked_records};
use clarp_intentions::text::{is_trivial_prompt, normalize_status};
use clarp_protocol::module_policy::Hook;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::mpsc;

use crate::edge::App;
use crate::features::package_control::{record, runtime_config};

use super::inference::{self, Failure};

#[derive(Debug, Clone, Serialize)]
pub(super) struct Row {
    pub id: String,
    pub conversation: String,
    pub text: String,
    pub at_ms: i64,
    pub user: bool,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Action {
    Ignore,
    Create { title: String, summary: String },
    RefineMerge { id: String, summary: String },
    SetState { id: String, state: State },
    VerifyDone { id: String, evidence: String },
    Cancel { id: String },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum State {
    InProgress,
    WaitingOnYou,
}

pub(super) async fn run_chat(app: App, agent: String, mut inbox: mpsc::UnboundedReceiver<Row>) {
    while let Some(first) = inbox.recv().await {
        let Some((config, _)) = runtime_config(&app, "intentions", "capture") else {
            continue;
        };
        let mut rows = Vec::new();
        let quiet = Duration::from_secs(config.debounce_seconds);
        // Keep draining in arrival order, with no lock held while waiting for a model.
        accept(&app, config.hook, &mut rows, first);
        loop {
            let next = if quiet.is_zero() || rows.is_empty() {
                inbox.try_recv().ok()
            } else {
                tokio::time::timeout(quiet, inbox.recv())
                    .await
                    .ok()
                    .flatten()
            };
            let Some(row) = next else {
                break;
            };
            accept(&app, config.hook, &mut rows, row);
        }
        if !rows.is_empty() {
            run_batch(&app, &agent, &rows).await;
        }
    }
}

fn accept(app: &App, hook: Hook, rows: &mut Vec<Row>, row: Row) {
    let matches_hook = match hook {
        Hook::OnUserMessage => row.user,
        Hook::OnTurnFinished => !row.user,
        Hook::OnMessageOrTurnSettled => true,
        _ => false,
    };
    if !matches_hook {
        return;
    }
    if row.user && is_trivial_prompt(&row.text) {
        record(
            app,
            "capture",
            "skipped",
            Some(0),
            0,
            Some("trivial_user_message"),
        );
    } else if !row.text.trim().is_empty() {
        rows.push(row);
    }
}

fn open(rec: &TrackedIntentionRecord, session: &str) -> bool {
    rec.owner_session == session
        && !matches!(
            normalize_status(&rec.status),
            "closed" | "done" | "verified_done"
        )
}

async fn run_batch(app: &App, agent: &str, rows: &[Row]) {
    let Some((config, policy)) = runtime_config(app, "intentions", "capture") else {
        return;
    };
    let directory = app.fleet.directory();
    let Some(member) = directory.by_id(agent) else {
        return;
    };
    let chat = &member.record;
    if chat.deleted_at_ms.is_some()
        || chat.archived_at_ms.is_some()
        || member.agent.view().status.moved.is_some()
    {
        return;
    }
    let rows = rows
        .iter()
        .filter(|r| r.conversation == chat.conversation_id)
        .cloned()
        .collect::<Vec<_>>();
    if rows.is_empty() {
        return;
    }
    let session = &chat.session;
    let root = super::root(app);
    let before = {
        let _lock = lock_store();
        load_tracked_records(&root, app.clock.now_ms())
            .into_iter()
            .filter(|r| open(r, session))
            .collect::<Vec<_>>()
    };
    let has_user = rows.iter().any(|r| r.user);
    if before.is_empty() && !has_user {
        record(
            app,
            "capture",
            "skipped",
            Some(0),
            0,
            Some("no_open_intentions"),
        );
        return;
    }
    let open_items = before.iter().map(|r| json!({
        "id":r.id,"title":clip(&r.title, 240),"summary":clip(&r.summary, 1200),"state":r.status,
    })).collect::<Vec<_>>();
    let input = json!({
        "messages":rows.iter().map(|r| json!({
            "role": if r.user {"user"} else {"assistant"}, "text":clip(&r.text, 16000),
        })).collect::<Vec<_>>(),
        "open_intentions":open_items,
    });
    let start = Instant::now();
    let evaluated = inference::evaluate(app, chat, &config, &policy, &input).await;
    let latency = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
    match evaluated {
        Err(Failure::Skipped(reason)) => {
            record(app, "capture", "skipped", Some(0), latency, Some(reason))
        }
        Err(Failure::Error(reason, tokens)) => {
            record(app, "capture", "error", tokens, latency, Some(reason))
        }
        Ok((verdict, tokens)) => {
            // Recheck the configuration and identity after the network call. An owner policy
            // change or chat switch invalidates the result even when the request had been sent.
            let still_current = runtime_config(app, "intentions", "capture").as_ref()
                == Some(&(config, policy))
                && app
                    .fleet
                    .directory()
                    .by_id(agent)
                    .is_some_and(|m| m.record.conversation_id == chat.conversation_id);
            let outcome = if still_current {
                serde_json::from_value(verdict)
                    .ok()
                    .map_or(Err("janitor_action_invalid"), |action| {
                        apply(app, session, &rows, &before, action)
                    })
            } else {
                Err("janitor_configuration_or_chat_changed")
            };
            match outcome {
                Ok(outcome) => record(app, "capture", outcome, tokens, latency, None),
                Err(reason) => record(app, "capture", "error", tokens, latency, Some(reason)),
            }
        }
    }
}

fn clip(text: &str, count: usize) -> &str {
    text.char_indices()
        .nth(count)
        .map_or(text, |(end, _)| &text[..end])
}

fn concrete(evidence: &str, rows: &[Row]) -> bool {
    let receipt = evidence.split_whitespace().any(|word| {
        let word = word.trim_matches(|c: char| !c.is_ascii_alphanumeric());
        (7..=64).contains(&word.len())
            && word.bytes().all(|b| b.is_ascii_hexdigit())
            && word.bytes().any(|b| b.is_ascii_digit())
    });
    // Demand an observable receipt in the actual committed reply. A promise
    // that happens to mention a path is insufficient.
    let lower = evidence.to_ascii_lowercase();
    let promise = [
        "i will",
        "i'll",
        "i can",
        "going to",
        "will run",
        "will create",
        "would",
        "plan to",
    ]
    .iter()
    .any(|phrase| lower.contains(phrase));
    let check = (lower.contains("passed") || lower.contains("exit code 0"))
        && lower.bytes().any(|b| b.is_ascii_digit());
    let artifact =
        (lower.contains("wrote ") || lower.contains("created ") || lower.contains("published "))
            && (lower.contains('/') || lower.contains("artifact"));
    evidence.len() <= 2_000
        && !promise
        && (receipt || check || artifact)
        && rows.iter().any(|r| !r.user && r.text.contains(evidence))
}

fn apply(
    app: &App,
    session: &str,
    rows: &[Row],
    before: &[TrackedIntentionRecord],
    action: Action,
) -> Result<&'static str, &'static str> {
    let root = super::root(app);
    let now = app.clock.now_ms();
    let _lock = lock_store();
    let mut records = load_tracked_records(&root, now);
    let prompts: Vec<_> = rows
        .iter()
        .filter(|r| r.user)
        .map(|r| PromptEntry {
            id: r.id.clone(),
            message_id: r.id.clone(),
            text: clip(&r.text, 16000).to_owned(),
            session: session.to_owned(),
            timestamp_ms: r.at_ms,
        })
        .collect();
    let mut request = UpsertIntentionRequest {
        actor: Some("intention-capture".into()),
        ..Default::default()
    };
    let (id, outcome) = match action {
        Action::Ignore => return Ok("ignored"),
        Action::Create { title, summary } if !prompts.is_empty() => {
            if records
                .iter()
                .filter(|r| r.owner_session == session)
                .any(|r| {
                    r.prompt_entries
                        .iter()
                        .any(|p| prompts.iter().any(|q| q.id == p.message_id))
                })
            {
                return Ok("ignored");
            }
            request.title = Some(clip(&title, 240).to_owned());
            request.summary = Some(clip(&summary, 4000).to_owned());
            request.owner_session = Some(session.into());
            request.prompt_entries = Some(prompts);
            (crate::ids::uuid(), "created")
        }
        Action::RefineMerge { id, summary } if !prompts.is_empty() => {
            request.summary = Some(clip(&summary, 4000).to_owned());
            request.prompt_entries = Some(prompts);
            (id, "updated")
        }
        Action::SetState { id, state } => {
            request.status = Some(
                match state {
                    State::InProgress => "active",
                    State::WaitingOnYou => "waiting_on_you",
                }
                .into(),
            );
            (id, "updated")
        }
        Action::VerifyDone { id, evidence } if concrete(&evidence, rows) => {
            request.status = Some("verified_done".into());
            request.append_evidence = Some(vec![IntentionEvidence {
                kind: "reply_receipt".into(),
                label: evidence,
                target: String::new(),
            }]);
            (id, "closed")
        }
        Action::Cancel { id } if !prompts.is_empty() => {
            request.status = Some("closed".into());
            (id, "closed")
        }
        Action::VerifyDone { .. } => return Ok("ignored"),
        _ => return Err("janitor_action_invalid"),
    };
    if outcome != "created"
        && !before
            .iter()
            .any(|old| old.id == id && records.iter().any(|current| current == old))
    {
        return Err("intention_changed_or_outside_chat");
    }
    apply_upsert_record(&mut records, &id, request, now).map_err(|_| "intention_update_failed")?;
    save_tracked_records(&root, &records).map_err(|_| "intention_write_failed")?;
    drop(_lock);
    app.hub
        .publish(json!({"type":"intention-updated","id":id}), now);
    Ok(outcome)
}

pub(super) async fn idle_loop(app: App) {
    let mut last_check = Instant::now();
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let Some((cfg, _)) = runtime_config(&app, "intentions", "idle") else {
            continue;
        };
        if !matches!(cfg.hook, Hook::IdleCheck | Hook::Interval)
            || last_check.elapsed().as_secs() < cfg.interval_seconds
        {
            continue;
        }
        last_check = Instant::now();
        if let Ok(ids) = flag_idle(&app, cfg.idle_threshold_seconds) {
            for id in ids {
                record(
                    &app,
                    "idle",
                    "flagged",
                    Some(0),
                    0,
                    Some("chat_and_helpers_idle"),
                );
                app.hub.publish(
                    json!({"type":"intention-updated","id":id}),
                    app.clock.now_ms(),
                );
            }
        }
    }
}

fn flag_idle(app: &App, threshold: u64) -> Result<Vec<String>, clarp_intentions::Error> {
    let now = app.clock.now_ms();
    let cutoff = now.saturating_sub(i64::try_from(threshold * 1000).unwrap_or(i64::MAX));
    let directory = app.fleet.directory();
    let root = super::root(app);
    let _lock = lock_store();
    let mut records = load_tracked_records(&root, now);
    let mut ids = Vec::new();
    for r in &records {
        if r.updated_at > cutoff
            || matches!(
                normalize_status(&r.status),
                "done"
                    | "verified_done"
                    | "closed"
                    | "possibly_dropped"
                    | "waiting_on_you"
                    | "blocked"
            )
        {
            continue;
        }
        let Some(owner) = directory.anyone(&r.owner_session) else {
            continue;
        };
        let idle = |member: &crate::fleet::Member| {
            let view = member.agent.view();
            view.status.live.is_none()
                && view.status.waiting.is_empty()
                && view.last_activity_ms <= cutoff
        };
        if idle(owner)
            && directory
                .members
                .iter()
                .filter(|member| {
                    member.record.parent_agent_id.as_ref() == Some(&owner.record.agent_id)
                        || r.worker_sessions.contains(&member.record.session)
                })
                .all(|member| idle(member))
        {
            ids.push(r.id.clone());
        }
    }
    for id in &ids {
        apply_upsert_record(
            &mut records,
            id,
            UpsertIntentionRequest {
                status: Some("possibly_dropped".into()),
                actor: Some("intention-idle".into()),
                ..Default::default()
            },
            now,
        )?;
    }
    if !ids.is_empty() {
        save_tracked_records(&root, &records)?;
    }
    Ok(ids)
}
