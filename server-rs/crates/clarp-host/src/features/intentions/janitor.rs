//! Chat-scoped debounce and trigger dispatch for the real Pod-Agent Intentions Janitor,
//! plus the zero-token idle check that wakes the hygiene sweep when open intentions go quiet.

pub(super) mod agent;
mod context;
pub(super) mod hygiene;

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use clarp_intentions::model::TrackedIntentionRecord;
use clarp_intentions::store::{load_tracked_records, lock_store};
use clarp_intentions::text::normalize_status;
use clarp_kernel::conversation::Note;
use clarp_protocol::module_policy::Hook;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::edge::App;
use crate::features::package_control::{record, runtime_config};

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

pub(super) async fn run_chat(app: App, agent_id: String, mut inbox: mpsc::UnboundedReceiver<Row>) {
    while let Some(first) = inbox.recv().await {
        let Some((config, _)) = runtime_config(&app, "intentions", "capture") else {
            continue;
        };
        let mut rows = Vec::new();
        let quiet = Duration::from_secs(config.debounce_seconds);
        accept(config.hook, &mut rows, first);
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
            accept(config.hook, &mut rows, row);
        }
        if !rows.is_empty() {
            run_batch(&app, &agent_id, &rows).await;
        }
    }
}

fn accept(hook: Hook, rows: &mut Vec<Row>, row: Row) {
    let matches_hook = match hook {
        Hook::OnUserMessage => row.user,
        Hook::OnTurnFinished => !row.user,
        Hook::OnMessageOrTurnSettled => true,
        _ => false,
    };
    if matches_hook && !row.text.trim().is_empty() {
        rows.push(row);
    }
}

pub(super) fn open(rec: &TrackedIntentionRecord, session: &str) -> bool {
    rec.owner_session == session
        && !matches!(
            normalize_status(&rec.status),
            "closed" | "done" | "verified_done"
        )
}

fn open_item(r: &TrackedIntentionRecord) -> Value {
    let source = r
        .prompt_entries
        .iter()
        .map(|p| &p.text)
        .chain(&r.source_prompts)
        .find(|text| !text.trim().is_empty());
    json!({
        "id": r.id,
        "kind": r.kind,
        "title": shown(&r.title, 240),
        "summary": shown(&r.summary, 4000),
        "state": r.status,
        "source_prompt": source.map(|text| context::prompt(text, 4000)),
    })
}

async fn run_batch(app: &App, agent_id: &str, rows: &[Row]) {
    let Some((config, _)) = runtime_config(app, "intentions", "capture") else {
        return;
    };
    let member = {
        let directory = app.fleet.directory();
        directory.anyone(agent_id).cloned()
    };
    let Some(member) = member else {
        return;
    };
    let chat = &member.record;
    if chat.deleted_at_ms.is_some()
        || chat.archived_at_ms.is_some()
        || chat.is_janitor
        || chat.is_oracle_internal
        || chat.kept_apart()
        || member.agent.view().status.moved.is_some()
    {
        return;
    }
    let rows: Vec<Row> = rows
        .iter()
        .filter(|r| r.conversation == chat.conversation_id)
        .cloned()
        .collect();
    if rows.is_empty() {
        return;
    }
    let session = &chat.session;
    let root = super::root(app);
    let before: Vec<TrackedIntentionRecord> = {
        let _lock = lock_store();
        load_tracked_records(&root, app.clock.now_ms())
            .into_iter()
            .filter(|r| open(r, session))
            .collect()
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

    let open_items: Vec<Value> = before.iter().map(open_item).collect();
    let attachments: Vec<String> = context::images(&rows)
        .into_iter()
        .map(|p| p.display().to_string())
        .collect();
    let payload = json!({
        "chat": {
            "session": chat.session,
            "name": chat.persona,
            "cwd": chat.cwd,
            "conversation_id": chat.conversation_id,
        },
        "new_messages": context::messages(&rows),
        "attachments": attachments,
        "open_intentions": open_items,
    });
    let prompt = trigger_prompt(
        &config.prompt,
        include_str!("capture-trigger.txt"),
        &[("{session}", &chat.session)],
        &payload,
    );

    let receipt = agent::run_trigger(app, "capture", prompt, &config.model).await;
    record(
        app,
        "intentions",
        "capture",
        receipt.outcome,
        receipt.tokens,
        receipt.latency_ms,
        receipt.reason.as_deref(),
    );
}

/// What a janitor is sent: its instructions, then the trigger's own text with its names and
/// the payload filled in. The evals in `evals/janitors` send the same files.
pub(super) fn trigger_prompt(
    instructions: &str,
    trigger: &str,
    names: &[(&str, &str)],
    payload: &Value,
) -> String {
    let payload = serde_json::to_string_pretty(payload).unwrap_or_default();
    // Only the text around the payload is filled in: what a chat says is never a blank.
    let around: Vec<String> = trigger
        .trim_end()
        .split("{payload}")
        .map(|part| {
            names.iter().fold(part.to_owned(), |text, (blank, name)| {
                text.replace(blank, name)
            })
        })
        .collect();
    format!("{instructions}\n\n{}", around.join(&payload))
}

pub(super) fn clip(text: &str, count: usize) -> &str {
    text.char_indices()
        .nth(count)
        .map_or(text, |(end, _)| &text[..end])
}

/// The same for a model to read, which is told how much of it is not there.
pub(super) fn shown(text: &str, count: usize) -> Cow<'_, str> {
    let kept = clip(text, count);
    match text[kept.len()..].chars().count() {
        0 => Cow::Borrowed(text),
        left => Cow::Owned(format!("{kept}… [{left} more characters not shown]")),
    }
}

/// The end of a text for a model to read, which is told how much went before it.
pub(super) fn shown_end(text: &str, count: usize) -> Cow<'_, str> {
    let Some(left) = text.chars().count().checked_sub(count).filter(|&n| n > 0) else {
        return Cow::Borrowed(text);
    };
    let kept = &text[clip(text, left).len()..];
    Cow::Owned(format!("[{left} earlier characters not shown] …{kept}"))
}

/// Wakes the hygiene sweep when nobody works on an open intention any more. That it is quiet says
/// nothing of whether it was dropped: that is the janitor's to find out.
pub(super) async fn idle_loop(app: App, hygiene: Arc<hygiene::Worker>) {
    let mut last_check = Instant::now();
    let mut told = HashMap::new();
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
        if !newly_quiet(&mut told, quiet_now(&app, cfg.idle_threshold_seconds)) {
            continue;
        }
        let sweeps = runtime_config(&app, "intentions", "hygiene")
            .is_some_and(|(hygiene, _)| !matches!(hygiene.hook, Hook::Manual));
        let (outcome, reason) = if sweeps {
            let (worker, app) = (hygiene.clone(), app.clone());
            tokio::spawn(async move { worker.trigger(&app, "idle").await });
            ("completed", "woke_hygiene")
        } else {
            ("skipped", "hygiene_off")
        };
        let reason = Some(reason);
        record(&app, "intentions", "idle", outcome, Some(0), 0, reason);
    }
}

/// The open intentions nobody has worked on for `threshold` seconds, each with when somebody last
/// did.
fn quiet_now(app: &App, threshold: u64) -> HashMap<String, i64> {
    let now = app.clock.now_ms();
    let cutoff = now.saturating_sub(i64::try_from(threshold * 1000).unwrap_or(i64::MAX));
    let directory = app.fleet.directory();
    let records = {
        let _lock = lock_store();
        load_tracked_records(&super::root(app), now)
    };
    let still_open = records.iter().filter(|r| open(r, &r.owner_session));
    still_open
        .filter(|r| r.updated_at <= cutoff)
        .filter_map(|r| {
            let work = hygiene::Work::on(r, &directory)?;
            (!work.now && work.last_ms <= cutoff).then(|| (r.id.clone(), work.last_ms))
        })
        .collect()
}

/// Whether one of these has gone quiet since the last time. An intention is told of once for each
/// time the work on it stops; what the janitor writes on it is no work.
fn newly_quiet(told: &mut HashMap<String, i64>, quiet: HashMap<String, i64>) -> bool {
    let newly = quiet.iter().any(|(id, since)| told.get(id) != Some(since));
    *told = quiet;
    newly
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
    fn a_text_that_is_cut_for_the_model_says_so() {
        assert_eq!(shown("blåbær", 6), "blåbær");
        assert_eq!(shown("blåbær", 3), "blå… [3 more characters not shown]");
        assert_eq!(shown_end("blåbær", 6), "blåbær");
        assert_eq!(
            shown_end("blåbær", 3),
            "[3 earlier characters not shown] …bær"
        );
    }

    #[test]
    fn a_trigger_is_filled_in_around_its_payload_and_never_inside_it() {
        let said = json!({"text": "{session} {source} {payload}"});
        let names = [("{session}", "oak"), ("{source}", "oak"), ("{cwd}", "/oak")];
        for trigger in [
            include_str!("capture-trigger.txt"),
            include_str!("hygiene-trigger.txt"),
            include_str!("decision-catcher-trigger.txt"),
        ] {
            let prompt = trigger_prompt("Keep the list.", trigger, &names, &said);
            assert!(prompt.starts_with("Keep the list.\n\n---\nTrigger: "));
            let (before, rest) = prompt.split_once("```json\n").unwrap();
            let (payload, after) = rest.split_once("\n```\n").unwrap();
            assert_eq!(serde_json::from_str::<Value>(payload).unwrap(), said);
            assert!(before.contains("oak"));
            assert!(!before.contains('{') && !after.contains('{'), "{prompt}");
        }
    }

    #[test]
    fn an_intention_is_told_of_once_each_time_the_work_on_it_stops() {
        let mut told = HashMap::new();
        let mut newly = |quiet: &[(&str, i64)]| {
            let quiet = quiet.iter().map(|(id, since)| ((*id).to_owned(), *since));
            newly_quiet(&mut told, quiet.collect())
        };
        assert!(newly(&[("int-1", 5)]));
        assert!(!newly(&[("int-1", 5)]));
        assert!(newly(&[("int-1", 5), ("int-2", 7)]));
        assert!(!newly(&[("int-2", 7)]), "one is closed");
        assert!(!newly(&[]), "its owner works");
        assert!(newly(&[("int-2", 9)]));
    }

    #[test]
    fn upload_candidates_come_only_from_current_user_tokens_regardless_of_suffix() {
        let rows = [
            row(false, "/uploads/oak/assistant.jpg"),
            row(
                true,
                "https://example.org/uploads/oak/link.jpg /src/icons/logo.png",
            ),
            row(
                true,
                "(/uploads/oak/a) /uploads/oak/a file:///uploads/oak/b.data",
            ),
        ];
        assert_eq!(
            context::images(&rows),
            [
                std::path::PathBuf::from("/uploads/oak/a"),
                std::path::PathBuf::from("/uploads/oak/b.data"),
            ]
        );
        assert_eq!(
            context::prompt("Why? /home/p/data/uploads/oak/a", 80),
            "Why? [attachment]"
        );
        assert_eq!(
            context::prompt("Change /src/icons/logo.png", 80),
            "Change /src/icons/logo.png"
        );
    }
}
