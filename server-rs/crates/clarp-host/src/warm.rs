//! `POST /agents/{session}/warm` (feature `agent_warm_on_intent`): an app says that its user began
//! to write to an agent, and the agent's lane is started for the message to come
//! ([`crate::agent::Warm`]).
//!
//! It takes no body. What the user writes is theirs until they send it: a request that carries
//! anything is refused, and nothing of it is read further, kept or said in the log.

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Extension, Json, Router};
use serde_json::{Value, json};

use crate::edge::{ApiError, App, Principal};

pub(crate) fn routes() -> Router<App> {
    Router::new().route("/agents/{session}/warm", post(warm))
}

/// Whether a body holds nothing: none, or an empty object, which is what a request without a
/// length is read as (`edge::guards`).
fn empty(body: &[u8]) -> bool {
    let body = body.trim_ascii();
    body.is_empty() || body == b"{}"
}

async fn warm(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Path(session): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let reader = if principal.is_agent_request(&headers) {
        Some(
            crate::controls::personal_turn(&app, &principal, &headers)
                .await?
                .ok_or_else(|| ApiError::new(StatusCode::FORBIDDEN, "owner_only"))?,
        )
    } else {
        None
    };
    if !empty(&body) {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "body_not_allowed"));
    }
    let member = app
        .member(session.trim())
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "agent not found"))?;
    if let Some(by) = &reader
        && (member.record.org_id.is_some() || !crate::bound_privacy::may_read(by, &member.record))
    {
        return Err(crate::bound_privacy::words_refused(&member.record.persona));
    }
    if let Some(summary) = app.lockdown.blocked_for_session_for_caller(
        app.clock.now_ms(),
        &member.record.session,
        principal.device_id(),
    ) {
        return Err(crate::lockdown::locked_api_error(&summary));
    }
    let warm = member.agent.warm().await?;
    if let Some(by) = &reader {
        crate::admin_tool::activity::note(&app, by, "agent warm", Some(&member.record.agent_id))
            .await;
    }
    let mut answer = json!({"ok": true, "warming": warm.reason().is_none()});
    if let Some(reason) = warm.reason() {
        answer["reason"] = json!(reason);
    }
    Ok(Json(answer))
}

#[cfg(test)]
mod tests {
    use super::empty;

    #[test]
    fn only_a_body_with_nothing_in_it_is_taken() {
        for body in ["", " \n", "{}", " {} "] {
            assert!(empty(body.as_bytes()), "{body:?}");
        }
        for body in [
            "{\"text\":\"hi\"}",
            "hi",
            "[]",
            "null",
            "{ \"draft\": \"\" }",
        ] {
            assert!(!empty(body.as_bytes()), "{body:?}");
        }
    }
}
