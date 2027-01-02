//! Organization-wide native templates, separate from member artifact instances.
mod validation;

use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::HeaderMap;
use axum::routing::get;
use axum::{Json, Router};
use org_core::{auth, control, record_audit, sha256_hex, ApiError, AppState, Principal};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/v1/org/artifact-types",
            get(list).put(publish_named).delete(remove_named),
        )
        .route(
            "/v1/org/artifact-types/{type_id}",
            get(fetch).put(publish).delete(remove),
        )
        .layer(DefaultBodyLimit::max(128 * 1024))
}

#[derive(Serialize)]
struct Entry {
    type_id: String,
    spec: Value,
}

#[derive(Serialize)]
struct Catalog {
    artifact_types: Vec<Entry>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    incompatible: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_after: Option<String>,
}

#[derive(Deserialize)]
struct Page {
    after: Option<String>,
}

fn missing() -> ApiError {
    ApiError::not_found("artifact_type_not_found", "artifact type not found")
}

// Check the bearer and read the catalog from the same snapshot. Runners also
// have the member role but do not represent an organization member.
fn read<T>(
    state: &AppState,
    headers: &HeaderMap,
    query: impl FnOnce(&Connection) -> Result<T, ApiError>,
) -> Result<Json<T>, ApiError> {
    let token = auth::bearer_from_headers(headers)?;
    state.db.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        let principal = auth::authenticate_token(&tx, &token)?;
        if principal.is_runner || !principal.can_read_scope("org") {
            return Err(ApiError::forbidden(
                "forbidden",
                "organization membership required",
            ));
        }
        let response = query(&tx)?;
        tx.commit()?;
        Ok(Json(response))
    })
}

fn entry(type_id: String, raw: String) -> Result<Entry, ApiError> {
    let corrupt = || ApiError::internal("invalid stored artifact type");
    let spec = serde_json::from_str(&raw).map_err(|_| corrupt())?;
    validation::definition(&type_id, &spec).map_err(|_| corrupt())?;
    Ok(Entry { type_id, spec })
}

async fn list(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(page): Query<Page>,
) -> Result<Json<Catalog>, ApiError> {
    read(&state, &headers, |conn| {
        if let Some(after) = &page.after {
            validation::check_id(after)?;
        }
        // Reserve room for the list envelope, one slug and the JSON
        // framing per entry. Count incompatible rows against the page too.
        const PAGE: usize = (pod_ui_v1::CATALOG_PAGE_BYTES - 256)
            / (pod_ui_v1::MAX_SPEC_BYTES + pod_ui_v1::MAX_SLUG_LEN + 64);
        let mut stmt = conn.prepare(
            "SELECT type_id, definition_json FROM artifact_types
             WHERE type_id > ?1 ORDER BY type_id LIMIT ?2",
        )?;
        let mut rows = stmt.query(params![page.after.as_deref().unwrap_or(""), PAGE + 1])?;
        let mut artifact_types = Vec::new();
        let mut incompatible = Vec::new();
        let mut next_after = None;
        let mut last = None;
        while let Some(row) = rows.next()? {
            if artifact_types.len() + incompatible.len() == PAGE {
                next_after = last;
                break;
            }
            let id: String = row.get(0)?;
            last = Some(id.clone());
            match entry(id.clone(), row.get(1)?) {
                Ok(valid) => artifact_types.push(valid),
                Err(_) => incompatible.push(id),
            }
        }
        Ok(Catalog {
            artifact_types,
            incompatible,
            next_after,
        })
    })
}

async fn fetch(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Entry>, ApiError> {
    read(&state, &headers, |conn| {
        validation::check_id(&id)?;
        let raw = conn
            .query_row(
                "SELECT definition_json FROM artifact_types WHERE type_id=?1",
                [&id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(missing)?;
        entry(id, raw)
    })
}

fn require_publisher(principal: &Principal) -> Result<(), ApiError> {
    if principal.is_runner || !principal.can_manage_scope("org") {
        return Err(ApiError::forbidden(
            "forbidden",
            "organization administrator required",
        ));
    }
    Ok(())
}

// Collection mutations use the same handlers and authorization as the
// named routes. DELETE is deliberately scoped to one explicit type_id.
#[derive(Deserialize)]
struct Named {
    type_id: String,
}

async fn publish_named(
    state: State<AppState>,
    principal: Principal,
    headers: HeaderMap,
    body: Json<Value>,
) -> Result<Json<Entry>, ApiError> {
    let id = body["type_id"].as_str().unwrap_or_default().to_owned();
    publish(state, principal, headers, Path(id), body).await
}

async fn remove_named(
    state: State<AppState>,
    principal: Principal,
    headers: HeaderMap,
    Query(named): Query<Named>,
) -> Result<Json<Value>, ApiError> {
    remove(state, principal, headers, Path(named.type_id)).await
}

async fn publish(
    State(state): State<AppState>,
    principal: Principal,
    headers: HeaderMap,
    Path(type_id): Path<String>,
    Json(spec): Json<Value>,
) -> Result<Json<Entry>, ApiError> {
    require_publisher(&principal)?;
    validation::definition(&type_id, &spec)?;
    let raw = serde_json::to_string(&spec)?;
    state.db.write(|conn| {
        control::recheck(conn, &headers, &principal)?;
        conn.execute(
            "INSERT INTO artifact_types (type_id,definition_json) VALUES (?1,?2)
             ON CONFLICT(type_id) DO UPDATE SET definition_json=excluded.definition_json",
            params![type_id, raw],
        )?;
        record_audit(
            conn,
            Some(&principal.user_id),
            "artifact_type.publish",
            &type_id,
            "success",
            &principal.noting(json!({"sha256": sha256_hex(raw.as_bytes())})),
        )?;
        Ok(())
    })?;
    Ok(Json(Entry { type_id, spec }))
}

async fn remove(
    State(state): State<AppState>,
    principal: Principal,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    require_publisher(&principal)?;
    validation::check_id(&id)?;
    state.db.write(|conn| {
        control::recheck(conn, &headers, &principal)?;
        let raw: String = conn
            .query_row(
                "DELETE FROM artifact_types WHERE type_id=?1 RETURNING definition_json",
                [&id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(missing)?;
        record_audit(
            conn,
            Some(&principal.user_id),
            "artifact_type.delete",
            &id,
            "success",
            &principal.noting(json!({"sha256": sha256_hex(raw.as_bytes())})),
        )?;
        Ok(())
    })?;
    Ok(Json(json!({"ok": true, "type_id": id})))
}
