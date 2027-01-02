//! What a member sets for a room, for themselves. Nobody else is told of it.
use axum::extract::{Path, State};
use axum::routing::patch;
use axum::{Json, Router};
use org_core::auth::Session;
use org_core::events::record_dm_updated;
use org_core::rooms::person_in;
use org_core::settings::DECIDE;
use org_core::{acts, record_audit, ApiError, AppState};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Deserializer};
use serde_json::{json, Value};

pub(crate) fn router() -> Router<AppState> {
    Router::new().route("/v1/rooms/{id}/settings", patch(change_settings))
}

/// What one of the two has decided about the room.
pub(crate) struct Prefs {
    pub muted_until: Option<i64>,
    pub notify: String,
    calls: String,
    transcribe: String,
    pub opened_at: Option<i64>,
}

impl Prefs {
    pub fn load(conn: &Connection, room_id: &str, user_id: &str) -> Result<Self, ApiError> {
        let found = conn
            .prepare_cached(
                "SELECT muted_until, notify, calls, transcribe, opened_at
                 FROM room_prefs WHERE room_id = ?1 AND user_id = ?2",
            )?
            .query_row([room_id, user_id], |row| {
                Ok(Self {
                    muted_until: row.get(0)?,
                    notify: row.get(1)?,
                    calls: row.get(2)?,
                    transcribe: row.get(3)?,
                    opened_at: row.get(4)?,
                })
            })
            .optional()?;
        Ok(found.unwrap_or(Self {
            muted_until: None,
            notify: "all".to_string(),
            calls: "ring".to_string(),
            transcribe: "default".to_string(),
            opened_at: None,
        }))
    }

    pub fn settings(&self) -> Value {
        json!({
            "muted_until": self.muted_until,
            "notify": self.notify,
            "calls": self.calls,
            "transcribe": self.transcribe,
        })
    }
}

/// Tells `null` from a field that is not there.
fn present<'de, T: Deserialize<'de>, D: Deserializer<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsPatch {
    /// `null` ends it now. Left out, it stays.
    #[serde(default, deserialize_with = "present")]
    muted_until: Option<Option<i64>>,
    notify: Option<String>,
    calls: Option<String>,
    transcribe: Option<String>,
}

impl SettingsPatch {
    /// Whether calls in this room may be recorded from now on without a question. What stands for
    /// all rooms may be a yes too.
    fn agrees(&self) -> bool {
        matches!(self.transcribe.as_deref(), Some("always" | "default"))
    }

    fn check(&self) -> Result<(), ApiError> {
        let fields: [(&Option<String>, &[&str], &str); 3] = [
            (&self.notify, &["all", "none"], "notify is 'all' or 'none'"),
            (
                &self.calls,
                &["ring", "silent"],
                "calls is 'ring' or 'silent'",
            ),
            (
                &self.transcribe,
                &["default", "ask", "always", "never"],
                "transcribe is 'default', 'ask', 'always' or 'never'",
            ),
        ];
        for (value, allowed, message) in fields {
            if !value
                .as_deref()
                .is_none_or(|value| allowed.contains(&value))
            {
                return Err(ApiError::bad_request("invalid_settings", message));
            }
        }
        if self.muted_until.flatten().is_some_and(|until| until < 0) {
            return Err(ApiError::bad_request(
                "invalid_settings",
                "muted_until is a time in milliseconds, or null",
            ));
        }
        if self.muted_until.is_none() && fields.iter().all(|(value, ..)| value.is_none()) {
            return Err(ApiError::bad_request(
                "empty_patch",
                "name at least one of muted_until, notify, calls and transcribe",
            ));
        }
        Ok(())
    }
}

async fn change_settings(
    State(state): State<AppState>,
    session: Session,
    Path(room_id): Path<String>,
    Json(patch): Json<SettingsPatch>,
) -> Result<Json<Value>, ApiError> {
    let (settings, errands) = session.write(&state.db, |conn, who| {
        let owner = acts::owner(conn, &who, &DECIDE)?;
        let (who, _) = person_in(conn, owner.unwrap_or(who), &room_id)?;
        patch.check()?;
        if patch.agrees() {
            acts::only_if_asked(conn, &who, &DECIDE)?;
        }
        let agreed = patch.transcribe.is_some();
        let before = Prefs::load(conn, &room_id, &who.user_id)?;
        let after = Prefs {
            muted_until: patch.muted_until.unwrap_or(before.muted_until),
            notify: patch.notify.unwrap_or(before.notify),
            calls: patch.calls.unwrap_or(before.calls),
            transcribe: patch.transcribe.unwrap_or(before.transcribe),
            ..before
        };
        conn.execute(
            "INSERT INTO room_prefs (room_id, user_id, muted_until, notify, calls, transcribe)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (room_id, user_id) DO UPDATE SET muted_until = excluded.muted_until,
                 notify = excluded.notify, calls = excluded.calls,
                 transcribe = excluded.transcribe",
            params![
                room_id,
                who.user_id,
                after.muted_until,
                after.notify,
                after.calls,
                after.transcribe
            ],
        )?;
        let errands = if agreed {
            // An "always" is one to what they had before them just now, and holds for no more.
            let terms = org_calls::current_terms(&state);
            conn.execute(
                "UPDATE room_prefs SET transcribe_text_version = ?3, transcribe_locality = ?4
                 WHERE room_id = ?1 AND user_id = ?2",
                params![
                    room_id,
                    who.user_id,
                    terms.map(|terms| terms.text_version),
                    terms.map(|_| org_calls::LOCALITY)
                ],
            )?;
            org_calls::reconsider(conn, &state, &who.user_id)?
        } else {
            org_calls::Errands::default()
        };
        record_dm_updated(
            conn,
            &state.org_id,
            &room_id,
            "settings",
            Some(&who.user_id),
        )?;
        // What people set for themselves is nobody's business, but what an agent does for them is
        // written down.
        if who.by.is_some() {
            let resource = format!("room:{room_id}");
            let said = who.noting(json!({}));
            let actor = Some(who.user_id.as_str());
            record_audit(
                conn,
                actor,
                "room.settings_update",
                &resource,
                "success",
                &said,
            )?;
        }
        Ok((after.settings(), errands))
    })?;
    state.org_events.send_replace(());
    errands.begin(&state);
    Ok(Json(json!({"room_id": room_id, "settings": settings})))
}
