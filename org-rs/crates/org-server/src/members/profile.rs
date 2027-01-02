//! What a member shows of themselves, and how the others find them.
use axum::extract::{Path, Query, State};
use axum::http::header::{ETAG, IF_MATCH};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use org_core::auth::Session;
use org_core::paging;
use org_core::people::{self, Profile};
use org_core::search::Sought;
use org_core::{hosts, record_audit, settings, ApiError, AppState, Principal};
use rusqlite::{params, Connection};
use serde::Deserialize;
use serde_json::{json, Value};

const PAGE: usize = 200;

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/me", get(me).patch(change))
        .route("/v1/members", get(list))
        .route("/v1/members/{id}", get(one))
}

pub(super) fn not_found() -> ApiError {
    ApiError::not_found("member_not_found", "member not found")
}

/// The member with this ID, if the caller may know of them.
pub(super) fn known(
    conn: &Connection,
    reader: &Principal,
    user_id: &str,
) -> Result<Profile, ApiError> {
    let found = Profile::load(conn, user_id)?;
    match found {
        Some(profile) if people::may_know(conn, reader, user_id)? => Ok(profile),
        _ => Err(not_found()),
    }
}

/// The caller's own profile, with what only they are told, and its revision for `If-Match`.
pub(super) fn own(conn: &Connection, principal: &Principal) -> Result<Response, ApiError> {
    let mut stmt = conn.prepare_cached(
        "SELECT group_id FROM group_members WHERE user_id = ?1 AND is_group_admin = 1
         ORDER BY group_id",
    )?;
    let administered = stmt.query_map([&principal.user_id], |row| row.get(0))?;
    let administered = administered.collect::<Result<Vec<String>, _>>()?;
    let (mut own, revision) = match Profile::load(conn, &principal.user_id)? {
        Some(profile) => (profile.described(), profile.revision),
        // A runner signs in as itself, and is not among the members.
        None => (
            json!({
                "user_id": principal.user_id,
                "kind": "runner",
                "display_name": principal.display_name,
                "bio": "",
                "status": "active",
                "avatar_media_id": null,
                "avatar_url": null,
                "profile_revision": 1,
            }),
            1,
        ),
    };
    own["id"] = json!(principal.user_id);
    // So that whoever holds this session can sign it out.
    own["device_id"] = json!(principal.device_id);
    // By this one its agents are let into a room, and told from those of another Host.
    own["host_id"] = json!(principal.host_id);
    // Whether it may do for its owner what they allow their agents.
    own["for_owner"] = match principal.host_id.is_some() && !principal.is_runner {
        true => json!(hosts::serves_from(conn, principal)?.is_some()),
        false => Value::Null,
    };
    own["email"] = json!(principal.email);
    // What the session may do, which for a Host is less than what its member may.
    own["role"] = json!(principal.role);
    own["groups"] = json!(principal.groups);
    own["admin_groups"] = json!(principal.admin_groups);
    own["group_admin_group_ids"] = json!(administered);
    // Its Hosts go by them, so that an agent is told beforehand what it may not do.
    own["settings"] = match principal.is_runner {
        true => Value::Null,
        false => settings::described(conn, &principal.user_id)?,
    };
    Ok(([(ETAG, format!("\"{revision}\""))], Json(own)).into_response())
}

async fn me(State(state): State<AppState>, session: Session) -> Result<Response, ApiError> {
    session.read(&state.db, |conn, principal| own(conn, &principal))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProfilePatch {
    display_name: Option<String>,
    bio: Option<String>,
}

/// The revision that the caller made the change from.
fn seen_revision(headers: &HeaderMap) -> Result<u64, ApiError> {
    let Some(tag) = headers.get(IF_MATCH) else {
        return Err(ApiError::new(
            StatusCode::PRECONDITION_REQUIRED,
            "revision_required",
            "send If-Match with the profile_revision you changed",
        ));
    };
    let tag = tag.to_str().unwrap_or_default().trim();
    let tag = tag.strip_prefix("W/").unwrap_or(tag);
    tag.trim_matches('"').parse().map_err(|_| {
        ApiError::bad_request("invalid_revision", "If-Match takes the ETag of the profile")
    })
}

/// The profile was changed since, perhaps on another device of the same person.
fn stale(revision: u64) -> Response {
    let refusal = json!({
        "error": "stale_revision",
        "message": format!("the profile is at revision {revision} now"),
        "profile_revision": revision,
    });
    let tag = [(ETAG, format!("\"{revision}\""))];
    (StatusCode::PRECONDITION_FAILED, tag, Json(refusal)).into_response()
}

async fn change(
    State(state): State<AppState>,
    session: Session,
    headers: HeaderMap,
    Json(patch): Json<ProfilePatch>,
) -> Result<Response, ApiError> {
    let answer = state.db.write(|conn| {
        let principal = session.in_person(conn)?;
        let seen = seen_revision(&headers)?;
        let chosen = |text: Option<String>, check: fn(&str) -> Result<String, ApiError>| {
            text.map(|text| check(&text)).transpose()
        };
        let mut fields = Vec::new();
        let name = chosen(patch.display_name, people::chosen_name)?;
        let bio = chosen(patch.bio, people::chosen_bio)?;
        if name.is_some() {
            fields.push("display_name");
        }
        if bio.is_some() {
            fields.push("bio");
        }
        if fields.is_empty() {
            return Err(ApiError::bad_request(
                "empty_patch",
                "display_name or bio is required",
            ));
        }
        let before = Profile::load(conn, &principal.user_id)?.ok_or_else(not_found)?;
        if before.revision != seen {
            return Ok(stale(before.revision));
        }
        conn.execute(
            "UPDATE users SET display_name = coalesce(?2, display_name), bio = coalesce(?3, bio),
                    display_name_own = display_name_own OR ?2 IS NOT NULL,
                    profile_revision = profile_revision + 1
             WHERE id = ?1",
            params![principal.user_id, name, bio],
        )?;
        // The log of actions is kept for good. What the member wrote is not put into it.
        record_audit(
            conn,
            Some(&principal.user_id),
            "member.profile_update",
            &principal.user_id,
            "success",
            &principal.noting(json!({"fields": fields, "profile_revision": before.revision + 1})),
        )?;
        own(conn, &session.principal(conn)?)
    })?;
    state.org_events.send_replace(());
    Ok(answer)
}

#[derive(Deserialize)]
struct ListQuery {
    q: Option<String>,
    after: Option<String>,
    limit: Option<usize>,
}

async fn list(
    State(state): State<AppState>,
    session: Session,
    Query(query): Query<ListQuery>,
) -> Result<Json<Value>, ApiError> {
    let limit = query.limit.unwrap_or(PAGE).clamp(1, PAGE);
    let after = query.after.as_deref();
    let after = after.map(|mark| paging::place(mark, "after")).transpose()?;
    let check = |who: &Principal| {
        if who.is_external_guest() {
            return Err(ApiError::forbidden(
                "guest_forbidden",
                "external guests cannot list the members",
            ));
        }
        Ok(())
    };
    let whose = session.read(&state.db, |_, who| {
        check(&who)?;
        Ok(who.whose())
    })?;
    let sought = Sought::read(&whose, query.q.unwrap_or_default()).await?;
    let mut members = session.read(&state.db, |conn, who| {
        check(&who)?;
        let sought = sought.as_ref().map(|(sought, _)| sought);
        people::page(conn, sought, after.as_ref(), limit + 1)
    })?;
    let more = members.len() > limit;
    members.truncate(limit);
    let last = members.last().filter(|_| more);
    let next_after = last.map(|last| paging::mark(&(&last.display_name, &last.user_id)));
    let next_after = next_after.transpose()?;
    let members: Vec<_> = members.iter().map(Profile::described).collect();
    Ok(Json(json!({"members": members, "next_after": next_after})))
}

async fn one(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let member = session.read(&state.db, |conn, principal| known(conn, &principal, &id))?;
    Ok(Json(member.described()))
}
