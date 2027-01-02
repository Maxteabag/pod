//! Who an artifact is for. Its owner says so, and may take it back: whoever loses it reads nothing
//! of it any more, whatever they know of it.
use super::fields::Body;
use super::Artifact;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use org_core::artifacts::sharing::{self, everybody, Everybody, Member};
use org_core::artifacts::{self, Access, Placed};
use org_core::auth::Session;
use org_core::settings::{DECIDE, SHARE};
use org_core::{acts, people, record_audit, rooms, ApiError, AppState, Principal, Role};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// How an artifact is shared, as one reader is told it: all of it to whoever decides it, and to
/// anybody else only what concerns them.
pub(super) struct Sharing {
    access: Access,
    can_manage: bool,
    mode: &'static str,
    /// How many are named, for whoever decides it.
    count: Option<usize>,
    members: Vec<Member>,
    /// Where a copy is from. Where in the chat that was, only whoever may enter it is told.
    pub copied_from: Value,
}

impl Sharing {
    pub fn of(
        conn: &Connection,
        who: &Principal,
        artifact: &Artifact,
        access: Access,
    ) -> Result<Self, ApiError> {
        let mut members = Vec::new();
        let (mut mode, mut can_manage) = ("room", false);
        if artifact.room(conn)?.is_none() {
            members = sharing::members(conn, &artifact.id)?;
            can_manage = may_manage(conn, who, &artifact.placed(), access)?;
            mode = match &*artifact.scope {
                "private" if members.is_empty() => "private",
                "private" => "members",
                "org" => "org",
                _ => "group",
            };
        }
        let count = can_manage.then_some(members.len());
        if !can_manage {
            members.retain(|member| member.user_id == who.user_id);
        }
        let mut copied_from = artifact.copied_from.clone().unwrap_or_default();
        if let Some(room) = copied_from["room_id"].as_str() {
            if rooms::entered(conn, who, room)?.is_none() {
                for name in ["room_id", "artifact_id", "revision"] {
                    copied_from[name] = Value::Null;
                }
            }
        }
        Ok(Self {
            copied_from,
            // Nobody writes in a transcript, not even whoever owns it.
            access: match artifact.is_transcript() {
                true => access.min(Access::View),
                false => access,
            },
            can_manage,
            mode,
            count,
            members,
        })
    }

    pub fn members(&self) -> Value {
        let members = self.members.iter().map(|member| {
            json!({
                "user_id": member.user_id,
                "display_name": member.display_name,
                "role": member.role.as_str(),
            })
        });
        members.collect()
    }

    /// What goes along with the artifact.
    pub fn summary(&self, artifact: &Artifact) -> Value {
        json!({
            "mode": self.mode,
            "shared_count": self.count,
            "scope_role": artifact.scope_role.as_str(),
            "sharing_revision": artifact.sharing_revision,
            "can_manage": self.can_manage,
            "my_role": Some(self.access).filter(|it| *it > Access::None).map(Access::as_str),
        })
    }

    fn whole(&self, artifact: &Artifact) -> Value {
        let mut whole = self.summary(artifact);
        whole["artifact_id"] = json!(artifact.id);
        whole["owner_user_id"] = json!(artifact.owner_user_id);
        whole["scope"] = json!(artifact.scope);
        whole["members"] = self.members();
        whole
    }
}

/// Its owner decides, on any device and Host of theirs. When they have left, an administrator can
/// see to what they left behind, as themselves, if they could read it all along.
fn may_manage(
    conn: &Connection,
    who: &Principal,
    artifact: &Placed<'_>,
    access: Access,
) -> Result<bool, ApiError> {
    if access == Access::Own {
        return Ok(true);
    }
    Ok(who.is_person()
        && who.is_org_admin()
        && access > Access::None
        && artifacts::is_left_behind(conn, artifact)?)
}

/// What is shared is for a scope, and not for another room.
pub(super) fn invalid_scope() -> ApiError {
    ApiError::bad_request(
        "invalid_scope",
        "scope must be private, org or group:<slug>",
    )
}

fn not_owner(message: &str) -> ApiError {
    ApiError::forbidden("not_artifact_owner", message)
}

/// Somebody who is to be let in, and what they may do then.
#[derive(Debug, Deserialize)]
pub(super) struct Given {
    user_id: String,
    role: String,
}

fn role(word: &str) -> Result<Access, ApiError> {
    match word {
        "view" => Ok(Access::View),
        "edit" => Ok(Access::Edit),
        _ => Err(ApiError::bad_request(
            "invalid_role",
            "a role is view or edit",
        )),
    }
}

/// Who an artifact is to be for, once it is known that it can be.
pub(super) struct Shared {
    pub scope_role: Access,
    members: BTreeMap<String, Access>,
}

impl Shared {
    /// Of somebody who is named twice, what was said last counts. The owner needs no letting in.
    /// Whoever is in already, with as much, stays without being looked at again.
    fn with(
        conn: &Connection,
        who: &Principal,
        owner: &str,
        scope_role: Access,
        given: Vec<Given>,
        already: &[Member],
    ) -> Result<Self, ApiError> {
        let mut members = BTreeMap::new();
        for Given {
            user_id,
            role: word,
        } in given
        {
            members.insert(user_id, role(&word)?);
        }
        members.remove(owner);
        for (id, access) in &members {
            let is_in = |member: &Member| member.user_id == *id && member.role >= *access;
            if already.iter().any(is_in) {
                continue;
            }
            let found: Option<String> = conn
                .prepare_cached("SELECT role FROM users WHERE id = ?1 AND active != 0")?
                .query_row([id], |row| row.get(0))
                .optional()?;
            let known = match found {
                Some(role) if people::may_know(conn, who, id)? => Some(role),
                _ => None,
            };
            let Some(role) = known else {
                return Err(ApiError::bad_request(
                    "unknown_member",
                    format!("{id} is not a member that you can share with"),
                ));
            };
            if role == Role::ExternalGuest.as_str() && *access > Access::View {
                return Err(ApiError::bad_request(
                    "guest_view_only",
                    format!("{id} is a guest, and guests can only view"),
                ));
            }
        }
        Ok(Self {
            scope_role,
            members,
        })
    }

    /// Lets these in, and nobody else by name.
    pub fn give(&self, conn: &Connection, artifact_id: &str) -> Result<(), ApiError> {
        conn.prepare_cached("DELETE FROM artifact_grants WHERE artifact_id = ?1")?
            .execute([artifact_id])?;
        let mut stmt = conn.prepare_cached(
            "INSERT INTO artifact_grants (artifact_id, user_id, role) VALUES (?1, ?2, ?3)",
        )?;
        for (id, access) in &self.members {
            stmt.execute([artifact_id, id, access.as_str()])?;
        }
        Ok(())
    }

    /// How many are named.
    pub fn count(&self) -> usize {
        self.members.len()
    }

    /// For the log of actions, by their IDs.
    pub fn said(&self) -> Value {
        let members = self.members.iter();
        let members = members.map(|(id, role)| json!({"user_id": id, "role": role.as_str()}));
        members.collect()
    }
}

/// Who a new artifact is for. In a room that is the room's to say.
pub(super) fn for_new(
    conn: &Connection,
    who: &Principal,
    scope: &str,
    room: Option<&str>,
    scope_role: Option<String>,
    members: Option<Vec<Given>>,
) -> Result<Shared, ApiError> {
    let wanted = scope_role.as_deref().map(role).transpose()?;
    if room.is_some() && (members.is_some() || wanted.is_some_and(|wanted| wanted != Access::Edit))
    {
        return Err(artifacts::dm_scope_fixed());
    }
    // As it was before there was a choice, but for what is for nobody else.
    let usual = match scope {
        "private" => Access::View,
        _ => Access::Edit,
    };
    let scope_role = wanted.unwrap_or(usual);
    let members = members.unwrap_or_default();
    Shared::with(conn, who, &who.user_id, scope_role, members, &[])
}

pub(super) async fn show(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let whole = session.read(&state.db, |conn, who| {
        let (artifact, access) = Artifact::readable(conn, &who, &id)?;
        Ok(Sharing::of(conn, &who, &artifact, access)?.whole(&artifact))
    })?;
    Ok(Json(whole))
}

#[derive(Debug, Deserialize)]
pub(super) struct PutRequest {
    scope: String,
    scope_role: String,
    members: Vec<Given>,
    expected_sharing_revision: Option<i64>,
}

/// Whether a change lets nobody do more, now or by coming into a group later.
fn only_takes_away(
    artifact: &Artifact,
    scope: &str,
    scope_role: Access,
    before: &Everybody,
    after: &Everybody,
) -> bool {
    let narrower = scope == "private"
        || ((scope == artifact.scope || artifact.scope == "org")
            && scope_role <= artifact.scope_role);
    let of = |all: &Everybody, person| all.get(person).copied().unwrap_or(Access::None);
    let nobody_more = after.iter().all(|(person, now)| *now <= of(before, person));
    narrower && nobody_more
}

pub(super) async fn put(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
    Body(req): Body<PutRequest>,
) -> Result<Response, ApiError> {
    let org_id = &state.org_id;
    let changed = session.write(&state.db, |conn, who| {
        let (artifact, access) = Artifact::readable(conn, &who, &id)?;
        if artifact.is_transcript() {
            return Err(ApiError::forbidden(
                "transcript_fixed",
                "a transcript is for the two people of the call, and for the agents they let in",
            ));
        }
        if artifact.room(conn)?.is_some() {
            return Err(artifacts::dm_scope_fixed());
        }
        let now = Sharing::of(conn, &who, &artifact, access)?;
        if !now.can_manage {
            return Err(not_owner("only its owner decides who can read an artifact"));
        }
        let Some(expected) = req.expected_sharing_revision else {
            return Err(ApiError::new(
                StatusCode::PRECONDITION_REQUIRED,
                "revision_required",
                "send the sharing_revision you changed as expected_sharing_revision",
            ));
        };
        if expected != artifact.sharing_revision {
            return Ok(Err(conflict(&now, &artifact)));
        }

        let scope_role = role(&req.scope_role)?;
        if req.scope != artifact.scope {
            if req.scope.starts_with("room:") {
                return Err(invalid_scope());
            }
            artifacts::authorize_publish(conn, &who, &req.scope)?;
        }
        let owner = &artifact.owner_user_id;
        let shared = Shared::with(conn, &who, owner, scope_role, req.members, &now.members)?;
        let is_so = |member: &Member| shared.members.get(&member.user_id) == Some(&member.role);
        if req.scope == artifact.scope
            && scope_role == artifact.scope_role
            && shared.members.len() == now.members.len()
            && now.members.iter().all(is_so)
        {
            return Ok(Ok(now.whole(&artifact)));
        }

        let before = everybody(conn, &artifact.placed())?;
        conn.execute(
            "UPDATE artifacts SET scope = ?2, scope_role = ?3 WHERE id = ?1",
            params![id, req.scope, scope_role.as_str()],
        )?;
        shared.give(conn, &id)?;
        let sharing_revision = sharing::changed(conn, &id)?;
        let changed = Artifact::load(conn, &id)?.ok_or_else(artifacts::not_found)?;
        let after = everybody(conn, &changed.placed())?;
        let takes_away = only_takes_away(&artifact, &req.scope, scope_role, &before, &after);
        let act = match takes_away {
            true => &DECIDE,
            false => &SHARE,
        };
        acts::in_app(conn, &who, act)?;
        if access != Access::Own && !takes_away {
            return Err(not_owner(
                "its owner has left; an administrator can take access away, and give none",
            ));
        }
        sharing::tell(conn, org_id, &id, sharing_revision, &before, &after)?;
        let said = json!({
            "scope": req.scope,
            "scope_role": scope_role.as_str(),
            "members": shared.said(),
            "sharing_revision": sharing_revision,
        });
        let by = Some(who.user_id.as_str());
        record_audit(
            conn,
            by,
            "artifact.share",
            &id,
            "success",
            &who.noting(said),
        )?;
        let access = artifacts::seen(conn, &who, &changed.placed())?;
        let now = Sharing::of(conn, &who, &changed, access)?;
        Ok(Ok(now.whole(&changed)))
    })?;
    Ok(match changed {
        Ok(whole) => {
            state.org_events.send_replace(());
            Json(whole).into_response()
        }
        Err(conflict) => (StatusCode::CONFLICT, Json(conflict)).into_response(),
    })
}

/// Somebody else changed it first. How it is now comes along, for them to look at.
fn conflict(now: &Sharing, artifact: &Artifact) -> Value {
    let mut refusal = now.whole(artifact);
    refusal["error"] = json!("sharing_conflict");
    refusal["message"] = json!(format!(
        "who can read this was changed; it is at sharing_revision {} now",
        artifact.sharing_revision
    ));
    refusal
}
