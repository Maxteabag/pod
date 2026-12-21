//! Periodic and owner-requested sweeps share one worker. Persist only a digest
//! of the committed chat window and open records, never a second transcript.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::{
    Extension, Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::post,
};
use clarp_intentions::{
    model::MergeIntentionsRequest, ops::apply_merge_records, store::try_load_tracked_records,
};
use rusqlite::OptionalExtension;
use sha2::{Digest, Sha256};

use super::super::{
    inference::{self, Failure},
    root,
};
use super::{Row, Verdict, answer_question, clip, concrete, context, finish_task, open};
use crate::edge::App;
use crate::edge::{ApiError, Principal};
use crate::features::package_control::{db, owner};
use crate::features::package_control::{record, runtime_config};
use crate::fleet::Member;
use clarp_intentions::{
    model::{TrackedIntentionRecord, UpsertIntentionRequest},
    ops::apply_upsert_record,
    store::{lock_store, save_tracked_records},
    text::{is_trivial_prompt, normalize_status},
};
use clarp_protocol::module_policy::Hook;
use serde::Deserialize;
use serde_json::json;
use std::time::{Duration, Instant};

const ID: &str = "hygiene";
type Item = TrackedIntentionRecord;

#[derive(Default)]
pub(in crate::features::intentions) struct Worker(tokio::sync::Mutex<()>);

impl Worker {
    pub(in crate::features::intentions) fn routes(self: &Arc<Self>) -> Router<App> {
        let worker = self.clone();
        Router::new().route(
            "/modules/intentions/janitors/hygiene/run",
            post(
                move |State(app): State<App>,
                      Extension(by): Extension<Principal>,
                      headers: HeaderMap| async move {
                    owner(&app, by, &headers)?;
                    if runtime_config(&app, "intentions", ID).is_none() {
                        return Err(ApiError::new(StatusCode::CONFLICT, "Hygiene disabled"));
                    }
                    tokio::spawn(async move { worker.run(&app).await });
                    Ok((StatusCode::ACCEPTED, Json(json!({"accepted":true}))))
                },
            ),
        )
    }

    pub(in crate::features::intentions) async fn periodic(self: Arc<Self>, app: App) {
        let mut last = Instant::now();
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            if let Some((cfg, _)) = runtime_config(&app, "intentions", ID)
                && matches!(cfg.hook, Hook::Interval)
                && last.elapsed().as_secs() >= cfg.interval_seconds
            {
                self.run(&app).await;
                last = Instant::now();
            }
        }
    }

    async fn run(&self, app: &App) {
        let _guard = self.0.lock().await;
        let mut chats = BTreeMap::<String, Vec<Item>>::new();
        {
            let _lock = lock_store();
            let Ok(records) = try_load_tracked_records(&root(app), app.clock.now_ms()) else {
                record(
                    app,
                    "intentions",
                    ID,
                    "error",
                    Some(0),
                    0,
                    Some("intention_read_failed"),
                );
                return;
            };
            for r in records {
                if open(&r, &r.owner_session) && !r.owner_session.is_empty() {
                    chats.entry(r.owner_session.clone()).or_default().push(r);
                }
            }
        }
        let mut evaluated = false;
        for (session, items) in chats {
            let Some(member) = app.fleet.directory().by_session(&session).cloned() else {
                continue;
            };
            if !eligible(&member) {
                continue;
            }
            let start = Instant::now();
            let result = audit(app, &member, &items).await;
            let latency = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
            let (outcome, tokens, reason) = match result {
                Ok(None) => continue,
                Ok(Some((outcome, tokens))) => (outcome, tokens, None),
                Err(Failure::Skipped(reason)) => ("skipped", Some(0), Some(reason)),
                Err(Failure::Error(reason, tokens)) => ("error", tokens, Some(reason)),
            };
            evaluated = true;
            record(app, "intentions", ID, outcome, tokens, latency, reason);
        }
        if !evaluated {
            record(
                app,
                "intentions",
                ID,
                "skipped",
                Some(0),
                0,
                Some("unchanged"),
            );
        }
    }
}

fn eligible(member: &Member) -> bool {
    let chat = &member.record;
    chat.deleted_at_ms.is_none()
        && chat.archived_at_ms.is_none()
        && !chat.is_janitor
        && !chat.is_oracle_internal
        && !chat.bound()
        && member.agent.view().status.moved.is_none()
}

async fn history(member: &Member) -> Result<Vec<Row>, Failure> {
    let page = member
        .agent
        .tail_without_waking(128, context::VISIBLE)
        .await
        .ok_or(Failure::Skipped("history_unavailable"))?;
    Ok(context::committed(
        &page.entries,
        &member.record.conversation_id,
        24,
        3000,
    ))
}

fn digest(rows: &[Row], items: &[Item]) -> String {
    let mut hash = Sha256::new();
    hash.update(json!([rows, items]).to_string());
    format!("{:x}", hash.finalize())
}

fn checkpoint(app: &App, agent: &str, stamp: &str, save: bool) -> rusqlite::Result<bool> {
    let conn = db(&app.config.data_dir)?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS intention_audits(agent TEXT PRIMARY KEY, stamp TEXT NOT NULL)",
    )?;
    if save {
        conn.execute(
            "INSERT OR REPLACE INTO intention_audits VALUES (?1,?2)",
            [agent, stamp],
        )?;
        Ok(true)
    } else {
        Ok(conn
            .query_row(
                "SELECT stamp FROM intention_audits WHERE agent=?1",
                [agent],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .as_deref()
            == Some(stamp))
    }
}

async fn audit(
    app: &App,
    member: &Member,
    items: &[Item],
) -> Result<Option<(&'static str, Option<u64>)>, Failure> {
    let chat = &member.record;
    let Some((cfg, policy)) = runtime_config(app, "intentions", ID) else {
        return Ok(None);
    };
    let rows = history(member).await?;
    let stamp = digest(&rows, items);
    if checkpoint(app, &chat.agent_id, &stamp, false)
        .map_err(|_| Failure::Error("checkpoint_read_failed", Some(0)))?
    {
        return Ok(None);
    }
    let input = json!({
        "messages":context::messages(&rows),
        "open_intentions":items.iter().map(|i|json!({
            "id":i.id,"kind":i.kind,"title":clip(&i.title,240),"summary":clip(&i.summary,1200),
            "state":i.status,"prompts":i.prompt_entries.iter().rev().take(3).map(|p|clip(&p.text,800)).collect::<Vec<_>>()
        })).collect::<Vec<_>>()
    });
    let (value, tokens) =
        inference::evaluate(app, ("intentions", ID), chat, &cfg, &policy, &input).await?;
    let verdict: Verdict<Audit> = serde_json::from_value(value)
        .map_err(|_| Failure::Error("janitor_action_invalid", tokens))?;
    if digest(&history(member).await?, items) != stamp
        || runtime_config(app, "intentions", ID) != Some((cfg, policy))
        || !app
            .fleet
            .directory()
            .by_id(&chat.agent_id)
            .is_some_and(|m| eligible(m) && m.record == *chat)
    {
        return Err(Failure::Error("audit_snapshot_changed", tokens));
    }
    let (changed, after) = commit(app, &chat.session, items, &rows, verdict.actions())
        .map_err(|e| Failure::Error(e, tokens))?;
    checkpoint(app, &chat.agent_id, &digest(&rows, &after), true)
        .map_err(|_| Failure::Error("checkpoint_write_failed", tokens))?;
    Ok(Some((if changed { "updated" } else { "kept" }, tokens)))
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Audit {
    Keep,
    Clarify {
        id: String,
        title: Option<String>,
        summary: Option<String>,
    },
    Merge {
        #[serde(alias = "id")]
        source_id: String,
        #[serde(alias = "into_id")]
        target_id: String,
    },
    Dismiss {
        id: String,
        reason: String,
    },
    AnswerQuestion {
        id: String,
        answer: String,
        evidence: String,
    },
    VerifyDone {
        id: String,
        answer: Option<String>,
        evidence: String,
    },
}

fn commit(
    app: &App,
    session: &str,
    before: &[Item],
    rows: &[Row],
    actions: Vec<Audit>,
) -> Result<(bool, Vec<Item>), &'static str> {
    let root = root(app);
    let now = app.clock.now_ms();
    let lock = lock_store();
    let mut records = try_load_tracked_records(&root, now).map_err(|_| "intention_read_failed")?;
    let snapshot = |records: &[Item]| {
        records
            .iter()
            .filter(|r| open(r, session))
            .cloned()
            .collect::<Vec<_>>()
    };
    if snapshot(&records) != before {
        return Err("intention_changed_or_outside_chat");
    }
    let mut ids = BTreeSet::new();
    for action in actions {
        change(&mut records, session, rows, action, now, &mut ids)?;
    }
    if !ids.is_empty() {
        save_tracked_records(&root, &records).map_err(|_| "intention_write_failed")?;
    }
    drop(lock);
    for id in &ids {
        app.hub
            .publish(json!({"type":"intention-updated","id":id}), now);
    }
    Ok((!ids.is_empty(), snapshot(&records)))
}

fn change(
    records: &mut Vec<Item>,
    session: &str,
    rows: &[Row],
    action: Audit,
    now: i64,
    ids: &mut BTreeSet<String>,
) -> Result<(), &'static str> {
    let find = |id: &str| {
        records
            .iter()
            .find(|r| r.id.eq_ignore_ascii_case(id))
            .filter(|r| r.id == id && open(r, session))
    };
    let mut req = UpsertIntentionRequest {
        actor: Some("intention-hygiene".into()),
        ..Default::default()
    };
    let id = match action {
        Audit::Keep => return Ok(()),
        Audit::Merge {
            source_id,
            target_id,
        } => {
            let (Some(source), Some(target)) = (find(&source_id), find(&target_id)) else {
                return Ok(());
            };
            if source_id == target_id || source.kind != target.kind || !duplicates(source, target) {
                return Ok(());
            }
            ids.extend([source_id.clone(), target_id.clone()]);
            apply_merge_records(
                records,
                &MergeIntentionsRequest {
                    source_id,
                    target_id,
                    actor: req.actor,
                    note: None,
                },
                now,
            )
            .map_err(|_| "merge_failed")?;
            return Ok(());
        }
        Audit::Clarify { id, title, summary } => {
            let Some(item) = find(&id) else { return Ok(()) };
            let grounded = format!(
                "{} {} {} {}",
                item.title,
                item.summary,
                item.source_prompts.join(" "),
                rows.iter()
                    .map(|r| r.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            )
            .to_lowercase();
            let supported = |s: &String| {
                !s.to_lowercase().contains("referenced item")
                    && s.split_whitespace()
                        .any(|w| w.len() > 3 && grounded.contains(&w.to_lowercase()))
            };
            req.title = title.filter(supported).map(|t| clip(&t, 240).to_owned());
            req.summary = summary.filter(supported).map(|t| clip(&t, 4000).to_owned());
            if req.title.is_none() && req.summary.is_none() {
                return Ok(());
            }
            id
        }
        Audit::Dismiss { id, reason } => {
            let Some(item) = find(&id) else { return Ok(()) };
            if reason.trim().is_empty() || !disposable(item) {
                return Ok(());
            }
            req.status = Some("closed".into());
            req.note = Some(clip(reason.trim(), 300).to_owned());
            id
        }
        Audit::AnswerQuestion {
            id,
            answer,
            evidence,
        } => {
            let Some(item) = find(&id) else { return Ok(()) };
            if item.kind != "question"
                || !answer_question(&mut req, following(rows, item), &answer, &evidence, now)
            {
                return Ok(());
            }
            id
        }
        Audit::VerifyDone {
            id,
            answer,
            evidence,
        } => {
            let Some(item) = find(&id) else { return Ok(()) };
            let replies = following(rows, item);
            if item.kind == "question" {
                let value = answer
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(&evidence);
                if !answer_question(&mut req, replies, value, &evidence, now) {
                    return Ok(());
                }
            } else if concrete(&evidence, replies) {
                finish_task(&mut req, evidence)
            } else {
                return Ok(());
            }
            id
        }
    };
    apply_upsert_record(records, &id, req, now).map_err(|_| "intention_update_failed")?;
    ids.insert(id);
    Ok(())
}

fn following<'a>(rows: &'a [Row], item: &Item) -> &'a [Row] {
    let Some(p) = item.prompt_entries.iter().max_by_key(|p| p.timestamp_ms) else {
        return rows;
    };
    if let Some(index) = rows.iter().rposition(|r| {
        r.user
            && (r.id == p.message_id
                || r.id == clarp_kernel::conversation::Message::filed(&p.message_id).0)
    }) {
        return &rows[index + 1..];
    }
    // Timestamps can move backwards across clock changes. Never include
    // any reply from before the request when the anchor has scrolled off.
    let start = rows
        .iter()
        .rposition(|r| r.at_ms <= p.timestamp_ms)
        .map_or(0, |n| n + 1);
    &rows[start..]
}

fn duplicates(a: &Item, b: &Item) -> bool {
    // Distinct tasks can share the exact same multi-request prompt.
    if !a.linked_plan_id.is_empty()
        && !b.linked_plan_id.is_empty()
        && a.linked_plan_id != b.linked_plan_id
    {
        return false;
    }
    let words = |title: &str| {
        title
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(str::to_lowercase)
            .collect::<BTreeSet<_>>()
    };
    let left = words(&a.title);
    let right = words(&b.title);
    !left.is_empty()
        && (left == right
            || (a.source_prompts == b.source_prompts
                && !a.source_prompts.is_empty()
                && left.intersection(&right).count() >= 3
                && left.symmetric_difference(&right).count() <= 1))
}

fn disposable(item: &Item) -> bool {
    if !matches!(
        normalize_status(&item.status),
        "captured" | "possibly_dropped"
    ) || !item.linked_plan_id.is_empty()
        || !item.worker_sessions.is_empty()
        || !item.evidence.is_empty()
    {
        return false;
    }
    let chatter = |text: &str| {
        let s = text.trim().to_lowercase();
        is_trivial_prompt(text)
            || s.starts_with("i think ")
                && !s.contains("you ")
                && !s.contains("please ")
                && (s.contains("idk") || s.ends_with('?'))
            || s.starts_with("well, either ") && s.ends_with("or not")
            || matches!(
                s.trim_end_matches('.'),
                "say the requested phrase" | "explain in plain english"
            )
    };
    if item.prompt_entries.is_empty() {
        chatter(&item.title)
    } else {
        item.prompt_entries.iter().all(|p| chatter(&p.text))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn item(id: &str, session: &str) -> Item {
        Item {
            id: id.into(),
            owner_session: session.into(),
            title: "Publish the budget".into(),
            status: "captured".into(),
            ..Default::default()
        }
    }

    #[test]
    fn merge_preserves_open_survivor_and_never_crosses_chats_or_reopens_records() {
        let mut records = vec![
            item("a", "oak"),
            item("b", "oak"),
            item("c", "elm"),
            item("d", "oak"),
        ];
        records[3].status = "verified_done".into();
        let original = records.clone();
        let mut ids = BTreeSet::new();
        for (source, target) in [("a", "c"), ("c", "a"), ("a", "d"), ("d", "a"), ("a", "a")] {
            change(
                &mut records,
                "oak",
                &[],
                Audit::Merge {
                    source_id: source.into(),
                    target_id: target.into(),
                },
                2,
                &mut ids,
            )
            .unwrap();
        }
        assert_eq!(records, original);
        change(
            &mut records,
            "oak",
            &[],
            Audit::Merge {
                source_id: "a".into(),
                target_id: "b".into(),
            },
            2,
            &mut ids,
        )
        .unwrap();
        assert_eq!(records[0].status, "closed");
        assert_eq!(records[0].superseded_by.as_deref(), Some("b"));
        assert_eq!(records[1].status, "captured");
        assert_eq!(ids.len(), 2);
        assert_eq!(records[2..], original[2..]);
    }

    #[test]
    fn an_older_answer_is_not_evidence_for_a_new_prompt() {
        let mut task = item("a", "oak");
        task.prompt_entries
            .push(clarp_intentions::model::PromptEntry {
                id: "p".into(),
                message_id: "ask".into(),
                session: "oak".into(),
                timestamp_ms: 1,
                text: "Build again".into(),
            });
        let mut records = vec![task.clone()];
        let rows = ["old", "ask", "new"].map(|id| Row {
            id: id.into(),
            text: if id == "old" {
                "Build 123"
            } else {
                "Build again"
            }
            .into(),
            is_note: false,
            user: id == "ask",
            at_ms: 1,
            conversation: "c".into(),
        });
        let mut ids = BTreeSet::new();
        change(
            &mut records,
            "oak",
            &rows,
            Audit::VerifyDone {
                id: "a".into(),
                answer: None,
                evidence: "Build 123".into(),
            },
            2,
            &mut ids,
        )
        .unwrap();
        assert!(ids.is_empty());
        assert_eq!(records[0], task);
    }
}
