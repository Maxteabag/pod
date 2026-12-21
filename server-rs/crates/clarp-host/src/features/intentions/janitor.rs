//! Chat-scoped debounce and serialized application of structured janitor actions.

pub(super) mod context;
mod evidence;
pub(super) mod hygiene;
use evidence::{concrete, supporting_reply};
use std::time::{Duration, Instant};

use clarp_intentions::model::{
    IntentionEvidence, PromptEntry, TrackedIntentionRecord, UpsertIntentionRequest,
};
use clarp_intentions::ops::apply_upsert_record;
use clarp_intentions::store::{load_tracked_records, lock_store, save_tracked_records};
use clarp_intentions::text::{is_trivial_prompt, normalize_status};
use clarp_kernel::conversation::Note;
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
    #[serde(skip)]
    pub is_note: bool,
}

impl Row {
    // Keep the committed text and message ID together for both the assistant
    // transcript and the exact-quote checks that attach evidence to a record.
    pub(super) fn note(note: &Note, conversation: &str, at_ms: i64) -> Self {
        Self {
            id: note.id.clone(),
            conversation: conversation.to_owned(),
            text: note.text.clone(),
            at_ms,
            user: false,
            is_note: true,
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Action {
    Ignore,
    Create {
        title: String,
        summary: String,
        kind: Option<String>,
        answer: Option<String>,
        evidence: Option<String>,
    },
    RefineMerge {
        title: Option<String>,
        id: String,
        summary: String,
    },
    SetState {
        id: String,
        state: State,
    },
    VerifyDone {
        title: Option<String>,
        summary: Option<String>,
        id: String,
        evidence: String,
        answer: Option<String>,
    },
    AnswerQuestion {
        title: Option<String>,
        summary: Option<String>,
        id: String,
        answer: String,
        evidence: String,
    },
    Cancel {
        id: String,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum State {
    InProgress,
    WaitingOnYou,
}

pub(super) enum Capture {
    Single(Row),
    // Delivered atomically, even with zero debounce or interleaved fork traffic.
    Settled(Vec<Row>),
}

pub(super) async fn run_chat(app: App, agent: String, mut inbox: mpsc::UnboundedReceiver<Capture>) {
    while let Some(first) = inbox.recv().await {
        let Some((config, _)) = runtime_config(&app, "intentions", "capture") else {
            continue;
        };
        let mut rows = Vec::new();
        let quiet = Duration::from_secs(config.debounce_seconds);
        // Keep draining in arrival order, with no lock held while waiting for a model.
        let mut next = Some(first);
        while let Some(capture) = next {
            match capture {
                Capture::Single(row) => accept(&app, config.hook, &mut rows, row),
                Capture::Settled(turn) => {
                    for exchange in exchanges(&rows) {
                        run_batch(&app, &agent, exchange).await;
                    }
                    rows.clear();
                    // A deferred user trigger needs its reply as grounding too.
                    let hook = match config.hook {
                        Hook::OnUserMessage => Hook::OnMessageOrTurnSettled,
                        hook => hook,
                    };
                    for row in turn {
                        accept(&app, hook, &mut rows, row);
                    }
                    run_batch(&app, &agent, &rows).await;
                    rows.clear();
                    break;
                }
            }
            next = if quiet.is_zero() || rows.is_empty() {
                inbox.try_recv().ok()
            } else {
                tokio::time::timeout(quiet, inbox.recv())
                    .await
                    .ok()
                    .flatten()
            };
        }
        for exchange in exchanges(&rows) {
            run_batch(&app, &agent, exchange).await;
        }
    }
}

// Keep a fast answer with
// its prompt, but let each subsequent reply see the previous write.
fn exchanges(rows: &[Row]) -> impl Iterator<Item = &[Row]> {
    rows.split_inclusive(|row| !row.user)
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
    if row.user && !context::has_attachment(&row.text) && is_trivial_prompt(&row.text) {
        record(
            app,
            "intentions",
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

fn open_item(r: &TrackedIntentionRecord) -> serde_json::Value {
    let source = r
        .prompt_entries
        .iter()
        .map(|p| &p.text)
        .chain(&r.source_prompts)
        .find(|text| !text.trim().is_empty());
    json!({
        "id":r.id,"kind":r.kind,"title":clip(&r.title, 240),"summary":clip(&r.summary, 1200),"state":r.status,
        "source_prompt":source.map(|text| context::prompt(text, 1200)),
    })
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
            "intentions",
            "capture",
            "skipped",
            Some(0),
            0,
            Some("no_open_intentions"),
        );
        return;
    }
    let open_items = before.iter().map(open_item).collect::<Vec<_>>();
    let recent = context::recent(member, &rows[0]).await;
    let input = json!({
        "recent_context":recent,
        "context_rule":"Read only for references and transcription corrections. Never create or verify from context.",
        "messages":context::messages(&rows),
        "open_intentions":open_items,
    });
    let start = Instant::now();
    let evaluated = inference::evaluate_with_images(
        app,
        ("intentions", "capture"),
        chat,
        &config,
        &policy,
        &input,
        context::images(&rows),
    )
    .await;
    let latency = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
    match evaluated {
        Err(Failure::Skipped(reason)) => record(
            app,
            "intentions",
            "capture",
            "skipped",
            Some(0),
            latency,
            Some(reason),
        ),
        Err(Failure::Error(reason, tokens)) => record(
            app,
            "intentions",
            "capture",
            "error",
            tokens,
            latency,
            Some(reason),
        ),
        Ok((verdict, tokens)) => {
            // Recheck the configuration and identity after the network call. An owner policy
            // change or chat switch invalidates the result even when the request had been sent.
            let still_current =
                runtime_config(app, "intentions", "capture").as_ref() == Some(&(config, policy))
                    && app.fleet.directory().by_id(agent).is_some_and(|m| {
                        m.record == *chat && m.agent.view().status.moved.is_none()
                    });
            let outcome = if still_current {
                serde_json::from_value::<Verdict<Action>>(verdict)
                    .ok()
                    .map_or(Err("janitor_action_invalid"), |action| {
                        apply(app, session, &rows, &before, action.actions())
                    })
            } else {
                Err("janitor_configuration_or_chat_changed")
            };
            match outcome {
                Ok(outcome) => record(app, "intentions", "capture", outcome, tokens, latency, None),
                Err(reason) => record(
                    app,
                    "intentions",
                    "capture",
                    "error",
                    tokens,
                    latency,
                    Some(reason),
                ),
            }
        }
    }
}

pub(super) fn clip(text: &str, count: usize) -> &str {
    text.char_indices()
        .nth(count)
        .map_or(text, |(end, _)| &text[..end])
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Verdict<T> {
    Many { actions: Vec<T> },
    Single(T),
}

impl<T> Verdict<T> {
    fn actions(self) -> Vec<T> {
        match self {
            Self::Many { actions } => actions,
            Self::Single(action) => vec![action],
        }
    }
}

fn correct_subject(
    request: &mut UpsertIntentionRequest,
    title: Option<String>,
    summary: Option<String>,
) {
    let clean = |value: String, limit| {
        let text = value.trim();
        (!text.is_empty()).then(|| clip(text, limit).to_owned())
    };
    request.title = title.and_then(|t| clean(t, 240));
    request.summary = summary.and_then(|s| clean(s, 4000));
}

fn finish_task(request: &mut UpsertIntentionRequest, evidence: String) {
    request.status = Some("verified_done".into());
    request.append_evidence = Some(vec![IntentionEvidence {
        kind: "reply_receipt".into(),
        label: evidence,
        target: String::new(),
    }]);
}

fn answer_question(
    request: &mut UpsertIntentionRequest,
    rows: &[Row],
    answer: &str,
    evidence: &str,
    now: i64,
) -> bool {
    let evidence = evidence.trim();
    if answer.trim().is_empty() || evidence.is_empty() || evidence.len() > 2000 {
        return false;
    }
    let Some(reply) = supporting_reply(evidence, rows) else {
        return false;
    };
    request.kind = Some("question".into());
    request.answer = Some(answer.trim().to_owned());
    request.answered_at = Some(now);
    request.answer_message_id = Some(reply.id.clone());
    request.status = Some("verified_done".into());
    request.append_evidence = Some(vec![IntentionEvidence {
        kind: "reply_receipt".into(),
        label: evidence.to_owned(),
        target: String::new(),
    }]);
    true
}

fn apply(
    app: &App,
    session: &str,
    rows: &[Row],
    before: &[TrackedIntentionRecord],
    actions: Vec<Action>,
) -> Result<&'static str, &'static str> {
    let root = super::root(app);
    let now = app.clock.now_ms();
    let lock = lock_store();
    let mut records = clarp_intentions::store::try_load_tracked_records(&root, now)
        .map_err(|_| "intention_read_failed")?;
    // Deduplicate replays against the store at entry. Separate requests
    // in one user message may legitimately share the prompt id.
    let replay = records
        .iter()
        .filter(|r| r.owner_session == session)
        .any(|r| {
            r.prompt_entries
                .iter()
                .any(|p| rows.iter().any(|q| q.user && q.id == p.message_id))
        });
    let mut titles = std::collections::HashSet::new();
    let mut changes = Vec::new();
    for action in actions {
        if let Action::Create { title, .. } = &action
            && (replay || !titles.insert(title.trim().to_lowercase()))
        {
            continue;
        }
        if let Some(change) = apply_action(&mut records, session, rows, before, action, now)? {
            changes.push(change);
        }
    }
    let Some(&(_, outcome)) = changes.last() else {
        return Ok("ignored");
    };
    save_tracked_records(&root, &records).map_err(|_| "intention_write_failed")?;
    drop(lock);
    for (id, _) in changes {
        app.hub
            .publish(json!({"type":"intention-updated","id":id}), now);
    }
    Ok(outcome)
}

fn apply_action(
    records: &mut Vec<TrackedIntentionRecord>,
    session: &str,
    rows: &[Row],
    before: &[TrackedIntentionRecord],
    action: Action,
    now: i64,
) -> Result<Option<(String, &'static str)>, &'static str> {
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
        Action::Ignore => return Ok(None),
        Action::Create {
            title,
            summary,
            kind,
            answer,
            evidence,
        } if !prompts.is_empty() => {
            request.kind = kind;
            // A fast reply may have settled in the same debounce window as its question.
            if let Some(quote) = evidence
                && let Some(last_user) = rows.iter().rposition(|r| r.user)
            {
                let replies = &rows[last_user + 1..];
                if request.kind.as_deref() == Some("question") {
                    if let Some(answer) = answer {
                        answer_question(&mut request, replies, &answer, &quote, now);
                    }
                } else if concrete(&quote, replies) {
                    finish_task(&mut request, quote);
                }
            }
            request.title = Some(clip(&title, 240).to_owned());
            request.summary = Some(clip(&summary, 4000).to_owned());
            request.owner_session = Some(session.into());
            request.prompt_entries = Some(prompts);
            (crate::ids::uuid(), "created")
        }
        Action::RefineMerge { id, summary, title } if !prompts.is_empty() => {
            request.title = title.map(|t| clip(&t, 240).to_owned());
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
        Action::AnswerQuestion {
            title,
            summary,
            id,
            answer,
            evidence,
        } => {
            if !before.iter().any(|r| r.id == id && r.kind == "question")
                || !answer_question(&mut request, rows, &answer, &evidence, now)
            {
                return Ok(None);
            }
            correct_subject(&mut request, title, summary);
            (id, "closed")
        }
        Action::VerifyDone {
            title,
            summary,
            id,
            evidence,
            answer,
        } if let Some(question) = before.iter().find(|r| r.id == id && r.kind == "question") => {
            let value = if question.answer.trim().is_empty() {
                answer
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(&evidence)
            } else {
                &question.answer
            };
            if !answer_question(&mut request, rows, value, &evidence, now) {
                return Ok(None);
            }
            correct_subject(&mut request, title, summary);
            (id, "closed")
        }
        Action::VerifyDone {
            id,
            evidence,
            title,
            summary,
            ..
        } if concrete(&evidence, rows) => {
            finish_task(&mut request, evidence);
            correct_subject(&mut request, title, summary);
            (id, "closed")
        }
        Action::Cancel { id } if !prompts.is_empty() => {
            request.status = Some("closed".into());
            (id, "closed")
        }
        Action::VerifyDone { .. } => return Ok(None),
        _ => return Err("janitor_action_invalid"),
    };
    if outcome != "created"
        && !before
            .iter()
            .any(|old| old.id == id && records.iter().any(|current| current == old))
    {
        return Err("intention_changed_or_outside_chat");
    }
    apply_upsert_record(records, &id, request, now).map_err(|_| "intention_update_failed")?;
    Ok(Some((id, outcome)))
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
                    "intentions",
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

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn row(user: bool, text: &str) -> Row {
        Row {
            id: if user { "ask" } else { "reply" }.into(),
            conversation: "chat".into(),
            text: text.into(),
            user,
            is_note: false,
            at_ms: 1,
        }
    }

    #[test]
    fn image_candidates_come_only_from_current_user_tokens() {
        let rows = [
            row(false, "/uploads/oak/assistant.jpg"),
            row(
                true,
                "https://example.org/uploads/oak/link.jpg /uploads/oak/a.png.txt [attached image]",
            ),
            row(
                true,
                "(/uploads/oak/a.png) /uploads/oak/a.png file:///uploads/oak/b.JPG /uploads/oak/c.gif",
            ),
        ];
        assert_eq!(
            context::images(&rows),
            [
                std::path::PathBuf::from("/uploads/oak/a.png"),
                std::path::PathBuf::from("/uploads/oak/b.JPG")
            ]
        );
    }

    #[test]
    fn upload_markers_preserve_the_question_and_leave_normal_paths_alone() {
        for ext in ["jpg", "JPEG", "png", "webp", "heic", "heif", "gif"] {
            let text = format!("Why? /home/p/data/uploads/chat/u-42.{ext}");
            assert!(context::has_attachment(&text));
            assert_eq!(
                context::messages(&[row(true, &text)])[0]["text"],
                "Why? [attached image]"
            );
        }
        assert!(context::has_attachment("[attachment: photo.png]"));
        assert!(context::has_attachment("[attached image]"));
        assert_eq!(
            context::prompt("Play /uploads/clip.mp4", 60),
            "Play [attached media]"
        );
        assert!(!context::has_attachment("Change /src/icons/logo.png"));
    }

    #[test]
    fn original_prompt_and_validated_answer_repair_a_stale_subject() {
        let mut records = vec![];
        let ask = row(true, "This model picker makes no sense? /uploads/u-1.jpg");
        let create = serde_json::from_value(json!({
            "action":"create","kind":"question","title":"Chatprofil", "summary":"iOS"
        }))
        .unwrap();
        apply_action(
            &mut records,
            "a",
            std::slice::from_ref(&ask),
            &[],
            create,
            1,
        )
        .unwrap();
        records[0].status = "active".into();
        let expected = "This model picker makes no sense? [attached image]";
        assert_eq!(open_item(&records[0])["source_prompt"], expected);
        let mut legacy = records[0].clone();
        legacy.prompt_entries.clear();
        assert_eq!(open_item(&legacy)["source_prompt"], expected);
        let reply = row(false, "The pill shows the Server Terminal model.");
        for action in ["answer_question", "verify_done"] {
            let mut saved = records.clone();
            let verdict = |quote: &str| {
                serde_json::from_value(json!({
                    "action":action,"id":records[0].id,"answer":"Terminal model","evidence":quote,
                    "title":"Terminal picker","summary":"Explain the Server Terminal model pill"
                }))
                .unwrap()
            };
            let rows = std::slice::from_ref(&reply);
            apply_action(&mut saved, "a", rows, &records, verdict("invented"), 2).unwrap();
            assert_eq!(saved, records);
            apply_action(&mut saved, "a", rows, &records, verdict(&reply.text), 2).unwrap();
            assert_eq!(saved[0].status, "verified_done");
            assert_eq!(saved[0].title, "Terminal picker");
            assert_eq!(saved[0].summary, "Explain the Server Terminal model pill");
            assert_eq!(saved[0].prompt_entries[0].text, ask.text);
            assert_eq!(saved[0].answer_message_id, reply.id);
        }
    }

    #[test]
    fn receipts_include_substantive_work_and_reject_deferrals_even_when_cropped() {
        for quote in [
            "Build 3514",
            "Merged PR #487",
            "Updated the billing dashboard",
            "Deployed api-gateway",
            "Dismissed ticket 401",
            "Saved /docs/review.md",
            "Parking demand peaks during ferry arrivals. Forecast arrivals from public schedules and pilot a live availability board at the terminal.",
        ] {
            assert!(concrete(quote, &[row(false, quote)]), "{quote}");
            assert!(!concrete(quote, &[row(true, quote)]));
            assert!(!concrete(
                quote,
                &[row(false, &format!("I’ll check {quote}"))]
            ));
        }
        for text in [
            "OK",
            "Done.",
            "I will publish the report tomorrow.",
            "Build 3514 is still running.",
            "Let me check the data and get back to you with the complete report, including proposed opportunities and implementation costs.",
        ] {
            assert!(!concrete(text, &[row(false, text)]), "{text}");
        }
    }

    #[test]
    fn answer_question_checks_the_reply_and_preserves_evidence_and_chat_snapshot() {
        let mut records = vec![];
        let create = serde_json::from_value(json!({
            "action":"create","kind":"question","title":"Who updates it?", "summary":"Who?"
        }))
        .unwrap();
        apply_action(&mut records, "a", &[row(true, "Who?")], &[], create, 1).unwrap();
        assert_eq!(records[0].kind, "question");
        records[0].evidence.push(IntentionEvidence {
            kind: "note".into(),
            label: "prior".into(),
            target: String::new(),
        });
        let before = records.clone();
        let rows = [row(true, "A worker"), row(false, "A janitor updates it.")];
        let action = |quote: &str| {
            serde_json::from_value(json!({
                "action":"answer_question","id":before[0].id,"answer":"The janitor","evidence":quote
            }))
            .unwrap()
        };
        for quote in ["", "A worker", "Invented"] {
            assert_eq!(
                apply_action(&mut records, "a", &rows, &before, action(quote), 2),
                Ok(None)
            );
            assert_eq!(records, before);
        }
        let quote = "A janitor updates it.";
        assert_eq!(
            apply_action(&mut records, "a", &rows, &[], action(quote), 2),
            Ok(None)
        );
        apply_action(&mut records, "a", &rows, &before, action(quote), 2).unwrap();
        let r = &records[0];
        assert_eq!(r.answer, "The janitor");
        assert_eq!(r.status, "verified_done");
        assert_eq!(r.answered_at, Some(2));
        assert_eq!(r.answer_message_id, "reply");
        assert_eq!(r.evidence.len(), 2);
        assert_eq!(r.evidence[1].label, quote);
        assert!(!open(r, "a"));
        assert!(apply_action(&mut records, "a", &rows, &before, action(quote), 3).is_err());

        for kind in ["question", "task"] {
            let mut saved = before.clone();
            saved[0].kind = kind.into();
            let old = saved.clone();
            let verify = serde_json::from_value(
                json!({"action":"verify_done","id":old[0].id,"evidence":quote}),
            )
            .unwrap();
            apply_action(&mut saved, "a", &rows, &old, verify, 4).unwrap();
            if kind == "question" {
                assert_eq!(saved[0].answer, quote);
                assert_eq!(saved[0].answered_at, Some(4));
            } else {
                assert_eq!(old, saved);
                apply_action(&mut saved, "a", &rows, &old, action(quote), 4).unwrap();
                assert_eq!(old, saved);
            }
        }
    }

    #[test]
    fn tell_user_can_verify_a_task_only_with_a_quoted_receipt() {
        let note = Note {
            id: "note-agent-tell-123".into(),
            turn: 7,
            text: "Finished. 12 tests passed.".into(),
            trace_id: None,
        };
        let rows = [Row::note(&note, "chat", 2)];
        let mut records = vec![];
        let create = serde_json::from_value(json!({
            "action":"create","kind":"task","title":"Run tests","summary":"Test the build"
        }))
        .unwrap();
        apply_action(&mut records, "a", &[row(true, "Run tests")], &[], create, 1).unwrap();
        let before = records.clone();
        let verify = |quote: &str| Action::VerifyDone {
            title: None,
            summary: None,
            id: before[0].id.clone(),
            evidence: quote.to_owned(),
            answer: None,
        };
        for quote in ["Finished.", "13 tests passed."] {
            assert_eq!(
                apply_action(&mut records, "a", &rows, &before, verify(quote), 3),
                Ok(None)
            );
            assert_eq!(records, before);
        }
        let quote = "12 tests passed.";
        apply_action(&mut records, "a", &rows, &before, verify(quote), 3).unwrap();
        assert_eq!(records[0].status, "verified_done");
        assert_eq!(records[0].evidence[0].label, quote);
    }

    #[test]
    fn literary_answers_are_verified_separately_even_in_one_debounce_window() {
        let mut records = vec![];
        let asks = [
            row(true, "What happens on page 30?"),
            Row {
                id: "ask2".into(),
                ..row(true, "And the stories?")
            },
        ];
        let replies = [
            row(false, "Lucas returns to the house."),
            Row {
                id: "reply2".into(),
                ..row(false, "He tells them in fragments.")
            },
        ];
        for ask in &asks {
            let create = serde_json::from_value(json!({
                "action":"create","kind":"question","title":ask.text,"summary":ask.text
            }))
            .unwrap();
            apply_action(&mut records, "a", std::slice::from_ref(ask), &[], create, 1).unwrap();
        }
        let batches = exchanges(&replies).collect::<Vec<_>>();
        assert_eq!(batches.len(), 2);
        for ((ask, reply), batch) in asks.iter().zip(&replies).zip(batches) {
            let before = records.clone();
            let id = before
                .iter()
                .find(|r| r.title == ask.text)
                .unwrap()
                .id
                .clone();
            let verify = Action::VerifyDone {
                title: None,
                summary: None,
                id: id.clone(),
                evidence: reply.text.clone(),
                answer: None,
            };
            apply_action(&mut records, "a", batch, &before, verify, 2).unwrap();
            let saved = records.iter().find(|r| r.id == id).unwrap();
            assert_eq!(saved.status, "verified_done");
            assert_eq!(saved.answer, reply.text);
            assert_eq!(saved.answer_message_id, reply.id);
        }
    }

    #[test]
    fn same_batch_answer_must_follow_question() {
        let ask = row(true, "Is it live?");
        let reply = row(false, "Yes, it is live.");
        for (rows, expected) in [
            ([ask.clone(), reply.clone()], "verified_done"),
            ([reply, ask], "captured"),
        ] {
            let mut records = vec![];
            let create = serde_json::from_value(json!({
                "action":"create","kind":"question","title":"Is it live?", "summary":"Status",
                "answer":"Yes","evidence":"it is live."
            }))
            .unwrap();
            apply_action(&mut records, "a", &rows, &[], create, 2).unwrap();
            assert_eq!(records[0].status, expected);
        }
    }
}
