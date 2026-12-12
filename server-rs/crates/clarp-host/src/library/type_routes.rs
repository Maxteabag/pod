//! SOLID port trait and HTTP router for Custom User-Defined Artifact Types (`/artifact-types`).

use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Json, Router};
use clarp_artifacts::custom_types::{
    ArtifactTypeSpec, MAX_SPEC_BYTES, is_valid_slug, project_create_form, starter_templates,
    validate_type_spec,
};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use std::collections::HashMap;

use super::native_ui::catalog;
use super::type_store::{self, StoredArtifactType, TypeSpec, TypeWrite, WriteError};
use crate::edge::{ApiError, App, Principal};

fn write_error(err: WriteError) -> ApiError {
    match err {
        WriteError::Unauthorized => {
            ApiError::new(StatusCode::FORBIDDEN, "verified publishing turn required")
        }
        WriteError::Conflict(reason) => ApiError::new(StatusCode::CONFLICT, reason),
        WriteError::Storage(reason) => ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, reason),
    }
}

/// Narrow SOLID port backing `/artifact-types` and `/artifact-types/{type_id}` CRUD.
///
/// Decouples HTTP contract handling, schema validation, and form projection from concrete
/// disk storage so routes can be contract-tested in memory with zero disk I/O.
pub trait ArtifactTypesPort: Clone + Send + Sync + 'static {
    fn org_connected(&self) -> bool {
        false
    }
    fn can_publish(&self) -> BoxFuture<'_, bool> {
        Box::pin(async { false })
    }
    fn org_types(&self) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async { Err(ApiError::new(StatusCode::CONFLICT, "Org is not connected")) })
    }

    fn native_writer(
        &self,
        principal: Principal,
        headers: HeaderMap,
    ) -> BoxFuture<'_, Result<bool, ApiError>>;

    fn list_artifact_types(&self) -> BoxFuture<'_, Result<Vec<StoredArtifactType>, ApiError>>;

    fn upsert_artifact_type(
        &self,
        spec: TypeSpec,
        operation: TypeWrite,
    ) -> BoxFuture<'_, Result<(StoredArtifactType, bool), ApiError>>;

    fn get_artifact_type(
        &self,
        type_id: String,
    ) -> BoxFuture<'_, Result<Option<StoredArtifactType>, ApiError>>;

    fn delete_artifact_type(
        &self,
        type_id: String,
        native_allowed: bool,
    ) -> BoxFuture<'_, Result<bool, ApiError>>;
}

impl ArtifactTypesPort for App {
    fn org_connected(&self) -> bool {
        catalog::connected(self)
    }
    fn can_publish(&self) -> BoxFuture<'_, bool> {
        Box::pin(catalog::can_publish(self))
    }
    fn org_types(&self) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(catalog::list(self))
    }
    fn native_writer(
        &self,
        principal: Principal,
        headers: HeaderMap,
    ) -> BoxFuture<'_, Result<bool, ApiError>> {
        Box::pin(async move {
            super::events::full(&principal)?;
            if principal == Principal::Tools {
                let token = headers
                    .get(crate::turn_identity::HEADER)
                    .and_then(|v| v.to_str().ok());
                return Ok(crate::turn_identity::presented(self, token)
                    .await?
                    .is_some());
            }
            Ok(true)
        })
    }
    fn list_artifact_types(&self) -> BoxFuture<'_, Result<Vec<StoredArtifactType>, ApiError>> {
        let root = type_store::artifact_types_root(&self.config.data_dir);
        Box::pin(async move {
            tokio::task::spawn_blocking(move || type_store::list(&root))
                .await
                .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?
                .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err))
        })
    }

    fn upsert_artifact_type(
        &self,
        spec: TypeSpec,
        operation: TypeWrite,
    ) -> BoxFuture<'_, Result<(StoredArtifactType, bool), ApiError>> {
        let root = type_store::artifact_types_root(&self.config.data_dir);
        let now_ms = self.clock.now_ms();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || type_store::upsert(&root, &spec, now_ms, operation))
                .await
                .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?
                .map_err(write_error)
        })
    }

    fn get_artifact_type(
        &self,
        type_id: String,
    ) -> BoxFuture<'_, Result<Option<StoredArtifactType>, ApiError>> {
        let root = type_store::artifact_types_root(&self.config.data_dir);
        Box::pin(async move {
            tokio::task::spawn_blocking(move || type_store::get(&root, &type_id))
                .await
                .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?
                .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err))
        })
    }

    fn delete_artifact_type(
        &self,
        type_id: String,
        native_allowed: bool,
    ) -> BoxFuture<'_, Result<bool, ApiError>> {
        let root = type_store::artifact_types_root(&self.config.data_dir);
        Box::pin(async move {
            tokio::task::spawn_blocking(move || type_store::delete(&root, &type_id, native_allowed))
                .await
                .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?
                .map_err(write_error)
        })
    }
}

/// Generic SOLID router for `/artifact-types` and `/artifact-types/{type_id}`.
pub fn routes_for<P: ArtifactTypesPort>() -> Router<P> {
    Router::new()
        .route(
            "/artifact-types",
            get(h_list::<P>)
                .post(h_upsert::<P>)
                .put(h_upsert::<P>)
                .delete(h_delete_query::<P>),
        )
        .route(
            "/artifact-types/{type_id}",
            get(h_get::<P>).put(h_put::<P>).delete(h_delete::<P>),
        )
}

pub(super) fn wire_stored_type(stored: &StoredArtifactType) -> Value {
    let mut row =
        json!({"type_id":stored.spec.id(),"updated_at":stored.updated_at,"source":"custom"});
    match &stored.spec {
        TypeSpec::Fields(spec) => {
            row["spec"] = json!(spec);
            row["create_form"] = project_create_form(spec);
        }
        TypeSpec::Native(def) => {
            row["spec"] = json!(def.portable());
            row["portable_digest"] = json!(def.portable_digest());
            row["has_command"] = json!(def.command.is_some());
            row["has_action_command"] = json!(def.action_command.is_some());
        }
    }
    row
}

fn wire_starter_template(spec: &ArtifactTypeSpec) -> Value {
    json!({
        "type_id": spec.type_id,
        "spec": spec,
        "create_form": project_create_form(spec),
        "source": "starter",
    })
}

/// `GET /artifact-types` — list persisted custom artifact types and built-in starter templates.
async fn h_list<P: ArtifactTypesPort>(
    State(port): State<P>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    if query.get("capabilities").is_some_and(|v| v == "1") {
        return Ok(Json(
            json!({"org_connected":port.org_connected(),"can_publish":port.can_publish().await}),
        ));
    }
    list(&port, query.get("source").map(String::as_str))
        .await
        .map(Json)
}

pub(crate) async fn list<P: ArtifactTypesPort>(
    port: &P,
    source: Option<&str>,
) -> Result<Value, ApiError> {
    match source {
        Some("org") => return port.org_types().await,
        Some("local") | None => {}
        _ => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "expected source=org or local",
            ));
        }
    }
    let stored = port.list_artifact_types().await?;
    let artifact_types: Vec<Value> = stored.iter().map(wire_stored_type).collect();
    let starters: Vec<Value> = starter_templates()
        .iter()
        .map(wire_starter_template)
        .collect();
    Ok(json!({
        "org_connected":port.org_connected(),
        "artifact_types": artifact_types,
        "starter_templates": starters,
        "count": stored.len(),
    }))
}

/// `POST /artifact-types` — validate and create or update a custom [`ArtifactTypeSpec`].
async fn h_upsert<P: ArtifactTypesPort>(
    State(port): State<P>,
    method: axum::http::Method,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    save(
        port,
        principal,
        headers,
        None,
        body,
        method == axum::http::Method::POST,
    )
    .await
}

async fn h_put<P: ArtifactTypesPort>(
    State(port): State<P>,
    AxumPath(id): AxumPath<String>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    save(port, principal, headers, Some(id), body, false).await
}

async fn save<P: ArtifactTypesPort>(
    port: P,
    principal: Principal,
    headers: HeaderMap,
    id: Option<String>,
    body: Bytes,
    creating: bool,
) -> Result<Response, ApiError> {
    if body.len() > MAX_SPEC_BYTES {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "artifact type spec exceeds maximum size",
        ));
    }
    let mut raw: Value = serde_json::from_slice(&body)
        .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "invalid JSON"))?;
    if let Some(id) = id {
        if !raw.is_object() || raw.get("type_id").is_some_and(|key| key != &id) {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "type_id does not match path",
            ));
        }
        raw["type_id"] = json!(id);
    }
    let native = raw.get("schema").is_some()
        || raw.get("spec").is_some()
        || (raw["desktop_only"] == true
            && (raw.get("desktop_layout").is_some() || raw.get("desktop").is_some()));
    let (spec, operation) = if native {
        if !port.native_writer(principal, headers).await? {
            return Err(write_error(WriteError::Unauthorized));
        }
        let declares_generator = raw.get("command").is_some();
        let declares_action = raw.get("action_command").is_some();
        let def = clarp_artifacts::native_ui::Definition::parse(raw)
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
        if def.type_id.is_empty() {
            return Err(ApiError::new(StatusCode::BAD_REQUEST, "type_id required"));
        }
        let operation = if creating {
            TypeWrite::Create
        } else {
            TypeWrite::SaveNative {
                command_given: declares_generator,
                action_given: declares_action,
            }
        };
        (TypeSpec::Native(super::native_ui::clean(def)?), operation)
    } else {
        let spec: ArtifactTypeSpec = serde_json::from_value(raw).map_err(|err| {
            ApiError::new(StatusCode::BAD_REQUEST, format!("invalid JSON: {err}"))
        })?;
        if let Err(validation) = validate_type_spec(&spec) {
            return Ok((
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "error":"invalid artifact type spec","violations":validation.violations,
                })),
            )
                .into_response());
        }
        (TypeSpec::Fields(spec), TypeWrite::SaveFields)
    };
    let (stored, created) = port.upsert_artifact_type(spec, operation).await?;
    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    let mut payload = wire_stored_type(&stored);
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("created".into(), Value::Bool(created));
    }
    Ok((status, Json(payload)).into_response())
}

/// `GET /artifact-types/{type_id}` — fetch one persisted custom artifact type.
async fn h_get<P: ArtifactTypesPort>(
    State(port): State<P>,
    AxumPath(type_id): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    if !is_valid_slug(&type_id) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid artifact type id",
        ));
    }
    let Some(stored) = port.get_artifact_type(type_id).await? else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "artifact type not found",
        ));
    };
    Ok(Json(wire_stored_type(&stored)))
}

/// `DELETE /artifact-types/{type_id}` — delete one persisted custom artifact type.
async fn h_delete<P: ArtifactTypesPort>(
    State(port): State<P>,
    AxumPath(type_id): AxumPath<String>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    if !is_valid_slug(&type_id) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid artifact type id",
        ));
    }
    let native_allowed = port.native_writer(principal, headers).await?;
    let removed = port
        .delete_artifact_type(type_id.clone(), native_allowed)
        .await?;
    if !removed {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "artifact type not found",
        ));
    }
    Ok(Json(json!({ "ok": true, "type_id": type_id })))
}

async fn h_delete_query<P: ArtifactTypesPort>(
    state: State<P>,
    principal: Extension<Principal>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    h_delete(
        state,
        AxumPath(query.get("type_id").cloned().unwrap_or_default()),
        principal,
        headers,
    )
    .await
}
