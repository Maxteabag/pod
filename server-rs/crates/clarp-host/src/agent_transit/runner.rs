use std::sync::Arc;
use std::time::Duration;

use clarp_actor::TRANSIT_ROW;
use clarp_backend::transit;
use serde_json::json;

use crate::edge::App;
use crate::fleet::{AgentRecord, Amend};
use crate::roster::Fields;

use super::{Change, Changed, Progress, Refused, budget_of, reach};

pub(super) struct Shown {
    pub(super) backend: String,
    pub(super) model: String,
    pub(super) old_backend: String,
    pub(super) old_model: String,
}

pub(super) struct Goal {
    pub(super) id: String,
    /// The id of the row it leaves once it is done ([`super::row_of`]).
    pub(super) row: Option<String>,
    pub(super) backend: String,
    pub(super) model: String,
    pub(super) effort: String,
    pub(super) preserve_selection: bool,
    pub(super) tool_version: Option<String>,
    pub(super) shown: Shown,
}

/// A change failed, and nothing changed: the row every app shows, and the event.
/// What the row every app shows says of why a change failed: a person's words, not the
/// tool's. What the tool said stays in the event's `error` and the Host's log.
pub(super) fn plain_reason(stage: &str, backend: &str, shown: &str) -> String {
    clarp_transit::plain_reason(stage, backend, shown)
}

pub(super) async fn fail(
    app: &App,
    member: &crate::fleet::Member,
    goal: &Goal,
    stage: &str,
    why: String,
) {
    eprintln!(
        "clarp-host: moving agent {} to {} failed at {stage}: {why}",
        member.record.session, goal.backend
    );
    let reason = plain_reason(stage, &goal.backend, &goal.shown.backend);
    let row = clarp_transit::fail_row(
        &goal.shown.backend,
        &reason,
        &goal.shown.old_backend,
        &goal.shown.old_model,
    );
    let at = app.clock.now_ms();
    let _ = member.agent.note(format!("{TRANSIT_ROW}{at}"), row).await;
    reach(
        &app.hub,
        app.clock.now_ms(),
        &goal.id,
        "failed",
        &[("error", json!(why))],
    );
}

/// Carries out a change that began: to `done`, or to `failed` with nothing changed.
pub(super) async fn run(
    app: &App,
    member: &crate::fleet::Member,
    before: &AgentRecord,
    goal: Goal,
) {
    // The same tool: only the model or the effort changes.
    if goal.backend == before.backend {
        let mut tune = Fields::new();
        tune.insert("session".into(), json!(before.agent_id));
        tune.insert("model".into(), json!(goal.model));
        tune.insert("effort".into(), json!(goal.effort));
        match crate::roster::tune_for(app, &tune, goal.row.clone()).await {
            Ok(_) => {
                let id = super::row_id(goal.row.as_ref(), app.clock.now_ms());
                let row = clarp_transit::same_backend_done_row(&goal.shown.model);
                let _ = member.agent.note(id, row).await;
                reach(&app.hub, app.clock.now_ms(), &goal.id, "done", &[]);
            }
            Err(refusal) => fail(app, member, &goal, "switching", refusal.answered().1).await,
        }
        return;
    }
    let result = carry_at_boundary(app, member, before, &goal).await;
    // The successful change reopens the agent on the new backend before it takes this ask.
    // On failure it releases the same mailbox to the unchanged backend.
    let released = member.agent.hold_for_transit(false).await;
    let carried = match result {
        Ok(carried) => carried,
        Err((stage, why)) => return fail(app, member, &goal, stage, why).await,
    };
    let counts =
        serde_json::to_value(clarp_transit::CarriedWire::from(&carried)).unwrap_or_else(|_| {
            json!({
                "turns": carried.carried,
                "user": carried.user,
                "assistant": carried.assistant,
                "omitted": carried.omitted,
                "summary": carried.summary,
            })
        });
    if let Err(why) = released {
        eprintln!(
            "clarp-host: {} could not release the Transit hold: {}",
            before.session, why.0
        );
    }
    let mut details = vec![("carried", counts)];
    if let Some(warning) =
        crate::agent_folders::warning(&app.config.data_dir, &before.agent_id, &goal.backend)
    {
        let key = format!("{TRANSIT_ROW}{}-skills", goal.id);
        if let Err(why) = member.agent.note(key, warning.to_owned()).await {
            eprintln!("Could not save the skill notice: {}", why.0);
        }
        details.push(("skill_warning", json!(warning)));
    }
    reach(&app.hub, app.clock.now_ms(), &goal.id, "done", &details);
}

async fn carry_at_boundary(
    app: &App,
    member: &crate::fleet::Member,
    before: &AgentRecord,
    goal: &Goal,
) -> Result<Changed, (&'static str, String)> {
    member
        .agent
        .await_transit_boundary()
        .await
        .map_err(|why| ("reading", why.0))?;
    // The boundary may have been held through a grant or profile change.
    app.routing_of(before.org_id.as_deref())
        .selection(&goal.backend, &goal.model)
        .map_err(|code| ("switching", code.to_owned()))?;
    let progress = {
        let (hub, clock, id) = (app.hub.clone(), app.clock.clone(), goal.id.clone());
        Progress(Arc::new(move |phase| {
            reach(&hub, clock.now_ms(), &id, phase, &[])
        }))
    };
    let budget = budget_of(&goal.backend, &goal.model);
    // A tool of the same store goes on in the same conversation: there is nothing to summarize.
    let same_store = clarp_backend::same_store(&before.backend, &goal.backend);
    let summary = if same_store {
        None
    } else {
        summarized(app, member, budget).await
    };
    let change = Change {
        row: goal.row.clone(),
        from: before.backend.clone(),
        backend: goal.backend.clone(),
        model: goal.model.clone(),
        effort: goal.effort.clone(),
        preserve_selection: goal.preserve_selection,
        tool_version: goal.tool_version.clone(),
        shown_as: (goal.shown.backend.clone(), goal.shown.model.clone()),
        shown_from: goal.shown.old_backend.clone(),
        budget,
        summary,
        same_store,
        progress,
    };
    let carried = match member.agent.change_tool(change).await {
        Ok(Ok(changed)) => changed,
        Ok(Err(Refused::Busy { live, .. })) => {
            let why = if live {
                "a turn started"
            } else {
                "messages are waiting"
            };
            let stage = if live {
                "turn_running"
            } else {
                "messages_waiting"
            };
            return Err((stage, why.to_string()));
        }
        Ok(Err(Refused::Failed { stage, why })) => {
            return Err((stage, why));
        }
        Err(unavailable) => return Err(("reading", unavailable.0)),
    };
    // The log has the change: the fleet's record follows it. Should that fail, or the Host stop
    // here, the agent runs on the new tool all the same, and the record takes the log's tool,
    // model and effort when the agent is next opened (`Amend::ToolFollows`).
    let amend = if goal.preserve_selection {
        Amend::RetiredAgy
    } else {
        Amend::ToolChanged {
            backend: goal.backend.clone(),
            model: goal.model.clone(),
            effort: goal.effort.clone(),
        }
    };
    let kept = app
        .fleet
        .amend_any(before.agent_id.clone(), amend)
        .await
        .map_err(|why| why.0)
        .and_then(|record| record.map_err(|why| format!("{why:?}")));
    if let Err(why) = kept {
        app.fleet.unkept("agent-transit", &why);
    }
    Ok(carried)
}

/// The context window Codex's configuration sets (`model_context_window`, in the active
/// profile or at the top), which Codex itself holds its model to: for `model` where that is
/// the model the configuration runs, or the tool's default (`""`). Another model is held to
/// what the Host knows of it.
pub(super) fn codex_window(config: &toml::Table, model: &str) -> Option<usize> {
    let profile = crate::owner::text_at(config, &["profile"]);
    let profile_table = profile
        .as_deref()
        .and_then(|name| config.get("profiles")?.as_table()?.get(name)?.as_table());
    let parsed = clarp_transit::CodexWindowConfig {
        profile: profile.clone(),
        root_model: crate::owner::text_at(config, &["model"]),
        root_window: config
            .get("model_context_window")
            .and_then(toml::Value::as_integer),
        profile_model: profile
            .as_deref()
            .and_then(|name| crate::owner::text_at(config, &["profiles", name, "model"])),
        profile_window: profile_table
            .and_then(|tbl| tbl.get("model_context_window"))
            .and_then(toml::Value::as_integer),
    };
    clarp_transit::codex_context_window(&parsed, model)
}

// ---- what stands for what does not fit ------------------------------------------------------

/// How long another model is given to summarize older conversation.
const MODEL_WITHIN: Duration = Duration::from_secs(180);
async fn summarized(
    app: &App,
    member: &crate::fleet::Member,
    budget: usize,
) -> Option<transit::Summary> {
    let said = member.agent.said_so_far(budget).await.ok()?;
    let fitted = transit::fitted(&said, budget, None, "", "");
    if fitted.from == 0 {
        return None;
    }
    by_a_model(app, &member.record, &said[..fitted.from]).await
}

/// The originating agent's provider, model and effort, with no cross-provider retry.
async fn by_a_model(
    app: &App,
    record: &AgentRecord,
    older: &[transit::Said],
) -> Option<transit::Summary> {
    if app.routing_of(record.org_id.as_deref()).profiles_only() {
        return None;
    }
    let (instructions, asked, schema) = transit::summary_reading(older, usize::MAX);
    let named = |s: &str| (!s.is_empty()).then(|| s.to_owned());
    let reading = clarp_backend::Reading {
        instructions,
        asked,
        schema,
        model: named(&record.model),
        effort: named(&record.effort),
        read_dir: None,
    };
    let answer = crate::once::read_for_agent(app, record, &reading, MODEL_WITHIN)
        .await
        .ok()?;
    let row = clarp_kernel::router::extract_json(&answer).ok()?;
    let text = row.get("summary")?.as_str()?;
    if text.trim().is_empty() || text.chars().count() > transit::SUMMARY_MOST {
        return None;
    }
    let by = format!("{} {}", record.backend, record.model);
    Some(transit::Summary {
        text: text.to_owned(),
        by: transit::SummaryBy::Model(by.trim().to_owned()),
    })
}

pub(crate) async fn summarize_for_session_compaction(
    app: &App,
    record: &AgentRecord,
    said: &[transit::Said],
) -> Option<String> {
    if said.is_empty() {
        return None;
    }
    Some(by_a_model(app, record, said).await?.text)
}
