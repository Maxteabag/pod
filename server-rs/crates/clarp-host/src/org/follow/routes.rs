//! What the Host answers about what its agents follow in an organization.
//!
//! An agent has itself follow something there, and nobody else: whom others wake, and who pays for
//! that, is the owner's to say. The owner has any agent follow anything that agent may read.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::routing::{delete, get};
use axum::{Json, Router};
use clarp_org::follow::To;
use serde_json::{Value, json};

use super::changes::changes;
use super::limit::{self, Limit};
use super::{Subscription, all, begin, catches_up, end, one};
use crate::edge::{ApiError, App};
use crate::fleet::Member;
use crate::org::artifacts;
use crate::org::members::Membership;
use crate::org::rooms;
use crate::org::routes::{beside, fields, org_of, text};
use crate::org::server::OrgRefusal;
use crate::org::who::{Asker, Wants};

pub(in crate::org) fn routes() -> Router<App> {
    Router::new()
        .route("/orgs/{org_id}/subscriptions", get(list).post(subscribe))
        .route("/orgs/{org_id}/subscriptions/{id}", delete(unsubscribe))
        .route("/orgs/{org_id}/changes", get(changes))
        .merge(limit::routes())
}

/// A subscription as it is shown, with what holds for all that its agent follows there. What
/// anybody there called a room or an artifact is not on it.
fn row(app: &App, of: &Subscription, limit: Option<&Limit>) -> Value {
    let directory = app.fleet.directory();
    let record = directory
        .member_by_id(&of.agent_id)
        .map(|agent| &agent.record);
    let (what, which) = of.to.named();
    let what = match what {
        "scope" => what.to_owned(),
        what => format!("{what}_id"),
    };
    json!({
        "id": of.id,
        "session": record.map(|record| record.session.as_str()),
        "persona": record.map(|record| record.persona.as_str()),
        what: which,
        "brief": of.brief,
        "since_ms": of.since_ms,
        "waiting": of.memory.waiting(),
        "looking": app.org.follows().busy(&of.id),
        "turns_an_hour": limit.and_then(|limit| limit.an_hour),
        "max_hops": limit.and_then(|limit| limit.max_hops),
    })
}

/// `GET /orgs/{org_id}/subscriptions`: what the agents of this computer follow there. An agent is
/// told what it follows itself.
async fn list(
    State(app): State<App>,
    Path(org_id): Path<String>,
    asker: Asker,
) -> Result<Json<Value>, ApiError> {
    asker.may(&app, Wants::Out(&org_id))?;
    let mut followed = all(&app).await.map_err(OrgRefusal::from)?;
    followed.retain(|of| of.org_id == org_id && is_for(&asker, of));
    followed.sort_by_key(|of| of.since_ms);
    let mut limits = limit::all(&app).await.map_err(OrgRefusal::from)?;
    limits.retain(|limit| limit.org_id == org_id);
    let limit = |of: &Subscription| limits.iter().find(|limit| limit.agent_id == of.agent_id);
    let rows: Vec<Value> = followed.iter().map(|of| row(&app, of, limit(of))).collect();
    Ok(Json(json!({ "org_id": org_id, "subscriptions": rows })))
}

fn is_for(asker: &Asker, of: &Subscription) -> bool {
    asker
        .0
        .agent_id()
        .is_none_or(|agent_id| agent_id == of.agent_id)
}

/// The agent that is named, and where none is the one that asks.
pub(super) fn named(
    app: &App,
    itself: Option<&Arc<Member>>,
    session: &str,
) -> Result<Arc<Member>, OrgRefusal> {
    if session.is_empty() {
        let why = "Say which agent it is about (session).";
        let itself = itself.cloned();
        return itself.ok_or_else(|| OrgRefusal::new(400, "session_required", why));
    }
    app.member(session).ok_or_else(|| {
        OrgRefusal::new(
            404,
            "agent_not_found",
            format!("There is no agent {session}."),
        )
    })
}

/// Who is to follow something: whoever asks, or the agent that the owner names.
fn whom(app: &App, asker: &Asker, session: &str) -> Result<Arc<Member>, OrgRefusal> {
    let itself = asker.agent(app);
    let named = named(app, itself.as_ref(), session)?;
    if itself.is_some_and(|itself| itself.record.agent_id != named.record.agent_id) {
        let why = "An agent has itself follow something, and no other: ask that one, or the owner.";
        return Err(OrgRefusal::new(403, "owner_only", why));
    }
    Ok(named)
}

fn one_thing() -> OrgRefusal {
    let why = "Say one thing to follow: an artifact (artifact_id), a room (room_id), or what is \
               published under a scope (scope).";
    OrgRefusal::new(400, "nothing_to_follow", why)
}

/// What a request names. `None`: nothing.
pub(super) fn what(
    artifact_id: &str,
    room_id: &str,
    scope: &str,
) -> Result<Option<To>, OrgRefusal> {
    let named = [artifact_id, room_id, scope].map(str::trim);
    let to = match named.map(|named| Some(named).filter(|named| !named.is_empty())) {
        [None, None, None] => return Ok(None),
        [Some(id), None, None] => To::Artifact(id.to_owned()),
        [None, Some(id), None] if rooms::valid_room_id(id) => To::Room(id.to_owned()),
        [None, Some(_), None] => return Err(rooms::no_such_room()),
        [None, None, Some(scope)] => To::scope(scope).ok_or_else(|| {
            let why = "A scope is \"org\" or \"group:\" and the name of a group.";
            OrgRefusal::new(400, "invalid_scope", why)
        })?,
        _ => return Err(one_thing()),
    };
    Ok(Some(to))
}

/// `POST /orgs/{org_id}/subscriptions` `{artifact_id | room_id | scope, session, brief}`: has an
/// agent follow something from here on. Each change of it by others wakes the agent, in a turn that
/// has nothing to act with. One that is followed already takes the new brief, and keeps what it
/// has seen.
async fn subscribe(
    State(app): State<App>,
    Path(org_id): Path<String>,
    asker: Asker,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    asker.may(&app, Wants::Out(&org_id))?;
    let asked = fields(&body)?;
    let agent = whom(&app, &asker, &text(&asked, "session"))?;
    let org = org_of(&app, &org_id)?;
    rooms::may_sit(&app, &agent.record, &org_id)?;
    let of = org.clone();
    if !beside(move || of.card()).await?.refs {
        return Err(OrgRefusal::outdated().into());
    }
    let [artifact_id, room_id, scope] =
        ["artifact_id", "room_id", "scope"].map(|name| text(&asked, name));
    let named = what(&artifact_id, &room_id, &scope)?.ok_or_else(one_thing)?;
    let to = there(&app, &org, &agent, named).await?;
    let brief = asked.get("brief").filter(|brief| !brief.is_null());
    let brief = brief.map(|_| text(&asked, "brief"));
    let agent_id = &agent.record.agent_id;
    let listed = artifacts::outside(&org).await?;
    let known = artifacts::under(&app, &org, agent_id, &to, &listed).await?;
    let new = Subscription::new(&org_id, agent_id, to, app.clock.now_ms());
    let of = begin(&app, new, &known, brief)
        .await
        .map_err(OrgRefusal::from)?;
    // What was made while it began was told to nobody. Where that cannot be asked now, it is when
    // the organization is listened to again.
    if let Ok(listed) = artifacts::outside(&org).await {
        let _ = catches_up(&app, &org, &of, Some(&listed)).await;
    }
    let limit = limit::of(&app, &org_id, agent_id)
        .await
        .map_err(OrgRefusal::from)?;
    let row = row(&app, &of, Some(&limit));
    Ok(Json(
        json!({ "ok": true, "org_id": org_id, "subscription": row }),
    ))
}

/// What an agent is to follow, where it may read it, by the id it has there.
pub(super) async fn there(
    app: &App,
    org: &Arc<Membership>,
    agent: &Member,
    to: To,
) -> Result<To, OrgRefusal> {
    let record = &agent.record;
    match to {
        To::Artifact(id) => {
            let there = artifacts::open_to(app, org, &record.agent_id, &id).await?;
            let id = there.as_ref().and_then(|there| there["id"].as_str());
            let id = id.and_then(clarp_org::artifact_id).ok_or_else(|| {
                let why = "There is no such artifact in the organization.";
                OrgRefusal::new(404, "artifact_not_found", why)
            })?;
            Ok(To::Artifact(id))
        }
        To::Room(room_id) => {
            let org_id = org.org_id();
            if rooms::seat_in(app, &org_id, &room_id, &record.agent_id)
                .await?
                .is_none()
            {
                let why = format!(
                    "{} does not sit in this room. Have it sit there first: pod-admin org room \
                     join --org {org_id} --room {room_id} --session {}.",
                    record.persona, record.session
                );
                return Err(OrgRefusal::new(409, "not_in_room", why));
            }
            Ok(To::Room(room_id))
        }
        To::Scope(_) => Ok(to),
    }
}

/// `DELETE /orgs/{org_id}/subscriptions/{id}`: it is not followed any more.
async fn unsubscribe(
    State(app): State<App>,
    Path((org_id, id)): Path<(String, String)>,
    asker: Asker,
) -> Result<Json<Value>, ApiError> {
    asker.may(&app, Wants::Out(&org_id))?;
    let of = one(&app, &id).await.map_err(OrgRefusal::from)?;
    let of = of
        .filter(|of| of.org_id == org_id && is_for(&asker, of))
        .ok_or_else(|| {
            let why = "There is no such subscription. List them: pod-admin org subscriptions.";
            OrgRefusal::new(404, "subscription_not_found", why)
        })?;
    end(&app, |one| one.id == of.id)
        .await
        .map_err(OrgRefusal::from)?;
    Ok(Json(json!({ "ok": true, "org_id": org_id, "id": of.id })))
}
