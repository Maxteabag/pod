//! What a member says of transcription once and for all. It is asked once, and it is theirs to
//! change at any time.
use crate::consent::{Answer, TEXT_VERSION};
use crate::store::{self, current_terms, Offer};
use crate::watch::reconsider;
use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use org_core::auth::Session;
use org_core::calls::Locality;
use org_core::{now_ms, ApiError, AppState};
use rusqlite::{params, Connection};
use serde::Deserialize;
use serde_json::{json, Value};

pub(crate) fn router() -> Router<AppState> {
    Router::new().route("/v1/me/transcription-consent", get(read).put(answer))
}

fn described(conn: &Connection, state: &AppState, user_id: &str) -> Result<Value, ApiError> {
    let Offer {
        terms,
        reason,
        locality,
    } = store::offer(conn, state, &[user_id])?;
    let latest = store::standing(conn, user_id)?;
    let text_version = latest
        .as_ref()
        .map_or(TEXT_VERSION, |latest| latest.text_version);
    // One that does not hold any more is as if they had never been asked.
    let holds = latest.filter(|latest| match current_terms(state) {
        Some(current) => latest.holds(current),
        None => latest.text_version == TEXT_VERSION,
    });
    let answer = holds.as_ref().and_then(|latest| latest.answer);
    Ok(json!({
        "answer": answer.map(Answer::as_str),
        "text_version": text_version,
        "current_text_version": TEXT_VERSION,
        "locality": locality.map(Locality::as_str),
        "answered_at": holds.filter(|_| answer.is_some()).map(|latest| latest.answered_at),
        "available": terms.is_some(),
        "reason": reason,
    }))
}

async fn read(State(state): State<AppState>, session: Session) -> Result<Json<Value>, ApiError> {
    let said = session.read(&state.db, |conn, who| {
        let who = Session::require_person(who)?;
        described(conn, &state, &who.user_id)
    })?;
    Ok(Json(said))
}

#[derive(Deserialize)]
struct AnswerRequest {
    answer: String,
    text_version: i64,
}

async fn answer(
    State(state): State<AppState>,
    session: Session,
    Json(req): Json<AnswerRequest>,
) -> Result<Json<Value>, ApiError> {
    let (said, errands) = session.write(&state.db, |conn, who| {
        let who = Session::require_person(who)?;
        let answer = Answer::parse(&req.answer).ok_or_else(|| {
            ApiError::bad_request("invalid_answer", "answer is 'always', 'ask' or 'off'")
        })?;
        if req.text_version != TEXT_VERSION {
            return Err(ApiError::conflict(
                "consent_text_outdated",
                "another text is current; show that one and ask again",
            ));
        }
        conn.execute(
            "INSERT INTO transcription_consents (user_id, answer, text_version, locality,
                                                 answered_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                who.user_id,
                answer.as_str(),
                TEXT_VERSION,
                current_terms(&state).map(|terms| terms.locality.as_str()),
                now_ms()
            ],
        )?;
        let errands = reconsider(conn, &state, &who.user_id)?;
        Ok((described(conn, &state, &who.user_id)?, errands))
    })?;
    state.org_events.send_replace(());
    errands.begin(&state);
    Ok(Json(said))
}
