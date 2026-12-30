use super::*;

/// Static disabled payload retained in agent/turn snapshots for client compatibility.
pub(crate) fn explanations_told(_app: &App) -> Value {
    json!({ "enabled": false, "detail_level": DETAIL_LEVEL })
}

/// Whether agents are told how they speak, as an app is told it.
fn personalities_told(app: &App) -> Value {
    let directory = app.fleet.directory();
    let enabled = crate::telling::personalities(directory.setting(told::PERSONALITIES_KEY));
    json!({ "enabled": enabled })
}

/// `GET /personalities/settings`: whether an agent's tool is told how the agent speaks, or
/// its name alone.
async fn personalities(State(app): State<App>) -> Json<Value> {
    Json(json!({ "settings": personalities_told(&app) }))
}

/// `POST /personalities/settings` with `{enabled}`: turns it on or off, for every agent's
/// next turn. Anything that counts as true in Python turns it on, as there.
async fn set_personalities(
    State(app): State<App>,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    let given = if body.is_empty() {
        json!({})
    } else {
        serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null)
    };
    let Value::Object(changes) = given else {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "bad json"));
    };
    if let Some(enabled) = changes.get("enabled") {
        let kept = if clarp_kernel::live::truthy(enabled) {
            "1"
        } else {
            "0"
        };
        let kept = vec![(told::PERSONALITIES_KEY.to_string(), kept.to_string())];
        app.fleet.set(kept).await?;
    }
    Ok(Json(
        json!({ "ok": true, "settings": personalities_told(&app) }),
    ))
}

/// How the owner has set the herald.
fn herald_kept(app: &App) -> clarp_kernel::herald::Settings {
    use clarp_kernel::herald::{BYPASS_KEY, DISABLED_KEY, SHORT_KEY, Settings};
    let directory = app.fleet.directory();
    Settings::stored(
        directory.setting(DISABLED_KEY),
        directory.setting(SHORT_KEY),
        directory.setting(BYPASS_KEY),
    )
}

/// `GET /herald/settings`: whether an agent whose user is with another raises its hand
/// before it is heard, and how short a reply is that is said at once.
async fn herald(State(app): State<App>) -> Json<Value> {
    Json(herald_kept(&app).screen())
}

/// `POST /herald/settings` with `{disabled?, speak_if_short_chars?,
/// short_reply_bypass_enabled?}`: a change of it, for the next clip. The rules and the
/// words a change is refused in are the Python Host's.
async fn set_herald(
    State(app): State<App>,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    let given = serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null);
    if !given.is_object() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "bad json"));
    }
    let changed = herald_kept(&app).changed(&given);
    let changed = changed.map_err(|why| ApiError::new(StatusCode::BAD_REQUEST, why))?;
    // Only what was named is written, as there: a setting nobody touched keeps following
    // what it is when nothing is kept.
    let named = |key: &str| given.get(key).is_some();
    let kept = changed.kept().into_iter().filter(|(key, _)| {
        use clarp_kernel::herald::{BYPASS_KEY, DISABLED_KEY, SHORT_KEY};
        (key == DISABLED_KEY && named("disabled"))
            || (key == SHORT_KEY && named("speak_if_short_chars"))
            || (key == BYPASS_KEY && named("short_reply_bypass_enabled"))
    });
    let kept: Vec<(String, String)> = kept.collect();
    if !kept.is_empty() {
        app.fleet.set(kept).await?;
    }
    Ok(Json(
        json!({ "ok": true, "settings": herald_kept(&app).told() }),
    ))
}

/// How human voices sound on this Host, as the owner's settings keep it.
fn humanness_kept(app: &App) -> Humanness {
    let directory = app.fleet.directory();
    Humanness::stored(
        directory.setting(told::HUMANNESS_KEY),
        directory.setting(told::HUMANNESS_OF_AGENTS_KEY),
    )
}

/// `GET /voice-humanness`: how human spoken answers sound, from 0 to 10: the Host's level
/// and the levels single agents have of their own.
async fn humanness(State(app): State<App>) -> Json<Value> {
    Json(humanness_kept(&app).told())
}

/// `POST /voice-humanness` with `{default?, agents?: {name: level or nothing}}`: a change
/// of it, for every spoken turn that starts afterwards. The rules and the words a change
/// is refused in are the Python Host's.
async fn set_humanness(
    State(app): State<App>,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    // No body is an empty change; what is no JSON is refused as what is no object.
    let given = if body.is_empty() {
        json!({})
    } else {
        serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null)
    };
    let after = humanness_kept(&app)
        .changed(&given)
        .map_err(|why| ApiError::new(StatusCode::BAD_REQUEST, why))?;
    let (usual, of_agents) = after.kept();
    let kept = vec![
        (told::HUMANNESS_KEY.to_string(), usual),
        (told::HUMANNESS_OF_AGENTS_KEY.to_string(), of_agents),
    ];
    app.fleet.set(kept).await?;
    Ok(Json(humanness_kept(&app).told()))
}

/// `GET /dirs?path=`: the directories a path that is being typed can go on with, for the
/// field an app has for where an agent works.
async fn dirs(Query(query): Query<HashMap<String, String>>) -> Json<Value> {
    let asked = query.get("path").cloned().unwrap_or_default();
    let looked = move || crate::config::directories(&asked, &crate::config::home());
    let (base, matches) = tokio::task::spawn_blocking(looked)
        .await
        .unwrap_or_default();
    Json(json!({ "base": base, "matches": matches }))
}

const AUTOMATION_SPECIAL_TREATMENT_KEY: &str = "automation.special_treatment";

fn automation_special_treatment(app: &App) -> bool {
    let directory = app.fleet.directory();
    directory
        .setting(AUTOMATION_SPECIAL_TREATMENT_KEY)
        .map(|kept| kept.trim().to_lowercase())
        .is_some_and(|kept| ["1", "true", "yes", "on"].contains(&kept.as_str()))
}

async fn automation_settings(State(app): State<App>) -> Json<Value> {
    Json(json!({ "special_treatment": automation_special_treatment(&app) }))
}

async fn set_automation_settings(
    State(app): State<App>,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    let given = if body.is_empty() {
        json!({})
    } else {
        serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null)
    };
    let Value::Object(changes) = given else {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "bad json"));
    };
    if let Some(enabled) = changes.get("special_treatment") {
        let kept = if clarp_kernel::live::truthy(enabled) {
            "1"
        } else {
            "0"
        };
        app.fleet
            .set(vec![(
                AUTOMATION_SPECIAL_TREATMENT_KEY.to_string(),
                kept.to_string(),
            )])
            .await?;
    }
    Ok(Json(json!({
        "ok": true,
        "special_treatment": automation_special_treatment(&app),
    })))
}

async fn remote_post(
    State(app): State<App>,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    let now = app.clock.now_ms();
    let event = clarp_kernel::remote_action::post(&body, now, || ids::secret(12))
        .map_err(|why| bad(&why))?;
    let receipt = clarp_kernel::remote_action::receipt(&event);
    app.hub.ephemeral(event, now);
    Ok(Json(receipt))
}

async fn remote_get(
    State(app): State<App>,
    axum::extract::RawQuery(query): axum::extract::RawQuery,
) -> Result<impl axum::response::IntoResponse, ApiError> {
    let now = app.clock.now_ms();
    let event = clarp_kernel::remote_action::get(query.as_deref().unwrap_or_default(), now)
        .map_err(|why| bad(&why))?;
    app.hub.ephemeral(event, now);
    Ok((
        [(axum::http::header::CONTENT_TYPE, "text/html")],
        clarp_kernel::remote_action::PAGE,
    ))
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/status", get(status))
        .route("/focus", post(focus))
        .route("/application-activity", post(activity))
        .route(
            "/upload",
            post(uploads::upload).layer(axum::extract::DefaultBodyLimit::disable()),
        )
        .route("/upload/chunked/start", post(uploads::start))
        .route(
            "/upload/chunked/{id}",
            axum::routing::put(uploads::append).delete(uploads::abort),
        )
        .route("/upload/chunked/{id}/finish", post(uploads::finish))
        .route(
            "/uploads",
            get(upload_library::list).layer(Extension(std::sync::Arc::new(Mutex::new(false)))),
        )
        .route(
            "/uploads/{id}",
            get(upload_library::get_record).delete(upload_library::delete),
        )
        .route("/uploads/{id}/content", get(upload_library::content))
        .route(
            "/uploads/{id}/original",
            axum::routing::put(upload_library::original::upgrade),
        )
        .route(
            "/upload-file/{session}/{stored_name}",
            get(upload_library::by_name),
        )
        .route(
            "/upload-image/{session}/{name}",
            get(crate::upload_image::get),
        )
        .route("/clog", post(crate::diagnostics::clog))
        .route("/client-log", get(crate::client_events::read))
        .route("/crash", post(app_diagnostics))
        .route(
            "/automation-settings",
            get(automation_settings).post(set_automation_settings),
        )
        .route("/dirs", get(dirs))
        .route(
            "/personalities/settings",
            get(personalities).post(set_personalities),
        )
        .route(
            "/text-turn-ack/settings",
            get(crate::text_turn_ack::get).post(crate::text_turn_ack::set),
        )
        .route("/voice-humanness", get(humanness).post(set_humanness))
        .route("/herald/settings", get(herald).post(set_herald))
        .route("/remote-action", get(remote_get).post(remote_post))
        .merge(crate::controller_actions::routes())
}
