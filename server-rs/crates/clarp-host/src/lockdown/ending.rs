//! The end of a Lockdown before its time.
//!
//! The lock is what the owner holds themselves to, so their own apps are refused. An agent ends
//! it, in its own name, when the owner asks one to: the Host's log and the answer say which.

use std::sync::atomic::Ordering;

use axum::Json;
use axum::extract::{Extension, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::json;

use super::routes::map_store_error;
use super::store::StoreError;
use super::{Desk, LockdownSummary, broadcast_changed};
use crate::controls::owner_or_agent;
use crate::edge::{ApiError, App, Principal};

impl Desk {
    fn end(&self, now_ms: i64) -> Result<LockdownSummary, StoreError> {
        let store = self
            .store
            .lock()
            .map_err(|_| StoreError::Db("lockdown store poisoned".to_string()))?;
        let row = store.end(now_ms)?;
        self.cached_until_ms.store(row.until_ms, Ordering::Release);
        self.revision.fetch_add(1, Ordering::AcqRel);
        self.wake.notify_one();
        Ok(LockdownSummary::from_row(&row, now_ms, None))
    }
}

/// `DELETE /lockdown`, `POST /lockdown/unlock`, `/lockdown/cancel` and `/lockdown/stop`.
/// Answers the document of `GET /lockdown` with `ended_by`, `409` where none is on, and the
/// owner's apps `403 lockdown_cannot_be_cancelled`.
pub(super) async fn end_lockdown(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let now_ms = app.clock.now_ms();
    let refusal = || {
        let summary = app.lockdown.summary(now_ms);
        let why = "An app cannot end a lockdown before its time; an agent can when asked to";
        let body = json!({
            "ok": false,
            "error": "lockdown_cannot_be_cancelled",
            "message": why,
            "active": summary.active,
            "until_ms": summary.until_ms,
            "remaining_seconds": summary.remaining_seconds,
        });
        ApiError::custom(StatusCode::FORBIDDEN, why, body)
    };
    let what = "end the lockdown";
    let by = owner_or_agent(&app, &principal, &headers, what, false, refusal).await?;
    let failed = |why| map_store_error(why, now_ms);
    let summary = app.lockdown.end(now_ms).map_err(failed)?;
    broadcast_changed(&app, &summary, now_ms);
    let document = app.lockdown.document_for_caller(now_ms, None);
    let mut answer = json!(document.map_err(failed)?);
    answer["ended_by"] = json!(by);
    Ok(Json(answer).into_response())
}
