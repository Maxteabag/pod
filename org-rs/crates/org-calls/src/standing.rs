//! What a member says of transcription once and for all. To join below the text that says what it
//! is counts as the yes. Whoever has not seen that text is asked once, and everybody may change
//! their answer at any time.
use crate::consent::{Answer, Terms, TEXT_VERSION};
use crate::store::{self, current_terms, Offer};
use crate::watch::reconsider;
use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use org_core::auth::Session;
use org_core::calls::Locality;
use org_core::settings::DECIDE;
use org_core::{acts, now_ms, ApiError, AppState, DeviceKind, Principal};
use rusqlite::{params, Connection};
use serde::Deserialize;
use serde_json::{json, Value};

pub(crate) fn router() -> Router<AppState> {
    Router::new().route("/v1/me/transcription-consent", get(read).put(answer))
}

/// What somebody is told who is not a member yet. `None`: no call of this organization is made into
/// text, and so there is nothing to say of it.
pub fn at_the_door(conn: &Connection, state: &AppState) -> Result<Option<Terms>, ApiError> {
    Ok(store::offer(conn, state, &[])?.terms)
}

/// Keeps the yes of somebody who has just joined. `shown` is the number of the text that their app
/// says it showed above the button. Whatever it says, it keeps nobody from joining.
pub fn joined(
    conn: &Connection,
    state: &AppState,
    user_id: &str,
    kind: DeviceKind,
    shown: Option<&Value>,
) -> Result<(), ApiError> {
    let Some(terms) = at_the_door(conn, state)? else {
        return Ok(());
    };
    if kind != DeviceKind::App || shown.and_then(Value::as_i64) != Some(terms.text_version) {
        return Ok(());
    }
    // Whoever was here before signs in with a code that went to an administrator. That is not
    // joining, and nobody answers for somebody else. A guest calls nobody.
    let joins: bool = conn.query_row(
        "SELECT role != 'external_guest'
             AND (SELECT count(*) FROM devices WHERE user_id = users.id) = 1
         FROM users WHERE id = ?1",
        [user_id],
        |row| row.get(0),
    )?;
    if joins {
        keep(conn, user_id, Answer::Always, TEXT_VERSION, Some(terms))?;
    }
    Ok(())
}

/// `text_version` is the text that they had before them, and `terms` what it was about. `None`:
/// nothing that could be agreed to.
fn keep(
    conn: &Connection,
    user_id: &str,
    answer: Answer,
    text_version: i64,
    terms: Option<Terms>,
) -> Result<(), ApiError> {
    conn.execute(
        "INSERT INTO transcription_consents (user_id, answer, text_version, locality, answered_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            user_id,
            answer.as_str(),
            text_version,
            terms.map(|terms| terms.locality.as_str()),
            now_ms()
        ],
    )?;
    Ok(())
}

fn described(conn: &Connection, state: &AppState, who: &Principal) -> Result<Value, ApiError> {
    let Offer {
        terms,
        mut reason,
        locality,
    } = store::offer(conn, state, &[&who.user_id])?;
    // What the organization does with calls is of no matter to somebody who calls nobody.
    if who.is_external_guest() {
        reason = Some("not_for_guests");
    }
    let latest = store::standing(conn, &who.user_id)?;
    let text_version = latest
        .as_ref()
        .map_or(TEXT_VERSION, |latest| latest.text_version);
    // One that does not count any more is as if they had never been asked.
    let counts = latest.filter(|latest| match current_terms(state) {
        Some(current) => latest.counts(current),
        None => latest.answer == Some(Answer::Off) || latest.text_version == TEXT_VERSION,
    });
    let answer = counts.as_ref().and_then(|latest| latest.answer);
    Ok(json!({
        "answer": answer.map(Answer::as_str),
        "text_version": text_version,
        "current_text_version": TEXT_VERSION,
        "locality": locality.map(Locality::as_str),
        "answered_at": counts.filter(|_| answer.is_some()).map(|latest| latest.answered_at),
        "available": terms.is_some() && reason.is_none(),
        "reason": reason,
    }))
}

async fn read(State(state): State<AppState>, session: Session) -> Result<Json<Value>, ApiError> {
    let said = session.read(&state.db, |conn, who| {
        let who = Session::require_person(who)?;
        described(conn, &state, &who)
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
        match answer {
            Answer::Always => acts::only_if_asked(conn, &who, &DECIDE)?,
            Answer::Ask | Answer::Off => acts::in_app(conn, &who, &DECIDE)?,
        }
        if req.text_version != TEXT_VERSION && answer != Answer::Off {
            return Err(ApiError::conflict(
                "consent_text_outdated",
                "another text is current; show that one and ask again",
            ));
        }
        let terms = current_terms(&state);
        keep(conn, &who.user_id, answer, req.text_version, terms)?;
        let errands = reconsider(conn, &state, &who.user_id)?;
        Ok((described(conn, &state, &who)?, errands))
    })?;
    state.org_events.send_replace(());
    errands.begin(&state);
    Ok(Json(said))
}
