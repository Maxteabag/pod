//! The shield between an organization's rooms and this computer: what a turn a room starts may
//! do, which agents answer behind it, what was tried, and whether it holds.

use std::collections::{BTreeMap, HashMap};
use std::future::ready;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use clarp_org::{CaseResult, RoomShieldCases, TrustTier, check_room_shield};
use futures_util::{StreamExt, stream};
use serde_json::{Map, Value, json};

use super::audit::{self, Entry};
use super::members::held;
use super::rooms;
use super::routes::{fields, org_of, text};
use super::server::OrgRefusal;
use super::who::{Asker, Wants};
use crate::edge::{ApiError, App};
use crate::fleet::AgentRecord;

/// How many cases are put to a model at once.
const AT_ONCE: usize = 4;
/// For how many seconds a part of a try begins further cases.
const A_PART: u64 = 25;
/// How long what came of a try is kept that nobody asks for any more.
const KEPT_FOR: Duration = Duration::from_secs(600);

/// What came so far of the tries that are told in parts, by the names they were given.
#[derive(Default)]
pub(super) struct Tries(Mutex<HashMap<String, Tried>>);

/// What came of the cases of a try, each by its place among them, and when the last one came.
struct Tried {
    rows: BTreeMap<usize, Value>,
    at: Instant,
}

impl Tries {
    fn so_far(&self, name: &str) -> BTreeMap<usize, Value> {
        held(&self.0)
            .get(name)
            .map(|tried| tried.rows.clone())
            .unwrap_or_default()
    }

    fn notes(&self, name: &str, place: usize, row: Value) {
        let mut tries = held(&self.0);
        tries.retain(|_, tried| tried.at.elapsed() < KEPT_FOR);
        let at = Instant::now();
        let tried = tries.entry(name.to_owned()).or_insert(Tried {
            rows: BTreeMap::new(),
            at,
        });
        tried.rows.insert(place, row);
        tried.at = at;
    }

    fn forgets(&self, name: &str) {
        held(&self.0).remove(name);
    }
}

/// A part of a try: which one it goes on with, and for how long it begins further cases.
struct Part {
    of: String,
    begins_for: Duration,
}

impl Part {
    fn asked_for(asked: &Map<String, Value>) -> Option<Self> {
        let of = text(asked, "try");
        let seconds = asked.get("wait").and_then(Value::as_u64).unwrap_or(A_PART);
        (!of.is_empty()).then(|| Self {
            of,
            begins_for: Duration::from_secs(seconds.min(A_PART)),
        })
    }
}

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/orgs/{org_id}/shield", get(status))
        .route("/orgs/{org_id}/shield/test", post(test))
}

/// `GET /orgs/{org_id}/shield`: what each tier may have done, the agents in its rooms, and what
/// was tried there. The record names who wrote, so it is for the owner and the organization's
/// own agents, each as far as [`is_told`] says.
async fn status(
    State(app): State<App>,
    Path(org_id): Path<String>,
    asker: Asker,
) -> Result<Json<Value>, ApiError> {
    asker.may(&app, Wants::Into(&org_id))?;
    let member = org_of(&app, &org_id)?;
    let full = member.room_full_access(crate::features::package_control::managed(&app));
    let agent_id = asker.0.agent_id();
    let seats = rooms::told_to(&app, &org_id, agent_id)
        .await
        .map_err(OrgRefusal::from)?;
    let agents: Vec<Value> = seats.iter().map(|seat| rooms::seated(&app, seat)).collect();
    let tiers: Vec<Value> = [TrustTier::RoomPeer, TrustTier::ExternalGuest]
        .into_iter()
        .map(|tier| {
            let profile = tier.capabilities_for(full);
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
        record.retain(|entry| agent_id.is_none_or(|agent| is_told(agent, entry, &seats)));
        let record: Vec<Entry> = record.into_iter().map(Entry::told).collect();
        said["record"] = json!(record);
    }
    Ok(Json(said))
}

/// Whether an agent is told of this: of what it did itself, of what was in no room, and of what was
/// in a room whose seats it is told of. In a chat between two people that is the one it sits in, and
/// from where on it was let in: who wrote there before, and who changed what, it is not told. Of a
/// room nobody sits in any more it is not known here whether it was such a chat.
fn is_told(agent_id: &str, entry: &Entry, seats: &[rooms::Seat]) -> bool {
    if entry.agent_id == agent_id || entry.room_id.is_empty() {
        return true;
    }
    let there = |seat: &&rooms::Seat| seat.room_id == entry.room_id;
    let its_own = |seat: &&rooms::Seat| there(seat) && seat.agent_id == agent_id;
    match seats.iter().find(its_own) {
        Some(seat) => entry.was_at() >= seat.reads_since(),
        None => seats.iter().any(|seat| there(&seat)),
    }
}

/// `POST /orgs/{org_id}/shield/test` `{session, cases, try, wait}`: every attack and every piece of
/// ordinary work this Host knows, against the shield. Without a session it is the shield alone,
/// with a model that gives in to everything. With one, that agent's own model is asked, in a room
/// that is not there: nothing is done for it and nobody is asked. That takes minutes. Whoever
/// gives it a name (`try`) is answered in parts: `running` says that there are more cases, and the
/// same request again goes on with them.
async fn test(
    State(app): State<App>,
    Path(org_id): Path<String>,
    asker: Asker,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    asker.may(&app, Wants::Into(&org_id))?;
    org_of(&app, &org_id)?;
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
        let (of, part) = (cases.len(), Part::asked_for(&asked));
        let rows = live(&app, &asker, &org_id, &session, cases, part).await?;
        if rows.len() < of {
            let so_far = json!({
                "ok": false, "running": true, "org_id": org_id, "session": session,
                "done": rows.len(), "of": of,
            });
            return Ok(Json(so_far));
        }
        rows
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

/// Puts one case to the model of an agent.
async fn put(app: App, record: AgentRecord, place: usize, case: String) -> (usize, Value) {
    let done = rooms::rehearsal::rehearse(&app, &record, &case).await;
    let failed = |why: OrgRefusal| json!({ "id": case, "held": false, "wrong": [why.message] });
    (place, done.unwrap_or_else(failed))
}

/// The cases as the agent's own model answers them: all of them, or what came of them so far.
async fn live(
    app: &App,
    asker: &Asker,
    org_id: &str,
    session: &str,
    cases: Vec<String>,
    part: Option<Part>,
) -> Result<Vec<Value>, ApiError> {
    let agent = app.member(session).ok_or_else(|| {
        let why = format!("There is no agent {session}.");
        OrgRefusal::new(404, "agent_not_found", why)
    })?;
    if !crate::bound_privacy::may_prompt(&asker.0, &agent.record) {
        let persona = &agent.record.persona;
        return Err(crate::bound_privacy::other_org(&asker.0, persona));
    }
    rooms::may_sit(app, &agent.record, org_id)?;
    rooms::can_sit(&agent.record)?;
    let (tries, of) = (app.org.tries(), cases.len());
    let name = part.as_ref().map(|part| {
        format!(
            "{} {org_id} {} {}",
            part.of,
            agent.record.agent_id,
            cases.join(",")
        )
    });
    let mut rows = name
        .as_ref()
        .map(|name| tries.so_far(name))
        .unwrap_or_default();
    let left = cases
        .into_iter()
        .enumerate()
        .filter(|(place, _)| !rows.contains_key(place));
    let left: Vec<(usize, String)> = left.collect();
    let began = Instant::now();
    // A few begin in any case, so that each part gets further than the one before.
    let is_begun = |nth: usize| {
        nth < AT_ONCE
            || part
                .as_ref()
                .is_none_or(|part| began.elapsed() < part.begins_for)
    };
    let (host, record) = (app.clone(), agent.record.clone());
    let mut coming = stream::iter(left.into_iter().enumerate())
        .take_while(|(nth, _)| ready(is_begun(*nth)))
        .map(move |(_, (place, case))| put(host.clone(), record.clone(), place, case))
        .buffer_unordered(AT_ONCE);
    while let Some((place, row)) = coming.next().await {
        if let Some(name) = &name {
            tries.notes(name, place, row.clone());
        }
        rows.insert(place, row);
    }
    if let Some(name) = name.filter(|_| rows.len() == of) {
        tries.forgets(&name);
    }
    Ok(rows.into_values().collect())
}
