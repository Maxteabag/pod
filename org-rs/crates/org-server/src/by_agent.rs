//! An agent that uses an app of its owner changes there what they leave to their agents, and
//! nothing else. That is asked here, in front of every route: a new one goes by `decide` until
//! somebody has said in this file what it goes by.
use crate::members::Session;
use axum::extract::{FromRequestParts, MatchedPath, Request, State};
use axum::http::Method;
use axum::middleware::Next;
use axum::response::Response;
use org_core::acts::{self, ByAgent};
use org_core::settings::{Setting, CALL, DECIDE, SEAT, SHARE};
use org_core::{ApiError, AppState};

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
        // To be recorded is a yes of theirs, and no part of the call.
        ("POST", "/v1/calls/{id}/consent") => &DECIDE,
        ("POST", "/v1/rooms/{id}/calls") => &CALL,
        (_, route) if route.starts_with("/v1/calls/{id}") => &CALL,
        (_, route) if route.starts_with("/v1/rooms/{id}/agents") => &SEAT,
        _ => &DECIDE,
    })
}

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
                state.db.with_conn(|conn| match session.principal(conn) {
                    Ok(who) if is_for_everybody(route) => acts::owner(conn, &who, act).map(|_| ()),
                    Ok(who) => acts::in_app(conn, &who, act),
                    Err(refusal) if refusal.status.is_client_error() => Ok(()),
                    Err(err) => Err(err),
                })?;
            }
        }
    }
    Ok(next.run(Request::from_parts(parts, body)).await)
}
