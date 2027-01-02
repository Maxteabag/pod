use crate::members::{account, in_words, protect_owner, Session};
use org_core::Role;
mod effective;
mod skill_catalog;
mod skills;
mod told;
use axum::extract::{Path, State};
use axum::http::header::{CACHE_CONTROL, ETAG};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
pub(crate) use effective::{resolve_modules, scope_applies_to_principal};
use org_core::act_cards::{self, quoted};
use org_core::devices::has_provider;
use org_core::settings::DECIDE;
use org_core::{
    acts, bump_policy_revision_conn, classification_rank, current_policy_revision_conn,
    get_meta_conn, now_ms, record_audit, set_meta_conn, ApiError, AppState, GroupPolicy, OrgPolicy,
    Principal,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};
use told::{require_a_yes, told};

pub fn router() -> Router<AppState> {
    Router::new()
        .merge(crate::members::router())
        .route("/v1/groups", post(create_group).get(groups))
        .route("/v1/groups/{slug}/members", post(add_group_member))
        .route("/v1/policies/org", get(get_org_policy).put(put_org_policy))
        .route(
            "/v1/groups/{slug}/policy",
            get(get_group_policy).put(put_group_policy),
        )
        .merge(skills::router())
        .merge(effective::router())
}

#[derive(Debug, Deserialize)]
struct CreateGroupRequest {
    slug: String,
    name: String,
    #[serde(default = "default_internal_classification")]
    data_classification: String,
}

fn default_internal_classification() -> String {
    "internal".to_string()
}

async fn create_group(
    State(state): State<AppState>,
    session: Session,
    headers: axum::http::HeaderMap,
    Json(req): Json<CreateGroupRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let slug = req.slug.trim();
    if slug.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_slug",
            "group slug cannot be empty",
        ));
    }
    if classification_rank(&req.data_classification).is_none() {
        return Err(ApiError::bad_request(
            "invalid_classification",
            "data_classification must be public, internal, or confidential_local",
        ));
    }

    let now = now_ms();
    let group_id = format!("grp_{}", uuid::Uuid::new_v4().simple());

    state.db.write(|conn| {
        let principal = session.admin(conn)?;
        org_core::control::check(conn, &headers)?;

        let dup: i64 = conn.query_row(
            "SELECT COUNT(1) FROM groups WHERE slug = ?1",
            params![slug],
            |r| r.get(0),
        )?;
        if dup > 0 {
            return Err(ApiError::conflict(
                "group_exists",
                "group slug already exists",
            ));
        }

        conn.execute(
            "INSERT INTO groups (id, slug, name, data_classification, policy_json, created_at)
             VALUES (?1, ?2, ?3, ?4, '{}', ?5)",
            params![
                group_id,
                slug,
                req.name.trim(),
                req.data_classification,
                now
            ],
        )?;
        record_audit(
            conn,
            Some(&principal.user_id),
            "group.create",
            &group_id,
            "success",
            &principal
                .noting(json!({"slug": slug, "data_classification": req.data_classification})),
        )?;
        Ok(())
    })?;

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "id": group_id,
            "slug": slug,
            "name": req.name.trim(),
            "data_classification": req.data_classification,
        })),
    ))
}

#[derive(Debug, Deserialize)]
struct AddGroupMemberRequest {
    user_id: String,
    #[serde(default)]
    is_group_admin: bool,
}

async fn add_group_member(
    State(state): State<AppState>,
    session: Session,
    Path(slug): Path<String>,
    Json(req): Json<AddGroupMemberRequest>,
) -> Result<Json<Value>, ApiError> {
    state.db.write(|conn| {
        let principal = session.runs(conn, |who| who.is_admin_of_group(&slug))?;
        let group_id: Option<String> = conn
            .query_row(
                "SELECT id FROM groups WHERE slug = ?1",
                params![slug],
                |r| r.get(0),
            )
            .optional()?;
        let Some(group_id) = group_id else {
            return Err(ApiError::not_found("group_not_found", "group not found"));
        };

        let (user_role, active) = account(conn, &req.user_id)?;
        protect_owner(&principal, &user_role)?;
        if !active || (user_role == Role::OrgAdmin && !principal.is_org_admin()) {
            return Err(ApiError::forbidden(
                "forbidden",
                "cannot manage this account",
            ));
        }
        if user_role == Role::ExternalGuest {
            return Err(ApiError::bad_request(
                "invalid_member_role",
                "external_guest users cannot be added to internal groups",
            ));
        }
        if req.is_group_admin {
            let whom = in_words(conn, &req.user_id)?;
            let question = format!(
                "Make {whom} an administrator of the group {}?",
                quoted(&slug)
            );
            let about = json!({"user_id":req.user_id,"group":slug,"is_group_admin":true});
            act_cards::only_with_a_yes(conn, &principal, question, about)?;
        }

        conn.execute(
            "INSERT INTO group_members (group_id, user_id, is_group_admin)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(group_id, user_id) DO UPDATE SET is_group_admin = excluded.is_group_admin",
            params![group_id, req.user_id, i64::from(req.is_group_admin)],
        )?;

        if req.is_group_admin && user_role == Role::Member {
            conn.execute(
                "UPDATE users SET role = 'group_admin' WHERE id = ?1",
                params![req.user_id],
            )?;
        }

        bump_policy_revision_conn(conn)?;
        record_audit(
            conn,
            Some(&principal.user_id),
            "group.member_add",
            &group_id,
            "success",
            &principal.noting(
                json!({"slug": slug, "user_id": req.user_id, "is_group_admin": req.is_group_admin}),
            ),
        )?;
        Ok(())
    })?;

    Ok(Json(json!({
        "ok": true,
        "group_slug": slug,
        "user_id": req.user_id,
        "is_group_admin": req.is_group_admin,
    })))
}

/// The stored policy with the tag a later `If-Match` write must still hold.
fn stored_policy_response(tag: String, body: Value) -> Response {
    let headers = [(ETAG, tag), (CACHE_CONTROL, "no-store".to_string())];
    (headers, Json(body)).into_response()
}

/// A stored policy that cannot be read is an error, never an empty policy: the
/// reader would save the empty one over it.
fn parse_stored<T: serde::de::DeserializeOwned>(raw: &str) -> Result<T, ApiError> {
    serde_json::from_str(raw).map_err(|_| ApiError::internal("stored policy cannot be read"))
}

/// Stores it for everybody and writes down who changed it, where somebody did. Returns its new
/// revision.
fn store_org_policy(
    conn: &Connection,
    by: Option<&Principal>,
    policy: &OrgPolicy,
) -> Result<u64, ApiError> {
    set_meta_conn(conn, "org_policy", &serde_json::to_string(policy)?)?;
    let rev = bump_policy_revision_conn(conn)?;
    let said = json!({
        "policy_revision": rev,
        "data_classification": policy.data_classification,
        "require_local_stt": policy.require_local_stt,
        "call_transcription": policy.call_transcription,
        "contact_details": policy.contact_details(),
        "personal_agent_read": policy.personal_agent_read(),
        "device_codes": policy.device_codes(has_provider(conn)?),
        "rules_count": policy.rules.len(),
    });
    let (who, said) = match by {
        Some(who) => (Some(who.user_id.as_str()), who.noting(said)),
        None => (None, said),
    };
    record_audit(conn, who, "policy.org_update", "org", "success", &said)?;
    Ok(rev)
}

/// For an organization that a person set up for themselves: no company decides there for its
/// members, so whatever nobody has decided is left to the owner of each Host. What was decided
/// stays.
pub fn leave_to_members(state: &AppState) -> Result<(), ApiError> {
    state.db.write(|conn| {
        let mut policy = OrgPolicy::stored(conn)?;
        let rules = [
            &mut policy.contact_details,
            &mut policy.personal_agent_read,
            &mut policy.device_codes,
        ];
        if rules.iter().all(|rule| rule.is_some()) {
            return Ok(());
        }
        for rule in rules {
            rule.get_or_insert_with(|| OrgPolicy::OWNER_DECIDES.to_string());
        }
        store_org_policy(conn, None, &policy)?;
        Ok(())
    })
}

/// The organization's own policy, without the group limits a bundle merges in.
async fn get_org_policy(
    State(state): State<AppState>,
    session: Session,
) -> Result<Response, ApiError> {
    let (policy, revision, tag) = session.read(&state.db, |conn, _| {
        session.admin_reads(conn)?;
        let policy = OrgPolicy::stored(conn)?;
        let (_, tag) = org_core::control::revision(conn)?;
        Ok((policy, current_policy_revision_conn(conn)?, tag))
    })?;
    Ok(stored_policy_response(
        tag,
        json!({"policy": policy, "policy_revision": revision}),
    ))
}

/// One group's own policy. `data_classification` beside it is the group's
/// setting, which also applies when the policy names none.
async fn get_group_policy(
    State(state): State<AppState>,
    session: Session,
    Path(slug): Path<String>,
) -> Result<Response, ApiError> {
    let (classification, policy, revision, tag) = session.read(&state.db, |conn, _| {
        session.reads(conn, |who| who.is_admin_of_group(&slug))?;
        let row: Option<(String, String)> = conn
            .query_row(
                "SELECT data_classification, policy_json FROM groups WHERE slug = ?1",
                params![slug],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((classification, raw)) = row else {
            return Err(ApiError::not_found("group_not_found", "group not found"));
        };
        let policy: GroupPolicy = parse_stored(&raw)?;
        let (_, tag) = org_core::control::revision(conn)?;
        Ok((
            classification,
            policy,
            current_policy_revision_conn(conn)?,
            tag,
        ))
    })?;
    Ok(stored_policy_response(
        tag,
        json!({
            "group_slug": slug,
            "data_classification": classification,
            "policy": policy,
            "policy_revision": revision,
        }),
    ))
}

async fn put_org_policy(
    State(state): State<AppState>,
    session: Session,
    headers: HeaderMap,
    Json(mut policy): Json<OrgPolicy>,
) -> Result<Json<Value>, ApiError> {
    state.db.with_conn(|conn| session.admin(conn))?;
    if classification_rank(&policy.data_classification).is_none() {
        return Err(ApiError::bad_request(
            "invalid_classification",
            "invalid data_classification",
        ));
    }
    let known = |word: &str| OrgPolicy::CALL_TRANSCRIPTION.contains(&word);
    if !policy.call_transcription.as_deref().is_none_or(known) {
        return Err(ApiError::bad_request(
            "invalid_call_transcription",
            "call_transcription is 'allowed' or 'off'",
        ));
    }
    for (rule, said, strict) in [
        ("contact_details", &policy.contact_details, OrgPolicy::SCRUB),
        (
            "personal_agent_read",
            &policy.personal_agent_read,
            OrgPolicy::NEVER,
        ),
        ("device_codes", &policy.device_codes, OrgPolicy::NEVER),
    ] {
        let known = [strict, OrgPolicy::OWNER_DECIDES];
        if !said.as_deref().is_none_or(|said| known.contains(&said)) {
            return Err(ApiError::bad_request(
                format!("invalid_{rule}"),
                format!("{rule} is '{strict}' or 'owner_decides'"),
            ));
        }
    }

    let rev = state.db.write(|conn| {
        let principal = session.admin(conn)?;
        org_core::control::check(conn, &headers)?;
        let previous = OrgPolicy::stored(conn)?;
        let has_provider = has_provider(conn)?;
        let left = |policy: &OrgPolicy| {
            let codes = policy.device_codes(has_provider);
            [
                policy.contact_details(),
                policy.personal_agent_read(),
                codes,
            ]
        };
        let left_before = left(&previous);
        let told_before = told(&previous.rules, previous.modules.as_ref());
        // A console that does not know of something leaves it out, and does not mean to change it.
        policy.modules = policy.modules.take().or(previous.modules);
        let kept = policy.call_transcription.take();
        policy.call_transcription = kept.or(previous.call_transcription);
        let kept = policy.contact_details.take();
        policy.contact_details = kept.or(previous.contact_details);
        let kept = policy.personal_agent_read.take();
        policy.personal_agent_read = kept.or(previous.personal_agent_read);
        let kept = policy.device_codes.take();
        policy.device_codes = kept.or(previous.device_codes);
        let left_now = left(&policy);
        if left_now != left_before {
            // Neither an administrator nor a computer opens the organization's own words to more.
            Session::require_app(principal.clone())?;
            if !principal.is_org_owner() {
                return Err(ApiError::forbidden(
                    "owner_required",
                    "only an owner of the organization decides this",
                ));
            }
            // And no agent of the owner's does it by itself, for it is about everybody's.
            let mut each = left_now.iter().zip(&left_before);
            if each.any(|(now, before)| now != before && *now == OrgPolicy::OWNER_DECIDES) {
                acts::only_if_asked(conn, &principal, &DECIDE)?;
            }
        }
        let told_now = told(&policy.rules, policy.modules.as_ref());
        require_a_yes(conn, &principal, &state.org_name, told_now, &told_before)?;
        store_org_policy(conn, Some(&principal), &policy)
    })?;

    Ok(Json(json!({
        "ok": true,
        "policy_revision": rev,
        "policy": policy,
    })))
}

async fn put_group_policy(
    State(state): State<AppState>,
    session: Session,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Json(mut policy): Json<GroupPolicy>,
) -> Result<Json<Value>, ApiError> {
    let rev = state.db.write(|conn| {
        let principal = session.runs(conn, |who| who.is_admin_of_group(&slug))?;
        org_core::control::check(conn, &headers)?;
        let group_row: Option<(String, String, String)> = conn
            .query_row(
                "SELECT id, data_classification, policy_json FROM groups WHERE slug = ?1",
                params![slug],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((group_id, current_group_class, previous)) = group_row else {
            return Err(ApiError::not_found("group_not_found", "group not found"));
        };

        let org_policy: OrgPolicy = get_meta_conn(conn, "org_policy")?
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();

        let mut next_group_class = current_group_class;
        if let Some(ref requested_class) = policy.data_classification {
            let Some(req_rank) = classification_rank(requested_class) else {
                return Err(ApiError::bad_request(
                    "invalid_classification",
                    "invalid data_classification",
                ));
            };
            let org_rank = classification_rank(&org_policy.data_classification).unwrap_or(1);
            if req_rank < org_rank {
                return Err(ApiError::bad_request(
                    "cannot_weaken_classification",
                    "group policy cannot weaken org data_classification",
                ));
            }
            next_group_class = requested_class.clone();
        }

        let previous: GroupPolicy = serde_json::from_str(&previous)?;
        let told_before = told(&previous.rules, previous.modules.as_ref());
        if policy.modules.is_none() {
            policy.modules = previous.modules;
        }
        let told_now = told(&policy.rules, policy.modules.as_ref());
        let group = format!("the group {}", quoted(&slug));
        require_a_yes(conn, &principal, &group, told_now, &told_before)?;
        let policy_json = serde_json::to_string(&policy)?;
        conn.execute(
            "UPDATE groups SET policy_json = ?1, data_classification = ?2 WHERE id = ?3",
            params![policy_json, next_group_class, group_id],
        )?;
        let rev = bump_policy_revision_conn(conn)?;
        record_audit(
            conn,
            Some(&principal.user_id),
            "policy.group_update",
            &group_id,
            "success",
            &principal.noting(
                json!({"slug": slug, "policy_revision": rev, "rules_count": policy.rules.len()}),
            ),
        )?;
        Ok(rev)
    })?;

    Ok(Json(json!({
        "ok": true,
        "policy_revision": rev,
        "group_slug": slug,
    })))
}

async fn groups(State(state): State<AppState>, session: Session) -> Result<Response, ApiError> {
    state.db.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        session.admin_reads(&tx)?;
        let (revision, tag) = org_core::control::revision(&tx)?;
        let mut stmt =
            tx.prepare("SELECT slug,name,data_classification FROM groups ORDER BY slug")?;
        let groups = stmt
            .query_map([], |r| {
                Ok(
                    json!({"slug":r.get::<_,String>(0)?,"name":r.get::<_,String>(1)?,
            "data_classification":r.get::<_,String>(2)?}),
                )
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok((
            [(ETAG, tag), (CACHE_CONTROL, "no-store".into())],
            Json(json!({"groups":groups,"revision":revision,"org_id":state.org_id})),
        )
            .into_response())
    })
}
