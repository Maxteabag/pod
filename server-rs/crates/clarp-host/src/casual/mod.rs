//! Casual is opt-in. Short answers never acquire the worker; work keeps
//! the same model, admission checks and steering as an ordinary owner send.
mod arithmetic;
mod chatter;
mod mirror;
pub(crate) use mirror::published_scope;
mod recovery;
mod source;
pub(crate) use source::{contract, inventory};
mod switch;
mod topics;

use crate::{agent::Unavailable, fleet::Member};
use clarp_kernel::chat_view::Action;
use serde_json::Value;

pub(crate) async fn decide(
    app: &crate::edge::App,
    member: &Member,
    text: &str,
) -> Result<(Action, String), Unavailable> {
    let words = text.trim_end_matches(['.', '!', '?']).trim().to_lowercase();
    if matches!(
        words.as_str(),
        "stop"
            | "cancel"
            | "stop that"
            | "cancel that"
            | "stop now"
            | "please stop"
            | "stopp"
            | "avbryt"
    ) {
        return Ok((Action::Cancel, String::new()));
    }
    // Standalone arithmetic is independent of any work in progress.
    // Parse the whole message so a mixed request still reaches the writer.
    if let Some(answer) = arithmetic::percentage(text) {
        return Ok((Action::Citation, answer));
    }
    // A progress question must not wait for the worker or alter its objective.
    let replay_status = asks_replay(&words);
    if let Some(live) = member
        .agent
        .view()
        .status
        .live
        .as_ref()
        .filter(|l| l.origin.is_user())
    {
        if let Some(reply) = switch::replacement(text) {
            return Ok((Action::Replace { turn: live.turn.0 }, reply));
        }
        if replay_status || asks_batch(text) {
            return Ok((
                Action::Progress {
                    turn: live.turn.0,
                    replay_status,
                },
                String::new(),
            ));
        }
        if words.starts_with("actually leave ")
            && words.contains(" alone.")
            && words.contains("only ")
        {
            return Ok((
                Action::Steer,
                "Got it. I’ll leave that part alone and keep the original checks in place.".into(),
            ));
        }
    }
    if replay_status {
        return Ok((
            Action::Citation,
            "I don’t have a confirmed replay result for the current request.".into(),
        ));
    }
    let progress = matches!(
        words.as_str(),
        "any progress" | "any updates" | "any update" | "status" | "progress"
    );
    let observed = member
        .agent
        .view()
        .status
        .live
        .as_ref()
        .filter(|l| l.origin.is_user())
        .map(|l| l.turn.0);
    // The actor builds the owner's history for the answer. Do not
    // materialize a second full history just to dispatch a short question.
    // Preserve an explicitly configured independent responder.
    if observed.is_none()
        && std::env::var_os("CLARP_CASUAL_PORT").is_none()
        && clarp_actor::casual_brief::advice_only(text)
    {
        return Ok((Action::Work, String::new()));
    }
    let mut mirror = mirror::snapshot(member).await?;
    if let Some(brief) = mirror["brief"].as_str()
        && let Some((target, file)) = clarp_actor::after_check_switch(brief, text)
        && chatter::clean(target) && chatter::clean(file)
    {
        return Ok((Action::Work, format!("I’ll let the check finish, then switch to {target}. I’ll only edit `{file}` and verify the fix.")));
    }
    if let Some(brief) = mirror["brief"].as_str()
        && let Some(note) = clarp_actor::ordered_scope_note(brief, text)
        && chatter::clean(&note)
    {
        return Ok((Action::Work, note));
    }
    if let Some(brief) = mirror["brief"].as_str()
        && let Some(note) = clarp_actor::implementation_note(brief, text)
        && chatter::clean(&note)
    {
        return Ok((Action::Steer, note));
    }
    if progress
        && let Some(turn) = observed
        && mirror["brief"]
            .as_str()
            .is_some_and(|s| s.to_lowercase().contains("replay"))
    {
        return Ok((
            Action::Progress {
                turn,
                replay_status: true,
            },
            String::new(),
        ));
    }
    if let Some(turn) = observed
        && mirror["brief_turn"].as_u64()==Some(turn)
        && mirror["brief"].as_str().is_some_and(|brief| clarp_actor::casual_results::stops_check(brief, text))
    {
        return Ok((Action::CancelCheck {turn},String::new()));
    }
    if mirror["brief_turn"].as_u64() == observed && observed.is_some()
        && let Some(brief) = mirror["brief"].as_str()
        && let Some((active, other)) = clarp_actor::casual_results::other_check(brief, text)
    {
        let note = format!("The requested check is `{active}`. I left it alone. I can’t confirm that `{other}` is running.");
        return Ok((Action::Citation, if chatter::clean(&note) { note } else {
            "That name doesn’t match the requested check. I left it alone.".into()
        }));
    }
    if cancels_replay(&words)
        && mirror["brief"]
            .as_str()
            .is_some_and(|s| s.to_lowercase().contains("replay"))
    {
        return Ok((Action::Cancel, String::new()));
    }
    mirror["direct_helpers"] = app
        .fleet
        .directory()
        .members
        .iter()
        .filter(|m| {
            m.record.parent_agent_id.as_deref() == Some(member.record.agent_id.as_str())
                && m.record.archived_at_ms.is_none()
        })
        .count()
        .into();
    if let Some(turn) = observed
        && mirror["brief_turn"].as_u64() == Some(turn)
        && let Some(brief) = mirror["brief"].as_str()
        && mirror["amendments"].as_array().is_some_and(Vec::is_empty)
        && mirror["pending_user_words"].as_array().is_some_and(Vec::is_empty)
        && clarp_kernel::chat_view::test_report_reminder(text)
        && clarp_kernel::chat_view::promises_test_report(brief)
        && member.agent.view().status.live.as_ref().map(|l| l.turn.0) == Some(turn)
    {
        return Ok((Action::ReportReminder, String::new()));
    }
    let local_project = !member.record.bound()
        && !crate::features::package_control::managed(app)
        && app.config.default_cwd == std::path::Path::new(&member.record.cwd);
    // Capture a declaration before dispatch, so the later compatibility
    // question can compare two observations without waiting for tests.
    if local_project && observed.is_none() && source::interface::capture_requested(text) {
        let cwd = app.config.default_cwd.clone();
        let request = text.to_owned();
        if let Ok(Some(signature)) = tokio::task::spawn_blocking(move ||
            source::interface::declaration(&cwd, &request)).await
            && member.agent.view().status.live.is_none()
        {
            return Ok((Action::Work, clarp_actor::casual_brief::interface_baseline(&signature)));
        }
    }
    if source::needs_worker(text) {
        return Ok((
            Action::Work,
            "I'll check the code and follow your instructions.".into(),
        ));
    }
    let observation = source::observation(text);
    // Only this owner's active request can consult the remaining evidence.
    // Never send checkout contents to a provider.
    let can_read = local_project && mirror["brief"].is_string();
    if source::interface::question(text)
        && let Some(turn) = observed
        && mirror["brief_turn"].as_u64() == Some(turn)
        && let Some(brief) = mirror["brief"].as_str()
        && mirror["amendments"].as_array().is_some_and(Vec::is_empty)
        && mirror["pending_user_words"].as_array().is_some_and(Vec::is_empty)
    {
        let cwd = can_read.then(|| app.config.default_cwd.clone());
        let brief = brief.to_owned();
        let opening = mirror["opening_observation"].as_str().map(str::to_owned);
        if let Ok(Some(answer)) = tokio::task::spawn_blocking(move ||
            source::interface::commitment(cwd.as_deref(), &brief, opening.as_deref())).await
            && member.agent.view().status.live.as_ref().map(|l|l.turn.0) == Some(turn)
        {
            return Ok((Action::Citation, answer));
        }
    }
    if can_read && let Some(turn) = observed && contract::asks(text) {
        let cwd = app.config.default_cwd.clone();
        let directory = contract::directory(&cwd);
        let answer = tokio::task::spawn_blocking(move || contract::lookup(&cwd, None)).await;
        if member.agent.view().status.live.as_ref().map(|l| l.turn.0) == Some(turn) {
            if let Ok(Some(answer)) = answer {
                return Ok((Action::Citation, answer));
            }
            return Ok((Action::AwaitContract { turn, directory },
                "I haven’t verified the current revision or rounding rule yet.".into()));
        }
    }
    if can_read
        && let Some(turn) = observed
        && source::inventory::question(&words)
        && mirror["brief"]
            .as_str()
            .is_some_and(|s| s.to_lowercase().contains("test"))
    {
        let cwd = app.config.default_cwd.clone();
        if let Ok(Some((snapshot, answer))) =
            tokio::task::spawn_blocking(move || inventory::count(&cwd)).await
            && member.agent.view().status.live.as_ref().map(|live| live.turn.0) == Some(turn)
        {
            return Ok((Action::Inventory { turn, snapshot: Box::new(snapshot) }, answer));
        }
    }
    if source::inventory::question(&words) && mirror["brief"].is_string() {
        return Ok((Action::Work, "I can’t confirm the count from the files I can see. I’ll check the suite.".into()));
    }
    if observation && can_read && words.contains("quote") && words.contains("line") {
        let cwd = app.config.default_cwd.clone();
        let question = text.to_owned();
        if let Ok(Some(answer)) =
            tokio::task::spawn_blocking(move || source::quote(&cwd, &question)).await
        {
            return Ok((Action::Citation, answer));
        }
    }
    // When no source evidence matched, the lookup still needs the
    // worker. Keep the receipt distinct from an actual quotation.
    if mirror["brief"].is_string()
        && let Some(name) = source::citation_module(text)
        && chatter::clean(&name)
    {
        return Ok((
            Action::Work,
            format!("I haven't verified the {name} line yet. I'll check it."),
        ));
    }
    // A known answer must not be displaced by a generic receipt or
    // delayed by a model call. Work directives still carry the user's
    // original words to the worker.
    if let Some(decision) = topics::answer(text, &mirror) {
        if can_read && decision.0 == Action::Work
            && let Some(turn) = observed
            && mirror["brief_turn"].as_u64() == Some(turn)
            && let Some(rule) = source::interface::Boundary::requested(text)
        {
            let cwd = app.config.default_cwd.clone();
            if let Ok(Some(evidence)) = tokio::task::spawn_blocking(move || rule.verify(&cwd)).await
                && member.agent.view().status.live.as_ref().map(|l| l.turn.0) == Some(turn)
            {
                return Ok((Action::Work, evidence));
            }
        }
        return Ok(decision);
    }
    if let Some(fields) = mirror.as_object_mut() {
        fields.remove("opening_observation");
    }
    if !member.record.bound()
        && !crate::features::package_control::managed(app)
        && let Some(decision) = chatter::ask(mirror.clone(), text.to_owned()).await
    {
        let decision = if observation && decision.0 != Action::Answer {
            // A question cannot steer an active job. When there is no job,
            // avoid promising that unrelated work will keep running.
            if observed.is_some() {
                (Action::Work, "I'll check that without stopping the current work.".into())
            } else {
                local(&words, &mirror)
            }
        } else {
            decision
        };
        return Ok(respond(text, &mirror, decision));
    }
    Ok(respond(text, &mirror, local(&words, &mirror)))
}

/// For a short exchange the next useful message should be the answer.
/// Keep corrections, quotations, real progress and failures visible.
fn respond(text: &str, mirror: &Value, mut decision: (Action, String)) -> (Action, String) {
    if decision.0 == Action::Work
        && matches!(decision.1.replace('’', "'").as_str(),
            "Let me check." | "I'll take that into account.")
        && (!clarp_actor::casual_brief::guidance(text).is_empty()
            || mirror["recent"].as_array().and_then(|rows| rows.iter().rev()
                .find(|row| row[0] == "user")).and_then(|row| row[1].as_str())
                .is_some_and(clarp_actor::casual_brief::prefers_short))
    {
        decision.1.clear();
    }
    decision
}

#[test]
fn casual_short_requests_suppress_only_generic_receipts() {
    let prior = serde_json::json!({"recent":[["user","Short answers please."],["assistant","Sure."]]});
    let check = (Action::Work, "Let me check.".to_owned());
    assert!(respond("What should I audit?", &prior, check.clone()).1.is_empty());
    let later = serde_json::json!({"recent":[["user","Short answers please."],["user","Now expand the plan."]]});
    assert_eq!(respond("Check my code.", &later, check.clone()),check);
    let confirm = (Action::Work, "I’ll keep the API unchanged.".to_owned());
    assert_eq!(respond("Short answers please.", &prior, confirm.clone()),confirm);
}

fn local(words: &str, mirror: &Value) -> (Action, String) {
    let active = mirror["work"]["active"] == true;
    let answer = match words {
        "hi" | "hello" | "hey" => "Hey! What's on your mind?",
        "hei" | "hallo" => "Hei! Hva tenker du på?",
        "thanks" | "thank you" => "Anytime!",
        "takk" => "Bare hyggelig!",
        "still working"
        | "are you still working"
        | "status"
        | "how's it going"
        | "any update"
        | "any progress"
        | "any updates"
        | "what are you doing"
        | "progress" => {
            if let Some(result) = mirror["milestones"]
                .as_array()
                .into_iter()
                .flatten()
                .rev()
                .filter(|m| m["current"] == true)
                .find_map(|m| m["result"].as_str())
                .filter(|s| s.starts_with("test result:") && chatter::clean(s))
            {
                return (
                    Action::Answer,
                    format!("The latest test run reported {result}"),
                );
            }
            if active {
                if let Some(file) = mirror["work"]["tools"][0]["file"]
                    .as_str()
                    .filter(|s| !s.is_empty() && chatter::clean(s))
                {
                    return (
                        Action::Answer,
                        format!("I'm working on `{file}` right now."),
                    );
                }
                "I'm still working on it. No confirmed result yet."
            } else if mirror["work"]["jobs"][0].is_array() {
                "There's still work running in the background."
            } else {
                "Nothing's running right now."
            }
        }
        _ if active
            && [
                "actually ",
                "instead ",
                "change ",
                "switch ",
                "no, ",
                "rather ",
                "stop and ",
                "leave ",
                "don't ",
                "do not ",
                "scratch that",
                "forget that",
                "make that ",
            ]
            .iter()
            .any(|s| words.starts_with(s)) =>
        {
            return (Action::Steer, "Got it, I'll change course.".into());
        }
        _ => {
            return (
                Action::Work,
                if active {
                    "I'll take that into account."
                } else {
                    "Let me check."
                }
                .into(),
            );
        }
    };
    (Action::Answer, answer.into())
}

pub(crate) async fn project(
    member: &Member,
    page: &clarp_actor::conversation::Page,
    rows: &mut Vec<Value>,
) {
    rows.retain_mut(|row| {
        if row["origin"] == "system" {
            if row["failure_kind"].is_null()
                && !row["id"]
                    .as_str()
                    .is_some_and(|id| id.starts_with("marker-u-"))
            {
                return false;
            }
            // Even an isolated failure row may be all the client can load.
            if let Some(error) = row.get_mut("error") {
                clarp_kernel::chat_view::View::Casual.project_error(error);
            }
            row["text"] = if row["error"]["code"] == clarp_kernel::failures::USAGE_LIMIT {
                "I've reached the usage limit. I can resume when it resets.".into()
            } else {
                "I couldn't complete the check. The result is unverified.".into()
            };
        }
        row["view"] = "casual".into();
        if row["role"] == "assistant"
            && let Some(obj) = row.as_object_mut()
        {
            // Local answers are final on their own question trace.
            // Worker receipts remain notes and never count as answers.
            if obj
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| id.starts_with("casual-reply-u-"))
                && obj.get("kind").and_then(Value::as_str) == Some("note")
            {
                obj.insert("phase".into(), "final".into());
                obj.insert("kind".into(), Value::Null);
            }
            obj.insert("display_cells".into(), Value::Array(Vec::new()));
            for field in [
                "tools",
                "tool_calls",
                "tool_input",
                "tool_output",
                "session_rows",
            ] {
                obj.remove(field);
            }
        }
        true
    });
    if rows.iter().any(|row| row["origin"] == "system") {
        recovery::project(member, page, rows).await;
    }
}

fn cancels_replay(words: &str) -> bool {
    let words = words
        .strip_prefix("please ")
        .or_else(|| words.strip_prefix("actually "))
        .unwrap_or(words);
    matches!(
        words.strip_suffix(" now").unwrap_or(words),
        "stop the replay" | "cancel the replay" | "stop replay" | "cancel replay"
    )
}

#[test]
fn casual_replay_cancellation_is_not_an_edit_correction() {
    assert!(cancels_replay("please stop the replay now"));
    assert!(cancels_replay("actually cancel replay"));
    assert!(!cancels_replay("actually leave tax alone"));
    assert!(!cancels_replay("stop the replay after the next batch"));
}

fn asks_replay(words: &str) -> bool {
    let words = words.replace('’', "'");
    let question = words.strip_prefix("how's it going? ").unwrap_or(&words);
    matches!(
        question,
        "is the replay still running"
            | "is replay still running"
            | "is the replay running"
            | "is the replay done"
            | "has the replay finished"
            | "did the replay finish"
            | "was the replay interrupted"
            | "was the replay cut off"
            | "was replay cut off"
            | "did the replay get cut off"
            | "did the replay stop"
            | "did the replay get cancelled"
            | "is the replay still going"
            | "did the replay get interrupted"
            | "what happened to the replay"
            | "what's the replay status"
            | "replay status"
            | "how's the replay going"
    )
}

#[test]
fn casual_replay_status_does_not_swallow_instructions() {
    assert!(asks_replay("how’s it going? is the replay still running"));
    assert!(asks_replay("was the replay interrupted"));
    assert!(asks_replay("was the replay cut off"));
    assert!(!asks_replay("was the replay cut off? run it again"));
    assert!(!asks_replay("did the replay finish? rerun it"));
    assert!(!asks_replay("stop the replay"));
}

fn asks_batch(text: &str) -> bool {
    let normalized = text
        .trim()
        .trim_end_matches('?')
        .to_lowercase()
        .replace('’', "'");
    let question = normalized
        .strip_prefix("how's it going?")
        .or_else(|| normalized.strip_prefix("how is it going?"))
        .unwrap_or(&normalized)
        .trim_start();
    let question = question.replace("replay batch", "batch");
    matches!(
        question.as_str(),
        "which batch finished most recently"
            | "which batch finished last"
            | "what batch finished last"
            | "what was the last completed batch"
            | "what was the latest completed batch"
            | "what's the latest completed batch"
            | "which batch completed most recently"
            | "which batch completed last"
    )
}

#[test]
fn casual_progress_does_not_absorb_a_pivot() {
    assert!(asks_batch(
        "How’s it going? Which replay batch finished most recently?"
    ));
    assert!(asks_batch(
        "How's it going? Which replay batch finished most recently?"
    ));
    assert!(!asks_batch(
        "Which batch finished last? Actually leave tax alone."
    ));
    assert!(!asks_batch("Which batch finished last and why?"));
}
