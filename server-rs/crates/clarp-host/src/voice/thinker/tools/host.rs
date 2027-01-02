//! What this Host knows: `recall` and `host_status`.
//!
//! Both read as the agent itself reads. What another agent keeps to its own provider is in
//! neither, since the helper's model may be another's.
use super::bounded;
use crate::bound_privacy::{Reader, may_read};
use crate::edge::App;
use crate::fleet::{AgentRecord, Member};
use clarp_actor::conversation::Which;
use clarp_search::Asking;
use serde_json::{Value, json};

/// How many places of the conversation, and how many messages of it, are told at once.
const PLACES: usize = 20;
const MESSAGES: usize = 30;

/// The agent's own conversation, and nobody else's: where these words stand in it, or its
/// messages before one of them.
pub(super) async fn recall(
    app: &App,
    member: &Member,
    words: Option<String>,
    before: Option<String>,
) -> Result<String, String> {
    match words.filter(|words| !words.trim().is_empty()) {
        Some(words) => places(app, member, words, before).await,
        None => messages(member, before).await,
    }
}

async fn places(
    app: &App,
    member: &Member,
    words: String,
    before: Option<String>,
) -> Result<String, String> {
    let own = &member.record;
    let asking = Asking {
        q: Some(words),
        session: Some(own.agent_id.clone()),
        limit: Some(PLACES),
        before,
        positions: None,
    };
    let found = crate::search::find(
        app,
        &crate::bound_privacy::reader_of_agent(app, own),
        asking,
    )
    .await
    .map_err(|why| why.message().to_owned())?;
    let hits = found["hits"].as_array().into_iter().flatten();
    // A session may be named like another agent's id.
    let hits: Vec<Value> = hits
        .filter(|hit| hit["agent_id"] == own.agent_id.as_str())
        .map(|hit| {
            json!({
                "message": hit["message_id"], "role": hit["role"], "at": hit["timestamp"],
                "text": hit["snippet"],
            })
        })
        .collect();
    let mut told = json!({"places": hits});
    if let Some(next) = found["next_before"].as_str() {
        told["CUT"] = json!("there are older places; ask again with the same words and before");
        told["before"] = json!(next);
    }
    if found["partial"] == true {
        told["incomplete"] = json!("the conversation is still being read in; some may be missing");
    }
    Ok(bounded(told.to_string()))
}

async fn messages(member: &Member, before: Option<String>) -> Result<String, String> {
    let which = Which::WithoutAutomatedOrCoordination;
    let page = match before.filter(|before| !before.is_empty()) {
        None => member.agent.tail(MESSAGES, which).await,
        Some(before) => match member.agent.before(before.clone(), MESSAGES, which).await {
            Ok(page) => Ok(page.ok_or_else(|| format!("there is no message {before:?}"))?),
            Err(why) => Err(why),
        },
    };
    let page = page.map_err(|why| why.0)?;
    let mut told = json!({"messages": crate::voice::context::messages(&page)});
    let first = page.entries.first().filter(|_| page.has_more);
    if let Some(first) = first {
        told["CUT"] = json!("there are older messages; ask again with before");
        told["before"] = json!(first.entry.id());
    }
    Ok(bounded(told.to_string()))
}

/// Whether what `other` is and does may be shown to the helper of `own`.
#[cfg(test)]
pub(super) fn shows(own: &AgentRecord, other: &AgentRecord) -> bool {
    shows_for(&Reader::agent(own), own, other)
}

fn shows_for(reader: &Reader, own: &AgentRecord, other: &AgentRecord) -> bool {
    if own.agent_id == other.agent_id {
        return true;
    }
    let kept_to_its_own = other.kept_apart() || !other.speaks_to_cloud();
    let same_provider = own.bound() && own.bound_identity() == other.bound_identity();
    (!kept_to_its_own || same_provider) && may_read(reader, other)
}

/// The agents, their background jobs and their schedules, as the apps show them to the owner.
pub(super) async fn status(app: &App, member: &Member) -> Result<String, String> {
    let own = &member.record;
    let reader = crate::bound_privacy::reader_of_agent(app, own);
    let now = app.clock.now_ms();
    let directory = app.fleet.directory();
    let mut left_out = 0;
    let mut agents = Vec::new();
    for other in &directory.members {
        let record = &other.record;
        let view = other.agent.view();
        if record.archived_at_ms.is_some()
            || record.deleted_at_ms.is_some()
            || record.is_janitor
            || record.is_hidden()
            || view.status.moved.is_some()
        {
            continue;
        }
        if !shows_for(&reader, own, record) {
            left_out += 1;
            continue;
        }
        agents.push(json!({
            "session": record.session, "name": record.persona, "folder": record.cwd,
            "helper": record.is_helper(),
            "this_agent": record.agent_id == own.agent_id,
            "doing": crate::wire::activity(record, &view.status)["summary"],
            "last_active": crate::wire::iso(view.last_activity_ms),
        }));
    }
    let shown = |agent_id: &str| {
        let whose = directory.by_id(agent_id);
        whose.is_some_and(|whose| shows_for(&reader, own, &whose.record))
    };
    let jobs = crate::edge::shown_jobs(app, now)
        .await
        .map_err(|why| why.message().to_owned())?;
    let jobs: Vec<Value> = jobs
        .iter()
        .filter(|(whose, _)| {
            whose
                .as_ref()
                .is_none_or(|whose| shown(&whose.record.agent_id))
        })
        .map(|(whose, job)| {
            json!({
                "title": job.title, "about": job.detail, "status": job.status.as_str(),
                "of": whose.as_ref().map(|whose| whose.record.session.as_str()),
                "progress": job.progress_text, "began": crate::wire::iso(job.started_at_ms),
                "changed": crate::wire::iso(job.updated_at_ms),
            })
        })
        .collect();
    let schedules = app.schedules.ask(app, |schedules, _| {
        let all = schedules.list("", "").into_iter();
        all.cloned().collect::<Vec<_>>()
    });
    let schedules: Vec<Value> = schedules
        .await
        .map_err(|why| why.0)?
        .iter()
        .filter(|schedule| shown(&schedule.agent_id))
        .map(|schedule| {
            json!({
                "name": schedule.name, "of": schedule.session, "on": schedule.enabled,
                "cron": schedule.cron_expression, "clock":if schedule.local_time{"local"}else{"utc"}, "says": schedule.prompt,
                "next": schedule.next_run_at.filter(|at| *at != 0).map(crate::wire::iso),
            })
        })
        .collect();
    let told = json!({
        "now": crate::wire::iso(now),
        "agents": agents,
        "jobs": jobs,
        "schedules": schedules,
        "agents_left_out": left_out,
        "calendar": "this Host keeps no calendar",
    });
    Ok(bounded(told.to_string()))
}
