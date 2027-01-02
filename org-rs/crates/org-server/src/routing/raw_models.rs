//! The owner's explicit allowlist is separate from a group administrator's
//! routing policy. A grant belongs to a membership, not to a reusable slug.
use axum::extract::{Path, State};
use axum::routing::get;
use axum::{Json, Router};
use org_core::auth::Session;
use org_core::{
    acts, bump_policy_revision_conn, current_policy_revision_conn, record_audit, ApiError,
    AppState, Principal,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeSet;

pub(super) fn router() -> Router<AppState> {
    Router::new().route("/v1/groups/{slug}/raw-models", get(list).put(replace))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Replacement {
    allow_raw_models: bool,
    user_ids: Vec<String>,
}

fn denied() -> ApiError {
    ApiError::forbidden(
        "owner_required",
        "only an owner of the organization can do this",
    )
}

/// Asked inside the transaction. An owner may have been disabled or demoted while the request was
/// waiting for its body.
fn owner(conn: &Connection, session: &Session) -> Result<Principal, ApiError> {
    let who = session.principal(conn)?;
    Some(who).filter(Principal::is_org_owner).ok_or_else(denied)
}

fn group_id(conn: &Connection, slug: &str) -> Result<String, ApiError> {
    conn.query_row("SELECT id FROM groups WHERE slug=?1", [slug], |row| {
        row.get(0)
    })
    .optional()?
    .ok_or_else(|| ApiError::not_found("group_not_found", "group not found"))
}

fn members(conn: &Connection, group: &str) -> Result<BTreeSet<String>, ApiError> {
    let mut stmt =
        conn.prepare("SELECT user_id FROM raw_model_grants WHERE group_id=?1 ORDER BY user_id")?;
    let ids = stmt
        .query_map([group], |r| r.get(0))?
        .collect::<Result<BTreeSet<String>, _>>()?;
    Ok(ids)
}

fn reply(slug: &str, ids: &BTreeSet<String>, rev: u64) -> Json<Value> {
    Json(json!({
        "group_slug": slug,
        "allow_raw_models": !ids.is_empty(),
        "user_ids": ids,
        "policy_revision": rev,
    }))
}

async fn list(
    State(state): State<AppState>,
    session: Session,
    Path(slug): Path<String>,
) -> Result<Json<Value>, ApiError> {
    state.db.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        acts::reads_in_person(&tx, owner(&tx, &session)?)?;
        let group = group_id(&tx, &slug)?;
        let ids = members(&tx, &group)?;
        let rev = current_policy_revision_conn(&tx)?;
        tx.commit()?;
        Ok(reply(&slug, &ids, rev))
    })
}

async fn replace(
    State(state): State<AppState>,
    session: Session,
    Path(slug): Path<String>,
    Json(req): Json<Replacement>,
) -> Result<Json<Value>, ApiError> {
    state.db.with_conn(|conn| {
        let tx =
            rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
        let who = acts::in_person(&tx, owner(&tx, &session)?)?.ok_or_else(denied)?;
        let group = group_id(&tx, &slug)?;
        let requested = validate(&tx, &group, req)?;
        let existing = members(&tx, &group)?;
        let revision = if existing == requested {
            current_policy_revision_conn(&tx)?
        } else {
            tx.execute("DELETE FROM raw_model_grants WHERE group_id=?1", [&group])?;
            for uid in &requested {
                tx.execute(
                    "INSERT INTO raw_model_grants(group_id,user_id) VALUES (?1,?2)",
                    params![group, uid],
                )?;
            }
            let rev = bump_policy_revision_conn(&tx)?;
            record_audit(
                &tx,
                Some(&who.user_id),
                "routing.raw_models",
                &group,
                "success",
                &who.noting(json!({
                    "policy_revision": rev,
                    "granted": requested.difference(&existing).collect::<Vec<_>>(),
                    "revoked": existing.difference(&requested).collect::<Vec<_>>(),
                })),
            )?;
            rev
        };
        tx.commit()?;
        Ok(reply(&slug, &requested, revision))
    })
}

fn validate(
    conn: &Connection,
    group: &str,
    req: Replacement,
) -> Result<BTreeSet<String>, ApiError> {
    let invalid = || {
        ApiError::bad_request(
            "invalid_grant",
            "Specify distinct active members of this group, or disable with an empty list",
        )
    };
    let count = req.user_ids.len();
    let requested: BTreeSet<_> = req.user_ids.into_iter().collect();
    if count != requested.len() || req.allow_raw_models == requested.is_empty() {
        return Err(invalid());
    }
    let mut query = conn.prepare(
        "SELECT EXISTS(SELECT 1 FROM group_members m JOIN users u ON u.id=m.user_id
         WHERE m.group_id=?1 AND u.id=?2 AND u.active=1
         AND u.role IN ('member','group_admin','org_admin','org_owner'))",
    )?;
    for uid in &requested {
        let eligible: bool = query.query_row(params![group, uid], |r| r.get(0))?;
        if !eligible {
            return Err(invalid());
        }
    }
    Ok(requested)
}

pub(super) fn allowed(conn: &Connection, who: &Principal) -> Result<bool, ApiError> {
    if who.is_runner || who.is_external_guest() {
        return Ok(false);
    }
    // If membership changed since authentication the policy needs a fresh
    // principal before any group-specific expansion can take effect.
    if org_core::load_user_groups(conn, &who.user_id)?.0 != who.groups {
        return Ok(false);
    }
    let granted: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM raw_model_grants g
         JOIN users u ON u.id=g.user_id
         JOIN group_members m USING (group_id,user_id)
         WHERE u.id=?1 AND u.active=1 AND u.role!='external_guest')",
        [&who.user_id],
        |row| row.get(0),
    )?;
    Ok(granted)
}
