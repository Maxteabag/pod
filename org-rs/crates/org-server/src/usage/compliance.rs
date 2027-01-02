//! Organization-specific checks, independent of Host release contracts.
//! A passing check describes one observation. It never certifies legal compliance.
mod evaluate;
mod fix;
mod guidance;
mod observations;
mod profile;
mod settings;

use super::{evidence, reading_admin, signed_admin, wall_transaction, Bearer};
use axum::{
    extract::State,
    http::{header, HeaderMap, StatusCode},
    routing::{get, post, put},
    Json, Router,
};
use evaluate::assess;
use observations::Observations;
use org_core::{
    canonical_json_bytes, control, record_audit, sha256_hex, ApiError, AppState, Principal,
};
use profile::{Object, Profile, Update, PACKS};
use rusqlite::{params, Connection, TransactionBehavior};
use serde::Deserialize;
use serde_json::{json, Value};

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/org/compliance/posture", get(posture))
        .route("/v1/org/compliance/frameworks", put(frameworks))
        .route("/v1/org/compliance/attestations", post(attest))
        .route("/v1/org/compliance/remediate", post(remediate))
        .route("/v1/org/compliance/audit", get(audit))
}

// Keep full audit-chain checks and local collector I/O off the async executor.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| ApiError::internal("assessment interrupted"))?
}

async fn snapshot(state: AppState, bearer: Bearer) -> Result<(Value, String), ApiError> {
    blocking(move || {
        // File I/O can block. Only read for an authorized caller and recheck
        // the same credential in the actual configuration snapshot.
        state.db.with_conn(|conn| reading_admin(conn,&bearer))?;
        let keys = evidence::credentials();
        let observed = Observations::load(&state.org_id, org_core::now_ms());
        wall_transaction(&state, TransactionBehavior::Deferred, |conn, now| {
            reading_admin(conn, &bearer)?;
            let profile = Profile::read(conn)?;
            // A policy form needs the stored flag even when no selected rule
            // checks it. A member's effective bundle may include stricter
            // group or classification rules. Never echo policy text here.
            let policy = org_core::get_meta_conn(conn, "org_policy")?
                .map(|raw| serde_json::from_str::<org_core::OrgPolicy>(&raw))
                .transpose()?.unwrap_or_default();
            let fresh = observed.as_ref().filter(|o|o.observed_at_ms<=now && now<o.expires_at_ms);
            let report = assess(conn, &profile, fresh, keys.as_deref(), now)?;
            let (revision, etag) = control::revision(conn)?;
            let body = json!({
                "schema": "pod.compliance/1",
                "org_id": state.org_id,
                "as_of_ms": now,
                "revision": revision,
                "etag": etag,
                "available_frameworks": PACKS,
                "profile": profile,
                "org_policy": {"require_local_stt":policy.require_local_stt},
                "diagnostics": report.findings,
                "audit_chain": report.audit_chain,
                "collector": report.collector,
                "credential_scan":report.credential_scan,
                "scope": "Selected control checks and recorded reviews only. No legal certification."
            });
            Ok((body, etag))
        })
    }).await
}

async fn posture(
    State(state): State<AppState>,
    bearer: Bearer,
) -> Result<impl axum::response::IntoResponse, ApiError> {
    let (data, etag) = snapshot(state, bearer).await?;
    Ok(([(header::ETAG, etag)], Json(data)))
}

async fn audit(State(state): State<AppState>, bearer: Bearer) -> Result<Json<Value>, ApiError> {
    let key = state.signing_key.clone();
    let (payload, _) = snapshot(state, bearer).await?;
    let signature = key.sign_b64(&canonical_json_bytes(&payload));
    Ok(Json(
        json!({"algorithm":"Ed25519","public_key":key.public_key_b64(),
        "signing_key_id":format!("sha256:{}",sha256_hex(key.public_key_bytes())),
        "signature":signature,"payload":payload}),
    ))
}

async fn write(
    state: AppState,
    bearer: Bearer,
    headers: HeaderMap,
    operation: impl FnOnce(&Connection, &Profile, &Principal, i64) -> Result<(), ApiError>
        + Send
        + 'static,
) -> Result<Json<Value>, ApiError> {
    blocking(move || {
        wall_transaction(&state, TransactionBehavior::Immediate, |conn, now| {
            let actor = signed_admin(conn, &bearer)?;
            if !headers.contains_key(header::IF_MATCH) {
                return Err(ApiError::new(
                    StatusCode::PRECONDITION_REQUIRED,
                    "revision_required",
                    "send If-Match with the posture ETag",
                ));
            }
            control::check(conn, &headers)?;
            let p = Profile::read(conn)?;
            operation(conn, &p, &actor, now)?;
            let (revision, etag) = control::revision(conn)?;
            Ok(Json(
                json!({"ok":true,"org_id":state.org_id,"revision":revision,"etag":etag}),
            ))
        })
    })
    .await
}

async fn frameworks(
    State(state): State<AppState>,
    bearer: Bearer,
    headers: HeaderMap,
    Json(Object(update)): Json<Object<Update>>,
) -> Result<Json<Value>, ApiError> {
    write(state, bearer, headers, move |conn, old, who, _| {
        let next = old.updated(update)?;
        if *old == next {
            return Ok(());
        }
        let gates = next.gates();
        // A changed clause under a reused ID cannot inherit the prior review.
        for (id, clause) in old.gates() {
            if gates.get(&id) != Some(&clause) {
                conn.execute(
                    "DELETE FROM compliance_attestations WHERE setting_key=?1",
                    [id],
                )?;
            }
        }
        let serialized = serde_json::to_string(&next)?;
        conn.execute(
            "INSERT INTO compliance_profile VALUES (1,?1)
             ON CONFLICT(singleton) DO UPDATE SET profile_json=excluded.profile_json",
            [&serialized],
        )?;
        let metadata = json!({
            "frameworks": next.frameworks,
            "profile_sha256": sha256_hex(serialized.as_bytes())
        });
        record_audit(
            conn,
            Some(&who.user_id),
            "compliance.frameworks",
            "org",
            "success",
            &who.noting(metadata),
        )?;
        Ok(())
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Attestation {
    setting_key: String,
    owner: String,
    reviewed_at_ms: i64,
    expires_at_ms: i64,
}

async fn attest(
    State(state): State<AppState>,
    bearer: Bearer,
    headers: HeaderMap,
    Json(Object(body)): Json<Object<Attestation>>,
) -> Result<Json<Value>, ApiError> {
    write(state, bearer, headers, move |conn, p, who, now| {
        let key = &body.setting_key;
        let gates = p.gates();
        let Some((_, clause)) = gates.get(key) else {
            return Err(ApiError::bad_request(
                "unknown_gate",
                "select an active organizational review",
            ));
        };
        if !profile::label(&body.owner)
            || body.reviewed_at_ms <= 0
            || body.reviewed_at_ms > now
            || body.expires_at_ms <= now
        {
            return Err(ApiError::bad_request(
                "invalid_review",
                "provide owner, completed review date and future expiry",
            ));
        }
        conn.execute(
            "INSERT INTO compliance_attestations
             (setting_key,clause,owner,reviewed_at_ms,expires_at_ms,recorded_by,recorded_at_ms)
             VALUES (?1,?2,?3,?4,?5,?6,?7)
             ON CONFLICT(setting_key) DO UPDATE SET clause=excluded.clause,owner=excluded.owner,
             reviewed_at_ms=excluded.reviewed_at_ms, expires_at_ms=excluded.expires_at_ms,
             recorded_by=excluded.recorded_by, recorded_at_ms=excluded.recorded_at_ms",
            params![
                key,
                clause,
                body.owner,
                body.reviewed_at_ms,
                body.expires_at_ms,
                who.user_id,
                now
            ],
        )?;
        let metadata = json!({
            "reviewed_at_ms": body.reviewed_at_ms,
            "expires_at_ms": body.expires_at_ms,
            "owner_sha256": sha256_hex(body.owner.as_bytes()),
            "clause_sha256": sha256_hex(clause.as_bytes())
        });
        record_audit(
            conn,
            Some(&who.user_id),
            "compliance.attest",
            key,
            "success",
            &who.noting(metadata),
        )?;
        Ok(())
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Remediation {
    setting_key: String,
}

async fn remediate(
    State(state): State<AppState>,
    bearer: Bearer,
    headers: HeaderMap,
    Json(Object(body)): Json<Object<Remediation>>,
) -> Result<Json<Value>, ApiError> {
    let keys = if body.setting_key.starts_with("mcps.")
        || body.setting_key.starts_with("connectors.")
        || body.setting_key.starts_with("budgets.group.")
    {
        let checked = state.clone();
        let auth = bearer.clone();
        blocking(move || {
            checked.db.with_conn(|conn| signed_admin(conn, &auth))?;
            Ok(evidence::credentials())
        })
        .await?
    } else {
        Some(Vec::new())
    };
    write(state, bearer, headers, move |conn, p, who, now| {
        // Only direct configuration observations have fixes. Recompute under the writer lock.
        let mut settings = Vec::new();
        settings::inspect(conn, p, now, &mut settings)?;
        for row in &mut settings {
            row.protect_identifier(keys.as_deref());
        }
        let key = &body.setting_key;
        let fix = settings
            .into_iter()
            .find(|d| &d.setting_key == key)
            .and_then(|d| d.fix)
            .ok_or_else(|| {
                ApiError::conflict("no_fix", "no automatic remediation for this setting")
            })?;
        fix.apply(conn, &who.user_id, now)?;
        let mut verified = Vec::new();
        settings::inspect(conn, p, now, &mut verified)?;
        if !verified
            .iter()
            .any(|d| &d.setting_key == key && d.status == "compliant")
        {
            return Err(ApiError::conflict(
                "verification_failed",
                "setting did not pass after remediation",
            ));
        }
        record_audit(
            conn,
            Some(&who.user_id),
            "compliance.remediate",
            key,
            "success",
            &who.noting(json!({"verified":true})),
        )?;
        Ok(())
    })
    .await
}
