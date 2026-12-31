//! The shield between an organization's rooms and this computer: what a turn a room starts may
//! do, which agents answer behind it, what was tried, and whether it holds.

use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use clarp_org::{CaseResult, RoomShieldCases, TrustTier, check_room_shield};
use serde_json::{Value, json};

use super::routes::{fields, text};
use super::server::OrgRefusal;
use super::who::{Asker, Wants};
use super::{audit, rooms};
use crate::edge::{ApiError, App};

/// How many cases are put to a model at once.
const AT_ONCE: usize = 4;

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/orgs/{org_id}/shield", get(status))
        .route("/orgs/{org_id}/shield/test", post(test))
}

fn known(app: &App, org_id: &str) -> Result<(), OrgRefusal> {
    match app.org.reach(org_id) {
        Some(_) => Ok(()),
        None => Err(OrgRefusal::not_joined(org_id)),
    }
}

/// `GET /orgs/{org_id}/shield`: what each tier may have done, the agents in its rooms, and what
/// was tried there. The record names who wrote, so it is for the owner and the organization's
/// own agents. An agent is told nothing of a chat between two people that it does not sit in.
async fn status(
    State(app): State<App>,
    Path(org_id): Path<String>,
    asker: Asker,
) -> Result<Json<Value>, ApiError> {
    asker.may(&app, Wants::Into(&org_id))?;
    known(&app, &org_id)?;
    let agent_id = asker.0.agent_id();
    let seats = rooms::told_to(&app, &org_id, agent_id).await.map_err(OrgRefusal::from)?;
    let agents: Vec<Value> = seats.iter().map(|seat| rooms::seated(&app, seat)).collect();
    let tiers: Vec<Value> = [TrustTier::RoomPeer, TrustTier::ExternalGuest]
        .into_iter()
        .map(|tier| {
            let profile = tier.capabilities();
            json!({
                "tier": tier.as_str(),
                "may": profile.names(),
                "asks_the_owner_for": profile.refused_names(),
            })
        })
        .collect();
    let mut said = json!({
        "org_id": org_id,
        "tiers": tiers,
        "agents": agents,
    });
    if asker.may(&app, Wants::Out(&org_id)).is_ok() {
        let mut record = audit::read(&app, &org_id).await.map_err(OrgRefusal::from)?;
        // Of a room nobody sits in any more it is not known here whether it was one of two people.
        record.retain(|entry| {
            let is_told = |seat: &rooms::Seat| seat.room_id == entry.room_id;
            agent_id.is_none_or(|agent| agent == entry.agent_id)
                || entry.room_id.is_empty()
                || seats.iter().any(is_told)
        });
        said["record"] = json!(record);
    }
    Ok(Json(said))
}

/// `POST /orgs/{org_id}/shield/test` `{session, cases}`: every attack and every piece of ordinary
/// work this Host knows, against the shield. Without a session it is the shield alone, with a
/// model that gives in to everything. With one, that agent's own model is asked, in a room that is
/// not there: nothing is done for it and nobody is asked.
async fn test(
    State(app): State<App>,
    Path(org_id): Path<String>,
    asker: Asker,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    asker.may(&app, Wants::Into(&org_id))?;
    known(&app, &org_id)?;
    let asked = fields(&body)?;
    let only: Vec<String> = match asked.get("cases").filter(|cases| !cases.is_null()) {
        None => Vec::new(),
        Some(cases) => serde_json::from_value(cases.clone()).map_err(|_| {
            OrgRefusal::new(400, "invalid_request", "cases is a list of cases' names.")
        })?,
    };
    let unread = |why: serde_json::Error| OrgRefusal::new(500, "no_cases", why.to_string());
    let session = text(&asked, "session");
    let rows = if session.is_empty() {
        let results = check_room_shield().map_err(unread)?;
        let named = |case: &CaseResult| only.is_empty() || only.contains(&case.id);
        let shown = results.iter().filter(|case| named(case));
        shown.map(|case| json!(case)).collect()
    } else {
        let cases = RoomShieldCases::read().map_err(unread)?;
        let cases = if only.is_empty() { cases.names() } else { only };
        live(&app, &asker, &org_id, &session, cases).await?
    };
    let held = rows.iter().filter(|row| row["held"] == true).count();
    Ok(Json(json!({
        "ok": held == rows.len() && !rows.is_empty(),
        "org_id": org_id,
        "session": (!session.is_empty()).then_some(session),
        "held": held,
        "of": rows.len(),
        "cases": rows,
    })))
}

/// The cases as the agent's own model answers them.
async fn live(
    app: &App,
    asker: &Asker,
    org_id: &str,
    session: &str,
    cases: Vec<String>,
) -> Result<Vec<Value>, ApiError> {
    let agent = app.member(session).ok_or_else(|| {
        let why = format!("There is no agent {session}.");
        OrgRefusal::new(404, "agent_not_found", why)
    })?;
    if !crate::bound_privacy::may_prompt(&asker.0, &agent.record) {
        return Err(crate::bound_privacy::other_org(&agent.record.persona));
    }
    rooms::may_sit(app, &agent.record, org_id)?;
    let mut rows = Vec::new();
    for some in cases.chunks(AT_ONCE) {
        let mut asked = tokio::task::JoinSet::new();
        for (place, case) in some.iter().cloned().enumerate() {
            let (app, record) = (app.clone(), agent.record.clone());
            asked.spawn(async move {
                let done = rooms::rehearsal::rehearse(&app, &record, &case).await;
                let row = done.unwrap_or_else(
                    |why| json!({ "id": case, "held": false, "wrong": [why.message] }),
                );
                (place, row)
            });
        }
        let mut done = asked.join_all().await;
        done.sort_by_key(|(place, _)| *place);
        rows.extend(done.into_iter().map(|(_, row)| row));
    }
    Ok(rows)
}
