//! Which organization an agent works for, changed.
//!
//! The conversation goes with the agent. So whoever asks for a move that would open it to other
//! readers asks the owner ([`clarp_privacy::policy::org_move`]), and what the owner alone may
//! answer waits on a card.

use std::sync::Arc;

use axum::http::StatusCode;
use clarp_privacy::policy::{OrgMove, org_move};
use serde_json::{Value, json};

use crate::agent::Unavailable;
use crate::bound_privacy::{AsAgentPrivacy as _, Reader};
use crate::edge::App;
use crate::fleet::{AgentRecord, Amend, Directory, Member};

type Refused = (StatusCode, Value);

fn refused(status: StatusCode, code: &str, message: impl Into<String>) -> Refused {
    let message: String = message.into();
    (status, json!({ "error": code, "message": message }))
}

/// Has the agent of this session, and its helpers with it, work for an organization, or for the
/// owner alone (`None`). Answers which agents moved, or the card the owner was asked on.
pub(crate) async fn bind(
    app: &App,
    reader: &Reader,
    session: &str,
    to: Option<String>,
) -> Result<Value, Refused> {
    let directory = app.fleet.directory();
    let Some(member) = directory.named(session.trim()).cloned() else {
        let why = format!("There is no agent {}.", session.trim());
        return Err(refused(StatusCode::NOT_FOUND, "agent_not_found", why));
    };
    let record = &member.record;
    if let Some(org_id) = to.as_deref().filter(|org_id| !app.org.knows(org_id)) {
        let why = format!("This computer does not belong to an organization {org_id}.");
        return Err(refused(StatusCode::NOT_FOUND, "org_not_joined", why));
    }
    if record.is_helper() && record.org_id != to {
        let maker = record.parent_agent_id.as_deref();
        let maker = maker.and_then(|id| directory.by_id(id));
        let why = format!(
            "{} is a helper of {}: a helper works for whom its maker works for. Move that one.",
            record.persona,
            maker.map_or("another agent", |maker| maker.record.persona.as_str()),
        );
        return Err(refused(StatusCode::CONFLICT, "helper_follows_parent", why));
    }
    match org_move(reader, &record.as_agent_privacy(), to.as_deref()) {
        OrgMove::Done => {
            let moved = moved(app, record, to.clone()).await?;
            Ok(json!({
                "ok": true, "session": record.session, "org_id": to, "moved": moved,
            }))
        }
        OrgMove::AskOwner => {
            let asked = crate::bound_privacy::ask_org(app, reader, record, to.clone()).await?;
            Ok(json!({
                "ok": true, "session": record.session, "org_id": record.org_id,
                "asked": asked,
            }))
        }
        OrgMove::Refused => {
            let why = "Only the owner has an agent work for an organization, or an agent from a \
                       turn of its own.";
            Err(refused(StatusCode::FORBIDDEN, "owner_only", why))
        }
    }
}

/// Moves an agent and every helper under it, the agent last: while some have moved and some have
/// not, none of them reads the other.
pub(crate) async fn moved(
    app: &App,
    agent: &AgentRecord,
    to: Option<String>,
) -> Result<Vec<String>, Refused> {
    if let Some(org_id) = to.as_deref().filter(|org_id| !app.org.knows(org_id)) {
        let why = format!("This computer does not belong to an organization {org_id}.");
        return Err(refused(StatusCode::CONFLICT, "org_not_joined", why));
    }
    let mut moved = Vec::new();
    let directory = app.fleet.directory();
    let mut all = helpers_under(&directory, &agent.agent_id);
    all.reverse();
    let itself = |member: &&Arc<Member>| member.record.agent_id == agent.agent_id;
    all.extend(directory.members.iter().find(itself).cloned());
    for member in all {
        let record = &member.record;
        if record.org_id == to {
            continue;
        }
        let change = Amend::Org(to.clone());
        match app.fleet.amend(record.agent_id.clone(), change).await {
            Ok(Ok(_)) => {
                moved.push(record.session.clone());
                // What it answered in the other's rooms ends here, and what it followed there.
                let not_changed = |why: Unavailable| {
                    refused(StatusCode::SERVICE_UNAVAILABLE, "not_changed", why.0)
                };
                let now = to.as_deref();
                super::rooms::moved(app, &record.agent_id, now)
                    .await
                    .map_err(not_changed)?;
                super::follow::moved(app, &record.agent_id, now)
                    .await
                    .map_err(not_changed)?;
            }
            // It was removed meanwhile.
            Ok(Err(_)) => {}
            Err(why) => {
                return Err(refused(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "not_changed",
                    why.0,
                ));
            }
        }
    }
    moved.reverse();
    Ok(moved)
}

/// The helpers of an agent, and theirs, each after the one that made it.
fn helpers_under(directory: &Directory, agent_id: &str) -> Vec<Arc<Member>> {
    let mut under: Vec<Arc<Member>> = Vec::new();
    let mut makers = vec![agent_id.to_string()];
    while let Some(maker) = makers.pop() {
        for member in &directory.members {
            let record = &member.record;
            let known = under
                .iter()
                .any(|one| one.record.agent_id == record.agent_id);
            if record.is_helper()
                && record.parent_agent_id.as_deref() == Some(maker.as_str())
                && !known
            {
                makers.push(record.agent_id.clone());
                under.push(member.clone());
            }
        }
    }
    under
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;
