//! One-off messages on the sender's profile. A terminal wake without a
//! sender belongs to the local agent it wakes. Keep the cron API unchanged.

use axum::Json;
use axum::extract::{Extension, Query, State};
use axum::http::{HeaderMap, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};

use super::manage;
use crate::bound_privacy::{self, Reader};
use crate::edge::{ApiError, App, Principal};

async fn reader(app: &App, principal: &Principal, headers: &HeaderMap) -> Result<Reader, ApiError> {
    let reader = bound_privacy::reader_of(app, Some(principal), headers).await?;
    match reader {
        Reader::Owner if !principal.is_agent_request(headers) && principal.connector_owner(app) => {
            Ok(reader)
        }
        Reader::Agent { .. } => Ok(reader),
        _ => Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "A verified agent turn or owner is required",
        )),
    }
}

#[derive(Deserialize)]
pub(crate) struct Profile {
    session: String,
}

pub(crate) async fn list(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Query(profile): Query<Profile>,
) -> Result<Json<Value>, ApiError> {
    let by = reader(&app, &principal, &headers).await?;
    let member = app
        .anyone(&profile.session)
        .filter(|m| {
            bound_privacy::may_read(&by, &m.record)
                && (by == Reader::Owner
                    || (crate::controls::personal(&app, &by) && m.record.org_id.is_none())
                    || by.agent_id() == Some(m.record.agent_id.as_str()))
        })
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Unknown agent"))?;
    manage::list(&app, &by, Some(&member.record.session))
        .await
        .map(Json)
        .map_err(|why| ApiError::new(StatusCode::SERVICE_UNAVAILABLE, why))
}

#[derive(Deserialize)]
pub(crate) struct Cancellation {
    id: String,
}

pub(crate) async fn cancel(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Json(input): Json<Cancellation>,
) -> Result<Json<Value>, ApiError> {
    let by = reader(&app, &principal, &headers).await?;
    let result = manage::remove(&app, &by, &input.id).await;
    match result.exit {
        0 => Ok(Json(json!({"removed":input.id}))),
        4 => Err(ApiError::new(StatusCode::CONFLICT, result.stderr.trim())),
        _ => Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            result.stderr.trim(),
        )),
    }
}
