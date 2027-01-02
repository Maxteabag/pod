//! An agent that uses an app of its owner changes there what they leave to their agents, and
//! nothing else. That is asked here, in front of every route: a new one goes by `decide` until
//! somebody has said in this file what it goes by.
use crate::members::Session;
use axum::body::{to_bytes, Body};
use axum::extract::{FromRequestParts, MatchedPath, Request, State};
use axum::http::header::CONTENT_LENGTH;
use axum::http::request::Parts;
use axum::http::{Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use org_core::acts::{self, ByAgent, ThisRequest};
use org_core::settings::{Setting, CALL, DECIDE, SEAT, SHARE};
use org_core::{act_cards, canonical_json_bytes, sha256_hex, ApiError, AppState};
use serde_json::{json, Value};

/// What its owner has to leave to their agents for this. `None`: it is not asked here.
fn act(method: &Method, route: &str) -> Option<&'static Setting> {
    Some(match (method.as_str(), route) {
        // Whom it is for, or whose words they are, stands in the request, and the route asks.
        ("POST", "/v1/artifacts" | "/v1/rooms/{id}/messages")
        | ("PUT", "/v1/artifacts/{id}/sharing") => return None,
        // Nobody sees a file before a message or an artifact names it.
        (_, "/v1/media" | "/v1/media/uploads" | "/v1/media/uploads/{id}") => return None,
        // It keeps agents from going on, and whoever is in a room may do that.
        ("POST", "/v1/rooms/{id}/stop") => return None,
        // The app itself says what it shows, and stays signed in.
        ("POST", "/v1/calls/{id}/sign" | "/v1/auth/refresh") => return None,
        ("POST", "/v1/artifacts/{id}/copies") => &SHARE,
        // To be recorded is a yes of theirs, and the route asks about that. A no goes through whoever
        // says it, for nothing may keep a recording going.
        ("POST", "/v1/calls/{id}/consent") => return None,
        ("POST", "/v1/rooms/{id}/calls") => &CALL,
        (_, route) if route.starts_with("/v1/calls/{id}") => &CALL,
        (_, route) if route.starts_with("/v1/rooms/{id}/agents") => &SEAT,
        _ => &DECIDE,
    })
}

/// What may open a lasting way in, or reach the agents of everybody, which the route says. Then an
/// agent on a Host has to have its owner's yes to the very request, so these are told from each other.
const LASTING: [(&str, &str); 16] = [
    ("POST", "/v1/invites"),
    ("PATCH", "/v1/users/{id}"),
    ("POST", "/v1/groups/{slug}/members"),
    ("PUT", "/v1/auth/oidc/config"),
    ("POST", "/v1/auth/scim/token"),
    ("POST", "/v1/managed-hosts"),
    ("POST", "/v1/runners"),
    ("PATCH", "/v1/me/settings"),
    ("PATCH", "/v1/me/hosts/{id}"),
    ("PUT", "/v1/policies/org"),
    ("PUT", "/v1/groups/{slug}/policy"),
    ("PUT", "/v1/routing/org"),
    ("PUT", "/v1/groups/{slug}/routing"),
    ("PUT", "/v1/connectors/{id}"),
    ("POST", "/v1/connectors/{id}"),
    ("POST", "/v1/connectors/{id}/{action}"),
];
/// As much as axum takes in for a request of these.
const MOST: usize = 2 * 1024 * 1024;

/// What an administrator also changes for everybody from a Host of theirs. An agent there does it
/// in their place, as in their app. Everything else a Host does as itself, or the route asks.
fn is_for_everybody(route: &str) -> bool {
    matches!(
        route,
        "/v1/mcp/servers"
            | "/v1/mcp/servers/{id}"
            | "/v1/org/artifact-types"
            | "/v1/org/artifact-types/{type_id}"
            | "/v1/skills"
            | "/v1/skills/{id}"
    )
}

pub(crate) async fn ask(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let route = request.extensions().get::<MatchedPath>().cloned();
    let (mut parts, body) = request.into_parts();
    let route = route.as_ref().filter(|_| !parts.method.is_safe());
    let route = route.map(MatchedPath::as_str);
    let act = route.and_then(|route| Some((route, act(&parts.method, route)?)));
    if let Some((route, act)) = act {
        if ByAgent::of(&parts.headers)?.is_some() {
            // Whether somebody is signed in at all is for the route to say.
            if let Ok(session) = Session::from_request_parts(&mut parts, &state).await {
                let is_on_host = state.db.with_conn(|conn| match session.principal(conn) {
                    Ok(who) if is_for_everybody(route) => {
                        acts::owner(conn, &who, act).map(|_| false)
                    }
                    Ok(who) => acts::in_app(conn, &who, act).map(|()| who.host_id.is_some()),
                    Err(refusal) if refusal.status.is_client_error() => Ok(false),
                    Err(err) => Err(err),
                })?;
                if is_on_host && LASTING.contains(&(parts.method.as_str(), route)) {
                    return with_a_yes(&state, parts, body, next).await;
                }
            }
        }
    }
    Ok(next.run(Request::from_parts(parts, body)).await)
}

/// Where the route wants the owner's yes to this very request, the question is put before them, and
/// the Host is told by which card. After the yes the same request goes through.
async fn with_a_yes(
    state: &AppState,
    mut parts: Parts,
    body: Body,
    next: Next,
) -> Result<Response, ApiError> {
    let body = to_bytes(body, MOST).await.map_err(|_| {
        let message = "the request is too large";
        ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "too_large", message)
    })?;
    let said: Value = serde_json::from_slice(&body).unwrap_or_default();
    let (method, path) = (parts.method.as_str(), parts.uri.path());
    let this = canonical_json_bytes(&json!([method, path, said]));
    parts.extensions.insert(ThisRequest(sha256_hex(&this)));
    let session = Session::from_request_parts(&mut parts, state).await?;
    let request = Request::from_parts(parts, Body::from(body));
    let (mut head, body) = next.run(request).await.into_parts();
    if head.status != StatusCode::FORBIDDEN {
        return Ok(Response::from_parts(head, body));
    }
    let body = to_bytes(body, MOST).await.unwrap_or_default();
    let mut refusal: Value = serde_json::from_slice(&body).unwrap_or_default();
    if refusal["error"] != act_cards::REQUIRED {
        return Ok(Response::from_parts(head, Body::from(body)));
    }
    let card = state.db.write(|conn| {
        let who = session.principal(conn)?;
        act_cards::open(conn, &state.org_id, &who, &refusal)
    })?;
    state.org_events.send_replace(());
    for name in ["approval_id", "expires_in"] {
        refusal[name] = card[name].clone();
    }
    head.headers.remove(CONTENT_LENGTH);
    Ok((head, Json(refusal)).into_response())
}
