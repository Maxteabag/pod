//! An agent on a Host of the member's asks for a new device of theirs. The question lets nobody in.
//! It comes up in the member's apps, and whoever says yes there does what it is about by the routes
//! that do it: an app shows a code, or approves the one that a computer shows. The agent hears
//! whether it was yes or no.
use super::device_codes::{check_name, require_leave};
use super::waiting_computer;
use crate::members::Session;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use org_core::events::record_me_updated;
use org_core::settings::DECIDE;
use org_core::{acts, hosts, now_ms, record_audit, ApiError, AppState};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::Deserialize;
use serde_json::{json, Value};

/// For how long a question is open.
const TTL_MS: i64 = 10 * 60 * 1000;
/// For how long after that it is still told what became of it.
const TOLD_MS: i64 = 60 * 60 * 1000;

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/me/devices/asks", get(list).post(ask))
        .route("/v1/me/devices/asks/{id}", get(look))
        .route("/v1/me/devices/asks/{id}/answer", post(answer))
}

/// What is to come in.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
enum Wanted {
    /// A phone, or another app. It gets a code.
    App { device_name: String },
    /// A computer, which shows one.
    Host { user_code: String },
}

struct Ask {
    id: String,
    user_id: String,
    host_id: String,
    by_agent: String,
    kind: String,
    name: String,
    user_code: Option<String>,
    asked_at: i64,
    expires_at: i64,
    answer: Option<String>,
}

impl Ask {
    const COLUMNS: &str = "id, user_id, host_id, by_agent, kind, name, user_code, asked_at,
         expires_at, answer";

    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            user_id: row.get(1)?,
            host_id: row.get(2)?,
            by_agent: row.get(3)?,
            kind: row.get(4)?,
            name: row.get(5)?,
            user_code: row.get(6)?,
            asked_at: row.get(7)?,
            expires_at: row.get(8)?,
            answer: row.get(9)?,
        })
    }

    fn load(conn: &Connection, id: &str) -> Result<Option<Self>, ApiError> {
        let sql = format!("SELECT {} FROM device_asks WHERE id = ?1", Self::COLUMNS);
        let found = conn.prepare_cached(&sql)?.query_row([id], Self::from_row);
        Ok(found.optional()?)
    }

    /// The Host that asks, as the member is told of it. `None`: the question is over, or this one
    /// does not work for them any more.
    fn host(&self, conn: &Connection) -> Result<Option<Value>, ApiError> {
        if self.answer.is_some() || self.expires_at <= now_ms() {
            return Ok(None);
        }
        hosts::serving(conn, &self.user_id, &self.host_id)
    }

    fn state(&self, conn: &Connection) -> Result<&str, ApiError> {
        Ok(match &self.answer {
            Some(answer) => answer,
            None if self.host(conn)?.is_some() => "open",
            None => "gone",
        })
    }
}

fn not_found() -> ApiError {
    ApiError::not_found("ask_not_found", "there is no such question")
}

async fn ask(
    State(state): State<AppState>,
    session: Session,
    Json(wanted): Json<Wanted>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let (status, ask) = state.db.write(|conn| {
        let who = session.principal(conn)?;
        let owner = acts::owner(conn, &who, &DECIDE)?;
        let by = owner.as_ref().and_then(|owner| owner.by.as_ref());
        // In an app somebody does it at once.
        let (Some(by), Some(host_id)) = (by, &who.host_id) else {
            return Err(ApiError::forbidden(
                "agent_required",
                "an agent asks this, on a Host that works for its owner",
            ));
        };
        let now = now_ms();
        let (kind, name, user_code, until) = match &wanted {
            Wanted::App { device_name } => {
                check_name(device_name)?;
                require_leave(conn)?;
                ("app", device_name.clone(), None, now + TTL_MS)
            }
            Wanted::Host { user_code } => {
                let computer = waiting_computer(conn, user_code)?;
                let until = computer.expires_at.min(now + TTL_MS);
                ("host", computer.name, Some(computer.user_code), until)
            }
        };
        let forgotten = now - TOLD_MS;
        conn.execute("DELETE FROM device_asks WHERE expires_at < ?1", [forgotten])?;
        let same: Option<String> = conn
            .query_row(
                "SELECT id FROM device_asks
                 WHERE user_id = ?1 AND host_id = ?2 AND by_agent = ?3 AND kind = ?4 AND name = ?5
                   AND user_code IS ?6 AND answer IS NULL AND expires_at > ?7",
                params![who.user_id, host_id, by.name, kind, name, user_code, now],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(id) = same {
            let ask = Ask::load(conn, &id)?.ok_or_else(not_found)?;
            return Ok((StatusCode::OK, ask));
        }
        let id = format!("dva_{}", uuid::Uuid::new_v4().simple());
        conn.execute(
            "INSERT INTO device_asks (id, user_id, host_id, by_agent, kind, name, user_code,
                                      asked_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                id,
                who.user_id,
                host_id,
                by.name,
                kind,
                name,
                user_code,
                now,
                until
            ],
        )?;
        record_me_updated(conn, &state.org_id, &who.user_id, "device_asks")?;
        record_audit(
            conn,
            Some(&who.user_id),
            "member.device_ask",
            &id,
            "success",
            &who.noting(json!({"kind": kind})),
        )?;
        let ask = Ask::load(conn, &id)?.ok_or_else(not_found)?;
        Ok((StatusCode::CREATED, ask))
    })?;
    state.org_events.send_replace(());
    let expires_in = (ask.expires_at - now_ms()).max(0) / 1000;
    let said = json!({"ask_id": ask.id, "state": "open", "expires_in": expires_in});
    Ok((status, Json(said)))
}

/// Those that are open, in an app of the member's.
async fn list(State(state): State<AppState>, session: Session) -> Result<Json<Value>, ApiError> {
    let asks = session.read(&state.db, |conn, who| {
        let person = Session::require_person(who)?;
        let sql = format!(
            "SELECT {} FROM device_asks WHERE user_id = ?1 ORDER BY asked_at, rowid",
            Ask::COLUMNS
        );
        let mut stmt = conn.prepare_cached(&sql)?;
        let all = stmt.query_map([&person.user_id], Ask::from_row)?;
        let mut open = Vec::new();
        for ask in all {
            let ask = ask?;
            if let Some(host) = ask.host(conn)? {
                open.push(json!({
                    "ask_id": ask.id,
                    "kind": ask.kind,
                    "name": ask.name,
                    "user_code": ask.user_code,
                    "by_agent": ask.by_agent,
                    "host_id": ask.host_id,
                    "host_name": host["name"],
                    "asked_at": ask.asked_at,
                    "expires_at": ask.expires_at,
                }));
            }
        }
        Ok(open)
    })?;
    Ok(Json(json!({"asks": asks})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    answer: String,
}

async fn answer(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
    Json(said): Json<Answer>,
) -> Result<Json<Value>, ApiError> {
    if !matches!(said.answer.as_str(), "yes" | "no") {
        let message = "answer is 'yes' or 'no'";
        return Err(ApiError::bad_request("invalid_answer", message));
    }
    state.db.write(|conn| {
        let person = session.person(conn)?;
        let ask = Ask::load(conn, &id)?.filter(|ask| ask.user_id == person.user_id);
        let ask = ask.ok_or_else(not_found)?;
        match ask.state(conn)? {
            "open" => {}
            "gone" => return Err(ApiError::gone("ask_expired", "this question is over")),
            before if before == said.answer => return Ok(()),
            _ => {
                let message = "another answer was given before";
                return Err(ApiError::conflict("ask_answered", message));
            }
        }
        conn.execute(
            "UPDATE device_asks SET answer = ?2 WHERE id = ?1",
            params![id, said.answer],
        )?;
        record_me_updated(conn, &state.org_id, &person.user_id, "device_asks")?;
        record_audit(
            conn,
            Some(&person.user_id),
            "member.device_ask_answer",
            &id,
            "success",
            &person.noting(json!({"answer": said.answer})),
        )?;
        Ok(())
    })?;
    state.org_events.send_replace(());
    Ok(Json(json!({"ask_id": id, "state": said.answer})))
}

/// The member let in the computer that shows this code. That was the yes to whoever asked for it.
pub(super) fn settle(
    conn: &Connection,
    org_id: &str,
    user_id: &str,
    user_code: &str,
) -> Result<(), ApiError> {
    let settled = conn.execute(
        "UPDATE device_asks SET answer = 'yes'
         WHERE user_id = ?1 AND user_code = ?2 AND answer IS NULL AND expires_at > ?3",
        params![user_id, user_code, now_ms()],
    )?;
    if settled > 0 {
        record_me_updated(conn, org_id, user_id, "device_asks")?;
    }
    Ok(())
}

/// What became of it, and nothing more, for the Host that asked.
async fn look(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let said = session.read(&state.db, |conn, who| {
        let ask = Ask::load(conn, &id)?
            .filter(|ask| ask.user_id == who.user_id && who.host_id.as_ref() == Some(&ask.host_id));
        let ask = ask.ok_or_else(not_found)?;
        Ok(json!({"ask_id": ask.id, "state": ask.state(conn)?}))
    })?;
    Ok(Json(said))
}
