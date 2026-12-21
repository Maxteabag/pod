//! The journal is the live mirror's source of truth. Project only this agent's
//! owner-visible history, independently of the worker's provider context.
use crate::{agent::Unavailable, fleet::Member};
use clarp_actor::conversation::{Page, Which};
use clarp_kernel::conversation::{Entry, ToolCall, ToolStatus};
use serde_json::{Value, json};

fn clip(text: &str, n: usize) -> String {
    text.chars().take(n).collect()
}

fn milestone(tool: &ToolCall) -> Value {
    let what = clarp_kernel::tools::summarize(&tool.name, &tool.input);
    // Never relay raw shell commands, credentials or complete output.
    let result = tool
        .output
        .as_deref()
        .unwrap_or_default()
        .lines()
        .rev()
        .find(|line| {
            line.starts_with("test result:")
                || line.starts_with("error[E")
                || line.starts_with("FAILED ")
                || line.starts_with("Error: ")
        });
    json!({"at":tool.ended_at_ms.unwrap_or(tool.started_at_ms),
        "tool":clip(&tool.name,48),"action":clip(&what.action,48),
        "file":clip(&what.file_path,160),"status":tool.status,
        "result":result.map(|s|clip(s,180))})
}

fn history(page: &Page, active: Option<u64>) -> Value {
    let mut messages = Vec::new();
    let mut milestones = Vec::new();
    let mut error = None;
    for row in &page.entries {
        if row.coordination.is_some() || row.live {
            continue;
        }
        let line = match &row.entry {
            Entry::Message(m) if m.origin.is_user_send() => Some(("user", &m.text)),
            // Checkout citations stay on this Host even in follow-up prompts.
            Entry::Note(n)
                if !n.id.starts_with("casual-reply-")
                    && !clarp_actor::casual_brief::is_interface_baseline(&n.text) =>
            {
                Some(("assistant", &n.text))
            }
            Entry::Reply(r) if r.origin.is_user_send() && row.session_rows.is_some() => {
                Some(("assistant", &r.text))
            }
            _ => None,
        };
        if let Some((role, text)) = line {
            messages.push((role, text));
        }
        let standalone = match &row.entry {
            Entry::Tool(t) => Some(t),
            _ => None,
        };
        for tool in row
            .tools
            .iter()
            .chain(standalone)
            .filter(|t| t.origin.is_user_send())
        {
            let mut delta = milestone(tool);
            delta["current"] = (active == Some(tool.turn)).into();
            if tool.status == ToolStatus::Error {
                error = Some(delta.clone());
            }
            milestones.push(delta);
        }
    }
    let split = messages.len().saturating_sub(14);
    let recent: Vec<_> = messages[split..]
        .iter()
        .map(|(role, s)| json!([role, clip(s, 480)]))
        .collect();
    // Retain short older user facts even after the worker summarizes its history.
    let episodes: Vec<_> = messages[..split]
        .iter()
        .rev()
        .filter(|(role, _)| *role == "user")
        .take(80)
        .map(|(_, s)| clarp_kernel::chat_view::excerpt(s, 120))
        .collect();
    let latest = milestones.len().saturating_sub(10);
    json!({"recent":recent,"older_user_words_newest_first":episodes,
        "milestones":&milestones[latest..],"last_error":error})
}

// Keep owner amendments anchored to the active assignment. A queued
// instruction is evidence of a request, not proof of execution.
fn amendments(page: &Page, id: &str, turn: u64) -> Vec<String> {
    page.entries
        .iter()
        .skip_while(|r| r.entry.id() != id)
        .skip(1)
        .filter_map(|row| {
            let Entry::Message(m) = &row.entry else {
                return None;
            };
            if row.coordination.is_some()
                || !m.origin.is_user()
                || m.sender.is_some()
                || !(row.live || row.read_into.as_ref().is_some_and(|link| link.turn == turn))
                || !super::topics::constraint(&m.text)
            {
                return None;
            }
            Some(m.text.trim().to_owned())
        })
        .collect()
}

pub(super) async fn snapshot(member: &Member) -> Result<Value, Unavailable> {
    let page = member
        .agent
        .tail(256, Which::chat(false).hide_coordination().by_send())
        .await?;
    let active = member.agent.view().status.live.as_ref().map(|l| l.turn.0);
    let mut mirror = history(&page, active);
    // Pending and executed words must come from one snapshot. A
    // separate queue read can lose or duplicate a request at handoff.
    mirror["pending_user_words"] = Value::Array(
        page.entries
            .iter()
            .filter_map(|row| match &row.entry {
                Entry::Message(m)
                    if row.live
                        && row.coordination.is_none()
                        && m.origin.is_user()
                        && m.sender.is_none() =>
                {
                    Some(Value::String(clip(&m.text, 240)))
                }
                _ => None,
            })
            .collect(),
    );
    let view = member.agent.view();
    let live = view
        .status
        .live
        .as_ref()
        .filter(|l| l.origin.is_user_send());
    // A tool-heavy request can age out of the rolling window while still
    // running. Fetch only this owner's message and fence a concurrent change.
    if let Some(live) = live
        && let Some(row) = member.agent.row(live.message_id.clone()).await?
        && row.coordination.is_none()
        && let Entry::Message(message) = row.entry
        && message.origin.is_user()
        && member.agent.view().status.live.as_ref().map(|l| l.turn) == Some(live.turn)
    {
        let subject = super::topics::anchor(&message.text, &mirror["recent"]);
        let brief = clarp_kernel::chat_view::excerpt(subject, 1800);
        let capture_opening =
            message.trace_id.is_some() && super::source::interface::capture_requested(subject);
        if let Some(roles) = clarp_actor::casual_brief::proposed_roles(subject) {
            mirror["proposed_roles"] = json!(roles);
        }
        if capture_opening {
            let key = format!("casual-{}", live.message_id);
            if let Some(note) = page.entries.iter().find_map(|row| match &row.entry {
                Entry::Note(note)
                    if !row.live
                        && row.coordination.is_none()
                        && note.turn == 0
                        && note.id == key
                        && note.trace_id == message.trace_id =>
                {
                    Some(note)
                }
                _ => None,
            }) {
                mirror["opening_observation"] = note.text.clone().into();
            }
        }
        mirror["brief"] = brief.into();
        mirror["brief_turn"] = live.turn.0.into();
        mirror["amendments"] = amendments(&page, &live.message_id, live.turn.0).into();
    }
    let tools: Vec<_> = live
        .into_iter()
        .flat_map(|l| l.tools.iter())
        .rev()
        .take(4)
        .map(|t| json!({"action":t.action,"file":clip(&t.file_path,160)}))
        .collect();
    let jobs: Vec<_> = view
        .jobs
        .iter()
        .filter(|j| j.status.is_active())
        .take(8)
        .map(|j| json!([clip(&j.title, 96), j.status.as_str()]))
        .collect();
    let mut artifacts: Vec<_> = view
        .books
        .artifacts
        .artifacts()
        .filter(|a| a.deleted_at.is_none() && a.archived_at.is_none())
        .collect();
    artifacts.sort_unstable_by_key(|a| std::cmp::Reverse(a.updated_at));
    let artifacts: Vec<_> = artifacts
        .iter()
        .take(6)
        .map(|a| json!([a.kind, clip(&a.title, 96), a.status]))
        .collect();
    mirror["work"] = json!({"active":live.is_some(),"tools":tools,"jobs":jobs,
        "waiting":view.status.listed_queue_depth,"artifacts":artifacts});
    Ok(mirror)
}

/// Earlier sends can still be acquiring their position while the chatter
/// reads the mirror. Reconcile on the actor thread, next to the actual
/// reply commit. Never attribute another task's state to this question.
pub(crate) fn published_scope(
    actor: &clarp_actor::Actor,
    turn: u64,
) -> Result<Option<String>, clarp_actor::ActorError> {
    let Some(live) = actor
        .status()
        .live
        .filter(|l| l.turn.0 == turn && l.origin.is_user())
    else {
        return Ok(None);
    };
    let Some(row) = actor
        .row(&live.message_id)?
        .filter(|row| row.coordination.is_none())
    else {
        return Ok(None);
    };
    let Entry::Message(message) = row.entry else {
        return Ok(None);
    };
    if !message.origin.is_user() || message.sender.is_some() || message.in_call() {
        return Ok(None);
    }
    let page = actor.tail_of(256, Which::chat(false).hide_coordination().by_send())?;
    let fresh = history(&page, Some(turn));
    let subject = super::topics::anchor(&message.text, &fresh["recent"]);
    let brief = clarp_kernel::chat_view::excerpt(subject, 1800);
    Ok(Some(super::topics::scope(
        &brief,
        &amendments(&page, &live.message_id, turn).into(),
    )))
}

#[test]
fn casual_long_history_keeps_early_facts_and_excludes_hidden_rows() {
    use clarp_actor::conversation::Versioned;
    use clarp_kernel::conversation::Message;
    let mut page = Page::default();
    for n in 0..61 {
        let mut row = Versioned::of(
            Entry::Message(Message {
                text: format!("fact-{n}"),
                ..Message::default()
            }),
            n,
            0,
        );
        if n == 60 {
            row.coordination = Some("private".into())
        }
        page.entries.push(row);
    }
    let mirror = history(&page, None);
    assert_eq!(mirror["recent"][13][1], "fact-59");
    assert_eq!(mirror["older_user_words_newest_first"][45], "fact-0");
    assert!(!mirror.to_string().contains("fact-60"));
    assert!(
        !history(&Page::default(), None)
            .to_string()
            .contains("fact-0")
    );
}

#[test]
fn casual_scope_filters_prior_unrelated_and_private_inputs() {
    use clarp_actor::conversation::Versioned;
    use clarp_kernel::conversation::Message;
    let mut page = Page::default();
    for (n, text) in [
        "Keep the old rule",
        "Fix delivery",
        "Keep the API",
        "Which tray?",
        "Only private",
        "Start your final report with J7.",
    ]
    .iter()
    .enumerate()
    {
        let mut row = Versioned::of(
            Entry::Message(Message {
                id: format!("u-{n}"),
                text: text.to_string(),
                ..Default::default()
            }),
            n as u64,
            0,
        );
        row.live = n != 1;
        if n == 4 {
            row.coordination = Some("hidden".into());
        }
        page.entries.push(row);
    }
    assert_eq!(
        amendments(&page, "u-1", 7),
        ["Keep the API", "Start your final report with J7."]
    );
    assert!(amendments(&page, "missing", 7).is_empty());
}
