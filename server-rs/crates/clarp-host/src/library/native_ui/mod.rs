//! Native artifacts use the regular library, agent journal and event stream.
//! The registry is consulted once at creation. Definitions are snapshots.
pub(crate) mod catalog;
mod hooks;
use super::*;
use crate::bound_privacy;
use axum::routing::{patch, post};
use clarp_artifacts::custom_types::is_valid_slug;
use clarp_artifacts::native_ui::{self as ui, Definition, Fields};

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/artifacts/{*rest}", patch(edit).put(edit))
        .route("/artifact-types/{type_id}/share", post(share))
}

fn invalid(message: impl Into<String>) -> ApiError {
    refused(StatusCode::BAD_REQUEST, message)
}

fn check_id(id: &str) -> Result<(), ApiError> {
    if is_valid_slug(id) {
        Ok(())
    } else {
        Err(invalid("invalid artifact type id"))
    }
}

async fn local_type(app: &App, id: &str) -> Result<Definition, ApiError> {
    check_id(id)?;
    match app
        .get_artifact_type(id.to_owned())
        .await?
        .map(|row| row.spec)
    {
        Some(TypeSpec::Native(def)) => Ok(def),
        Some(TypeSpec::Fields(_)) => Err(invalid("expected a pod_ui_v1 artifact type")),
        None => Err(refused(StatusCode::NOT_FOUND, "artifact type not found")),
    }
}

pub(super) async fn resolve(app: &App, given: Option<Value>) -> Result<Value, ApiError> {
    let Some(Value::Object(mut fields)) = given else {
        return Err(invalid("expected native UI payload"));
    };
    let data = fields.remove("data").unwrap_or_else(|| json!({}));
    if !data.is_object() {
        return Err(invalid("data must be an object"));
    }
    let remote = fields.get("source").is_some_and(|v| v == "org");
    let def = if let Some(key) = fields.remove("type_id") {
        let id = key.as_str().ok_or_else(|| invalid("expected type_id"))?;
        let source = fields.remove("source").unwrap_or_else(|| json!("local"));
        if !fields.is_empty() {
            return Err(invalid(
                "typed instances accept only type_id, source and data",
            ));
        }
        match source.as_str() {
            Some("org") => catalog::fetch(app, id).await?,
            Some("local") => local_type(app, id).await?,
            _ => return Err(invalid("expected local or org source")),
        }
    } else {
        if let Some(fleeting) = fields.remove("fleeting")
            && fleeting != true
        {
            return Err(invalid("a saved instance needs type_id"));
        }
        // A bare dashboard is already a complete fleeting layout.
        if !fields.contains_key("spec") {
            let mut spec = Fields::new();
            for k in ["header", "sections", "blocks"] {
                if let Some(value) = fields.remove(k) {
                    spec.insert(k.to_owned(), value);
                }
            }
            if !spec.is_empty() {
                fields.insert("spec".into(), Value::Object(spec));
            }
        }
        Definition::parse(Value::Object(fields)).map_err(invalid)?
    };
    let def = clean(def)?;
    Ok(
        json!({"definition":def,"data":artifacts::sanitized(&data),"source":if remote {"org"}else{"local"}}),
    )
}

/// Apply artifact text policy to all displayed fields without rewriting a
/// single byte of a local program.
pub(super) fn clean(def: Definition) -> Result<Definition, ApiError> {
    let mut ready =
        Definition::parse(artifacts::sanitized(&json!(def.portable()))).map_err(invalid)?;
    ready.command = def.command;
    ready.action_command = def.action_command;
    Ok(ready)
}

pub(super) fn preview(
    app: &App,
    member: &Member,
    mut new: New,
    taken_elsewhere: bool,
) -> Result<Value, ApiError> {
    let view = member.agent.view();
    let book = &view.books.artifacts;
    let maker = Maker {
        agent_id: &member.record.agent_id,
        session: &member.record.session,
        persona: &member.record.persona,
    };
    let mut ctx = Ctx {
        now_ms: app.clock.now_ms(),
        token_hex: &mut ids::hex,
        taken: &|id| taken_elsewhere || book.any(id).is_some(),
        published: &view.books.media,
        elsewhere: &|_| false,
        page: &|_| None,
        body: &|_| None,
    };
    new.validate_only = false;
    let checked = book.create(maker, &new, &mut ctx).map_err(conflict)?;
    Ok(
        json!({"valid":true,"schema":ui::SCHEMA,"revision":checked.artifact.payload.get("revision")}),
    )
}

pub(crate) fn snapshot(member: &Member, id: &str) -> Result<Artifact, ApiError> {
    member
        .agent
        .view()
        .books
        .artifacts
        .get(id)
        .filter(|a| a.kind == ui::KIND)
        .cloned()
        .ok_or_else(|| refused(StatusCode::NOT_FOUND, "native artifact not found"))
}

pub(crate) fn holder(app: &App, id: &str) -> Result<Arc<Member>, ApiError> {
    for member in &app.fleet.directory().members {
        let view = member.agent.view();
        if let Some(artifact) = view.books.artifacts.get(id) {
            if artifact.kind != ui::KIND {
                return Err(refused(StatusCode::CONFLICT, "expected native_ui artifact"));
            }
            return Ok(member.clone());
        }
    }
    Err(refused(StatusCode::NOT_FOUND, "artifact not found"))
}

/// Who may change what `maker` made: the owner, the maker itself, and any other agent in its own
/// name ([`crate::controls::acting`]). A private agent's is no other agent's to change, and a
/// private agent changes only its own.
pub(crate) async fn check_maker(
    app: &App,
    maker: &AgentRecord,
    turn: Option<&str>,
    tools: bool,
) -> Result<(), ApiError> {
    let caller = crate::turn_identity::presented(app, turn).await?;
    match &caller {
        None if !tools => return Ok(()),
        Some(caller) if caller.record.session == maker.session => return Ok(()),
        Some(caller) => {
            let reader = bound_privacy::Reader::agent(&caller.record);
            if !bound_privacy::may_read(&reader, maker) {
                return Err(bound_privacy::words_refused(&maker.persona));
            }
            if caller.record.bound() {
                return Err(bound_privacy::words_refused(&caller.record.persona));
            }
        }
        None => {}
    }
    let what = format!("change an artifact of {}", maker.session);
    crate::controls::acting(app, turn, &what).await.map(|_| ())
}

fn turn(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(crate::turn_identity::HEADER)
        .and_then(|h| h.to_str().ok())
}

async fn edit(
    State(app): State<App>,
    Path(id): Path<String>,
    Extension(principal): Extension<Principal>,
    method: axum::http::Method,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    // The library's PUTs share this route: what the user listens to is reported by two.
    if method == axum::http::Method::PUT
        && let Some(path) = artifact_routes::artifact_rest_param(&id)
    {
        if let Some(audio) = path.strip_suffix(playback::PATH) {
            return playback::write(&app, audio, &body, &principal, &headers)
                .await
                .map(Json);
        }
        if let Some(audio) = path.strip_suffix(listening::PATH) {
            return listening::write(&app, audio, &body, &principal, &headers)
                .await
                .map(Json);
        }
    }
    let validate_only = render_spec::validate_only(query.as_deref());
    if method == axum::http::Method::PATCH
        && let Some(answer) =
            audio_edit::edited(&app, &id, &body, &principal, &headers, validate_only).await?
    {
        return Ok(Json(answer));
    }
    let member = holder(&app, &id)?;
    check_maker(
        &app,
        &member.record,
        turn(&headers),
        principal == Principal::Tools,
    )
    .await?;
    let mut fields = object(&body)?;
    if method == axum::http::Method::PATCH
        && let Some(value) = fields.remove("data")
        && fields.insert("data_patch".into(), value).is_some()
    {
        return Err(invalid("ambiguous data patch"));
    }
    update(&app, &member, &id, Value::Object(fields), validate_only)
        .await
        .map(Json)
}

pub(crate) async fn update(
    app: &App,
    member: &Member,
    id: &str,
    data: Value,
    validate_only: bool,
) -> Result<Value, ApiError> {
    if validate_only {
        let view = member.agent.view();
        let mut ctx = Ctx {
            now_ms: app.clock.now_ms(),
            token_hex: &mut ids::hex,
            taken: &|_| false,
            published: &view.books.media,
            elsewhere: &|_| false,
            page: &|_| None,
            body: &|_| None,
        };
        let next = view
            .books
            .artifacts
            .update(id, &data, &mut ctx)
            .map_err(conflict)?;
        return Ok(json!({"valid":true,"revision":next.artifact.payload.get("revision")}));
    }
    let mut done = ask_agent(
        member,
        Want::Update {
            artifact_id: id.to_owned(),
            data,
        },
    )
    .await?;
    libraries::name_row(&app.fleet.directory(), &mut done.artifact);
    Ok(json!({"artifact":done.artifact,"changed":done.changed}))
}

pub(super) async fn operation(
    app: &App,
    id: &str,
    op: &str,
    body: &[u8],
    principal: &Principal,
    headers: &HeaderMap,
    validate_only: bool,
) -> Result<Value, ApiError> {
    let member = holder(app, id)?;
    check_maker(
        app,
        &member.record,
        turn(headers),
        *principal == Principal::Tools,
    )
    .await?;
    let artifact = snapshot(&member, id)?;
    let fields = if body.is_empty() {
        Fields::new()
    } else {
        object(body)?
    };
    match op {
        "promote-type" => promote(app, &artifact, &fields, validate_only).await,
        _ if validate_only => Err(invalid("hook validation is unavailable, nothing ran")),
        "refresh" => hooks::refresh(app, &member, &artifact).await,
        "action" => hooks::action(app, &member, &artifact, &fields).await,
        _ => Err(invalid("unknown native artifact operation")),
    }
}

pub(crate) async fn promote(
    app: &App,
    artifact: &Artifact,
    fields: &Fields,
    validate_only: bool,
) -> Result<Value, ApiError> {
    if fields
        .get("expected_revision")
        .is_some_and(|v| Some(v) != artifact.payload.get("revision"))
    {
        return Err(refused(StatusCode::CONFLICT, "native UI revision conflict"));
    }
    let mut def = ui::definition(&artifact.payload).map_err(invalid)?;
    let type_id = fields
        .get("type_id")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("type_id required"))?;
    check_id(type_id)?;
    def.type_id = type_id.to_owned();
    def.name = fields
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(&artifact.title)
        .trim()
        .to_owned();
    def = clean(def)?;
    def.validate().map_err(invalid)?;
    if validate_only {
        return Ok(json!({"valid":true,"type_id":def.type_id,"spec":def.portable()}));
    }
    let (stored, _) = app
        .upsert_artifact_type(TypeSpec::Native(def), TypeWrite::Create)
        .await?;
    Ok(type_routes::wire_stored_type(&stored))
}

pub(crate) async fn require_publisher(
    app: &App,
    token: Option<&str>,
    tools: bool,
) -> Result<(), ApiError> {
    if crate::turn_identity::presented(app, token).await?.is_none() && tools {
        return Err(refused(
            StatusCode::FORBIDDEN,
            "verified publishing turn required",
        ));
    }
    Ok(())
}

async fn share(
    State(app): State<App>,
    Path(id): Path<String>,
    RawQuery(query): RawQuery,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    require_publisher(&app, turn(&headers), principal == Principal::Tools).await?;
    let check = render_spec::validate_only(query.as_deref());
    let data = if body.is_empty() {
        Fields::new()
    } else {
        object(&body)?
    };
    let digest = data.get("expected_digest").and_then(Value::as_str);
    if !check && digest.is_none() {
        return Err(invalid(
            "share requires the portable_digest of the reviewed type as expected_digest",
        ));
    }
    catalog::share(&app, &id, check, digest).await.map(Json)
}
