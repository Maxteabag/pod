//! What a member sets for a room, for themselves. Nobody else is told of it.
use axum::extract::{Path, State};
use axum::routing::patch;
use axum::{Json, Router};
use org_core::auth::Session;
use org_core::events::{record_dm_updated, record_room_notice};
use org_core::rooms::{self, room_access, Kind, RoomAccess};
use org_core::settings::DECIDE;
use org_core::{acts, hosts, now_ms, record_audit, ApiError, AppState, Principal};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Deserializer};
use serde_json::{json, Value};
use std::collections::BTreeSet;

pub(crate) fn router() -> Router<AppState> {
    Router::new().route("/v1/rooms/{id}/settings", patch(change_settings))
}

/// What somebody hears of a room: of every message, of those that are meant for them, or of none.
pub(crate) const ALL: &str = "all";
const MENTIONS: &str = "mentions";
pub(crate) const NONE: &str = "none";

/// What a member has decided about the room.
pub(crate) struct Prefs {
    pub muted_until: Option<i64>,
    /// Of a direct message. Of any other room it is `hears`, where they have said it.
    pub notify: String,
    hears: Option<String>,
    calls: String,
    transcribe: String,
    pub opened_at: Option<i64>,
    tags: Vec<String>,
}

impl Prefs {
    pub fn load(conn: &Connection, room_id: &str, user_id: &str) -> Result<Self, ApiError> {
        let found = conn
            .prepare_cached(
                "SELECT muted_until, notify, calls, transcribe, opened_at, tags_json, hears
                 FROM room_prefs WHERE room_id = ?1 AND user_id = ?2",
            )?
            .query_row([room_id, user_id], |row| {
                Ok(Self {
                    muted_until: row.get(0)?,
                    notify: row.get(1)?,
                    calls: row.get(2)?,
                    transcribe: row.get(3)?,
                    opened_at: row.get(4)?,
                    tags: serde_json::from_str(&row.get::<_, String>(5)?).unwrap_or_default(),
                    hears: row.get(6)?,
                })
            })
            .optional()?;
        Ok(found.unwrap_or_default())
    }

    /// Of a room that is no direct message. To begin with only what is meant for them.
    pub fn hears(&self) -> &str {
        self.hears.as_deref().unwrap_or(MENTIONS)
    }

    pub fn is_muted(&self, now: i64) -> bool {
        self.muted_until.is_some_and(|until| until > now)
    }

    /// As they stand in an answer.
    pub fn settings(&self, kind: Kind) -> Value {
        match kind {
            Kind::Dm => json!({
                "muted_until": self.muted_until,
                "notify": self.notify,
                "calls": self.calls,
                "transcribe": self.transcribe,
                "tags": self.tags,
            }),
            Kind::Group => json!({
                "muted_until": self.muted_until,
                "notify": self.hears(),
                "tags": self.tags,
            }),
        }
    }

    /// The same for the caller: the member, and a Host that works for them, for whoever adds a tag
    /// has to know the others. `null`: any other Host, and whoever is not in the room.
    pub fn shown_to(
        &self,
        conn: &Connection,
        who: &Principal,
        access: &RoomAccess,
    ) -> Result<Value, ApiError> {
        let own = match who.host_id {
            Some(_) => hosts::serves_from(conn, who)?.is_some(),
            None => !who.is_runner,
        };
        Ok(match own && access.is_in {
            true => self.settings(access.kind),
            false => Value::Null,
        })
    }
}

/// Of somebody who has said nothing.
impl Default for Prefs {
    fn default() -> Self {
        Self {
            muted_until: None,
            notify: ALL.to_string(),
            hears: None,
            calls: "ring".to_string(),
            transcribe: "default".to_string(),
            opened_at: None,
            tags: Vec::new(),
        }
    }
}

/// A tag is a name on one line, as on a Host. They are kept sorted, and each of them once.
fn cleaned(tags: &[String]) -> Result<Vec<String>, ApiError> {
    let breaks = |ch: char| ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}');
    let tags: BTreeSet<&str> = tags.iter().map(|tag| tag.trim()).collect();
    if tags
        .iter()
        .any(|tag| tag.is_empty() || tag.contains(breaks))
    {
        let message = "a tag is a name on one line";
        return Err(ApiError::bad_request("invalid_settings", message));
    }
    Ok(tags.into_iter().map(String::from).collect())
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
    /// All of them. What is left out here goes.
    tags: Option<Vec<String>>,
}

impl SettingsPatch {
    /// Whether calls in this room may be recorded from now on without a question. What stands for
    /// all rooms may be a yes too.
    fn agrees(&self) -> bool {
        matches!(self.transcribe.as_deref(), Some("always" | "default"))
    }

    fn check(&self, kind: Kind) -> Result<(), ApiError> {
        let notify: (&[&str], &str) = match kind {
            Kind::Dm => (&[ALL, NONE], "notify is 'all' or 'none'"),
            Kind::Group => (
                &[ALL, MENTIONS, NONE],
                "notify is 'all', 'mentions' or 'none'",
            ),
        };
        let fields: [(&Option<String>, &[&str], &str); 3] = [
            (&self.notify, notify.0, notify.1),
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
        if kind != Kind::Dm && (self.calls.is_some() || self.transcribe.is_some()) {
            let message = "only a direct message has calls and transcribe";
            return Err(ApiError::bad_request("invalid_settings", message));
        }
        let is_empty = fields.iter().all(|(value, ..)| value.is_none());
        if is_empty && self.muted_until.is_none() && self.tags.is_none() {
            return Err(ApiError::bad_request(
                "empty_patch",
                "name at least one of muted_until, notify, calls, transcribe and tags",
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
        let who = acts::owner(conn, &who, &DECIDE)?.unwrap_or(who);
        let access = room_access(conn, &who, &room_id)?;
        let who = match access.kind {
            Kind::Dm => Session::require_person(who)?,
            Kind::Group => Session::require_app(who)?,
        };
        if !access.is_in {
            return Err(rooms::forbidden());
        }
        patch.check(access.kind)?;
        let tags = patch.tags.as_deref().map(cleaned).transpose()?;
        if patch.agrees() {
            acts::only_if_asked(conn, &who, &DECIDE)?;
        }
        let agreed = patch.transcribe.is_some();
        let before = Prefs::load(conn, &room_id, &who.user_id)?;
        let (notify, hears) = match access.kind {
            Kind::Dm => (patch.notify, None),
            Kind::Group => (None, patch.notify),
        };
        let after = Prefs {
            muted_until: patch.muted_until.unwrap_or(before.muted_until),
            notify: notify.unwrap_or(before.notify),
            hears: hears.or(before.hears),
            calls: patch.calls.unwrap_or(before.calls),
            transcribe: patch.transcribe.unwrap_or(before.transcribe),
            tags: tags.unwrap_or(before.tags),
            opened_at: before.opened_at,
        };
        conn.execute(
            "INSERT INTO room_prefs (room_id, user_id, muted_until, notify, calls, transcribe,
                                     tags_json, hears)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT (room_id, user_id) DO UPDATE SET muted_until = excluded.muted_until,
                 notify = excluded.notify, calls = excluded.calls,
                 transcribe = excluded.transcribe, tags_json = excluded.tags_json,
                 hears = excluded.hears",
            params![
                room_id,
                who.user_id,
                after.muted_until,
                after.notify,
                after.calls,
                after.transcribe,
                json!(after.tags).to_string(),
                after.hears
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
        // Nobody hears it but the devices of their own.
        let (org, own) = (&state.org_id, Some(who.user_id.as_str()));
        match access.kind {
            Kind::Dm => record_dm_updated(conn, org, &room_id, "settings", own)?,
            Kind::Group => {
                record_room_notice(conn, org, &room_id, "settings", None, now_ms(), own)?;
            }
        }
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
        Ok((after.settings(access.kind), errands))
    })?;
    state.org_events.send_replace(());
    errands.begin(&state);
    Ok(Json(json!({"room_id": room_id, "settings": settings})))
}
