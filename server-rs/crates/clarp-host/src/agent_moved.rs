//! The administrator's move mark. The agent's own actor serializes it with admission.
//!
//! What the agent has in its organizations goes along with it ([`crate::org::rooms::moves`]). Each
//! of the two Hosts is asked for its part of that by whoever moves the agent, and the way there and
//! the way back are the same: the one that the agent leaves marks it, lets go of what it has there
//! and answers what that was, and the other one is given that with the mark taken back.

use std::collections::BTreeMap;

use axum::{
    Extension, Json, Router,
    body::Bytes,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use clarp_kernel::{agent_moves::Target, python};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::edge::{ApiError, App, Principal};
use crate::org::rooms::{self, moves};
use crate::own_device;
use crate::pairing::Scope;

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/agent-moved", post(set))
        .route("/agents/places", get(places))
}

/// `POST /agent-moved` `{session, moved_to, hosts?, along?}`: an agent went to another Host
/// (`moved_to` `{host, id}`), or lives here (`null`).
///
/// With `hosts`, what the other Host is known by at each organization that both are in as the same
/// person, what the agent has there goes along: the answer says it as `places`. `along` is what the
/// other Host has of the agent, or what it let go of for this one.
async fn set(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    caller: Option<Extension<crate::edge::ToolCaller>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    if principal.is_agent_request(&headers) {
        let who = crate::edge::format_agent_caller(caller.as_deref());
        eprintln!("clarp-host: agent request: POST /agent-moved ({who})");
    }
    full_access(&principal)?;
    let bad = |why| ApiError::new(StatusCode::BAD_REQUEST, why);
    let Value::Object(fields) = serde_json::from_slice(&body).map_err(|_| bad("bad json"))? else {
        return Err(bad("bad json"));
    };
    let hosts: Option<BTreeMap<String, String>> = told_in(&fields, "hosts")?;
    let along: Option<moves::Along> = told_in(&fields, "along")?;
    if hosts.is_some() || along.is_some() {
        whoever_moves(&app, &principal, &headers).await?;
    }
    let session = crate::edge::body_text(&fields, "session")?;
    let Some(target) = fields.get("moved_to").filter(|_| !session.is_empty()) else {
        return Err(bad("session and moved_to required"));
    };
    let member = app
        .anyone(session)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "no such agent"))?;
    let to = match target {
        Value::Null => None,
        Value::Object(fields) => {
            let read = |key: &str| {
                let name = format!("moved_to.{key}");
                let text = fields
                    .get(key)
                    .filter(|value| python::truthy(value))
                    .map(|value| {
                        value
                            .as_str()
                            .map_or_else(|| python::repr(value), str::to_owned)
                    })
                    .unwrap_or_default();
                let text = python::strip(&text);
                if text.is_empty() {
                    Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        format!("{name} required"),
                    ))
                } else if text.chars().count() > 200 {
                    Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        format!("{name} too long"),
                    ))
                } else {
                    Ok(text.to_owned())
                }
            };
            Some(Target {
                host: read("host")?,
                id: read("id")?,
            })
        }
        _ => return Err(bad("moved_to must be {host, id} or null")),
    };
    let agent_id = &member.record.agent_id;
    let (goes, takes_along) = (to.is_some(), hosts.is_some());
    // What is written down before the mark changes is done also where this Host stops right after
    // it. An agent that went elsewhere before is not moved by this: the mark refuses it below.
    let stands = member
        .agent
        .view()
        .status
        .moved
        .as_ref()
        .map(|mark| mark.to.clone());
    match hosts {
        Some(hosts) if goes && (stands.is_none() || stands == to) => {
            moves::goes_to(&app, agent_id, hosts, along).await?;
        }
        _ if !goes => moves::comes(&app, agent_id, along).await?,
        _ => {}
    }
    let receipt = member.agent.set_move(to).await?;
    let mut answer = json!({
        "ok": true, "session": member.record.session, "changed": receipt.changed, "moved": receipt.moved,
    });
    if !goes {
        moves::lives_here(&app, agent_id).await?;
        if receipt.changed {
            rooms::is_back(&app, agent_id).await;
        }
    } else if takes_along {
        answer["places"] = moves::goes(&app, agent_id).await.map_err(ApiError::from)?;
    }
    Ok(Json(answer))
}

fn full_access(principal: &Principal) -> Result<(), ApiError> {
    match principal {
        Principal::Device {
            scope: Scope::Limited,
            ..
        } => Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "full device access required",
        )),
        _ => Ok(()),
    }
}

/// What an agent remembers of its rooms, and where it shares what it made, goes from one Host of
/// the owner's to the other by the hand of whoever moves it. No agent is told it or says it, in no
/// turn and by no app that it uses. Nor does a device that one paired, before its owner has said
/// that it is theirs: no app asks for this by itself, so they are asked that where one does.
pub(crate) async fn whoever_moves(
    app: &App,
    principal: &Principal,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    full_access(principal)?;
    let by_them = crate::edge::is_owner_reader(principal, headers);
    if let Some(device) = own_device::not_theirs_yet(app, principal).filter(|_| by_them) {
        return Err(own_device::refused(app, &device).await.into());
    }
    match by_them && principal.connector_owner(app) {
        true => Ok(()),
        false => Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "An agent's places go along as part of its move (clarp-host import), and are told to no agent.",
        )),
    }
}

/// What the other Host told of itself or of the agent.
fn told_in<T: serde::de::DeserializeOwned>(
    fields: &Map<String, Value>,
    what: &str,
) -> Result<Option<T>, ApiError> {
    let told = fields.get(what).cloned().unwrap_or_default();
    serde_json::from_value(told).map_err(|why| {
        let why = format!("{what} is not what a Host tells of it: {why}");
        ApiError::new(StatusCode::BAD_REQUEST, why)
    })
}

#[derive(Debug, Deserialize)]
struct WhoseQuery {
    #[serde(default)]
    session: Option<String>,
}

/// `GET /agents/places?session=`: what this Host is known by at the organizations that the agent
/// works for (`at`), and what the agent has there (`along`). Of one that is away: what it took along,
/// and what stayed here (`stays`). Without an agent: what this Host is known by at all of its
/// organizations.
async fn places(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Query(whose): Query<WhoseQuery>,
) -> Result<Json<Value>, ApiError> {
    whoever_moves(&app, &principal, &headers).await?;
    let Some(session) = &whose.session else {
        return Ok(Json(json!({ "at": moves::known_at(&app, None).await })));
    };
    let member = app
        .anyone(session.trim())
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "no such agent"))?;
    let mut told = moves::along(&app, &member.record.agent_id).await?;
    told["at"] = moves::known_at(&app, Some(&member)).await;
    Ok(Json(told))
}
