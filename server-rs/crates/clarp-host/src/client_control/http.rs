use super::*;
use crate::edge::Principal;
use axum::{Extension, http::HeaderMap};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    routing::{get, post, put},
};
use queue::Dispatch;

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/client-control/devices", get(all))
        .route(
            "/client-control/devices/{device_id}/state",
            get(state).put(sync),
        )
        .route("/client-control/state", post(upload))
        .route("/client-control/state/delta", post(upload_delta))
        .route("/client-control/devices/{device_id}/commands", get(catalog))
        .route("/client-control/devices/{device_id}/ui", get(ui))
        .route("/client-control/schema", get(describe))
        .route("/client-control/commands", post(send))
        .route("/client-control/devices/{device_id}/pending", get(pending))
        .route(
            "/client-control/commands/{command_id}/receipt",
            post(receipt),
        )
        .route("/client-control/commands/{command_id}", get(command))
        .route("/client-control/history", get(history))
        .route("/client-control/presets", get(saved))
        .route("/client-control/presets/{name}", put(save).delete(remove))
        .route(
            "/client-control/devices/{device_id}/snapshot",
            post(capture),
        )
        .route(
            "/client-control/devices/{device_id}/rollback",
            post(rollback),
        )
}

type Reply = Result<Json<Value>>;

/// Which chats the one who asks may read.
async fn readers(app: &App, p: &Principal, headers: &HeaderMap) -> Result<LeftOut> {
    let by = crate::bound_privacy::reader_of(app, Some(p), headers).await?;
    Ok(LeftOut::of(app, by))
}

async fn all(State(app): State<App>, Extension(p): Extension<Principal>, h: HeaderMap) -> Reply {
    let mut devices = devices(&app, "all").await?;
    let readers = readers(&app, &p, &h).await?;
    for device in &mut devices {
        screen::state_for(&readers, &mut device["state"]);
    }
    Ok(Json(json!({ "devices": devices })))
}

async fn state(
    State(app): State<App>,
    Path(id): Path<String>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
) -> Reply {
    let mut state = device(&app, &id).await?.view(app.clock.now_ms());
    screen::state_for(&readers(&app, &p, &headers).await?, &mut state);
    Ok(Json(state))
}

async fn upload(
    app: State<App>,
    p: Extension<Principal>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Reply {
    let id = text(&body, "device_id")?.to_owned();
    sync(app, Path(id), p, headers, Json(body)).await
}

async fn upload_delta(
    State(app): State<App>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Reply {
    let id = text(&body, "device_id")?.to_owned();
    report_delta(&app, &id, body, Some(attribution::app_key(&p, &headers)?))
        .await
        .map(Json)
}

async fn catalog(State(app): State<App>, Path(id): Path<String>) -> Reply {
    let d = device(&app, &id).await?;
    Ok(Json(
        json!({"device_id":id, "online":d.online(app.clock.now_ms()),
        "last_seen_ms":d.last_seen_ms, "commands":schema::catalog(&d.state)}),
    ))
}

async fn ui(
    State(app): State<App>,
    Path(id): Path<String>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
) -> Reply {
    let mut d = device(&app, &id).await?;
    screen::state_for(&readers(&app, &p, &headers).await?, &mut d.state);
    Ok(Json(
        json!({"device_id":id, "online":d.online(app.clock.now_ms()),
        "last_seen_ms":d.last_seen_ms, "ui":d.state["ui"]}),
    ))
}

async fn sync(
    State(app): State<App>,
    Path(id): Path<String>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Reply {
    let _guard = app.client_control.writer.lock().await;
    keep_state(&app, &id, body, Some(attribution::app_key(&p, &headers)?))
        .await
        .map(Json)
}

#[derive(Deserialize)]
struct Filter {
    #[serde(alias = "device")]
    device_id: Option<String>,
    limit: Option<usize>,
}

async fn describe(
    State(app): State<App>,
    Query(filter): Query<Filter>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
) -> Reply {
    let readers = readers(&app, &p, &headers).await?;
    let target = filter.device_id.as_deref().unwrap_or("all");
    schema::describe(&app, target, &readers).await.map(Json)
}

async fn send(
    State(app): State<App>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
    Json(mut req): Json<Dispatch>,
) -> Reply {
    let by = crate::bound_privacy::reader_of(&app, Some(&p), &headers).await?;
    req.source = if p.is_agent_request(&headers) || !p.connector_owner(&app) {
        attribution::source(&app, &by).or_else(|| Some(attribution::unknown()))
    } else {
        None
    };
    let readers = LeftOut::of(&app, by);
    let turn = crate::edge::turn_of(&headers);
    queue::dispatch(app, req, false, turn, &readers)
        .await
        .map(Json)
}

async fn pending(
    State(app): State<App>,
    Path(id): Path<String>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
) -> Reply {
    let readers = readers(&app, &p, &headers).await?;
    if p == Principal::Administrator
        && device(&app, &id)
            .await?
            .sign_in
            .is_some_and(|v| !v.is_empty())
    {
        return queue::history(&app, &id, usize::MAX, true, &readers)
            .await
            .map(Json);
    }
    if let Some(key) = attribution::sign_in(&p, &headers) {
        return queue::hand_out(&app, &id, key).await.map(Json);
    }
    queue::history(&app, &id, usize::MAX, true, &readers)
        .await
        .map(Json)
}

async fn receipt(
    State(app): State<App>,
    Path(id): Path<String>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Reply {
    let key = attribution::app_key(&p, &headers)?;
    let readers = readers(&app, &p, &headers).await?;
    queue::receipt(app, id, body, Some(key), readers)
        .await
        .map(Json)
}

async fn command(
    State(app): State<App>,
    Path(id): Path<String>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
) -> Reply {
    let readers = readers(&app, &p, &headers).await?;
    queue::command(&app, &id, &readers).await.map(Json)
}

async fn history(
    State(app): State<App>,
    Query(filter): Query<Filter>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
) -> Reply {
    let readers = readers(&app, &p, &headers).await?;
    queue::history(
        &app,
        filter.device_id.as_deref().unwrap_or("all"),
        filter.limit.unwrap_or(50),
        false,
        &readers,
    )
    .await
    .map(Json)
}

async fn saved(State(app): State<App>) -> Reply {
    presets(&app).await.map(Json)
}

async fn save(State(app): State<App>, Path(name): Path<String>, Json(body): Json<Value>) -> Reply {
    preset(&app, &name, Some(body)).await.map(Json)
}

async fn remove(State(app): State<App>, Path(name): Path<String>) -> Reply {
    preset(&app, &name, None).await.map(Json)
}

async fn capture(State(app): State<App>, Path(id): Path<String>) -> Reply {
    snapshot(&app, &id).await.map(Json)
}

#[derive(Default, Deserialize)]
struct Restore {
    #[serde(default)]
    actor: String,
    #[serde(default)]
    wait_ms: u64,
}

async fn rollback(
    State(app): State<App>,
    Path(id): Path<String>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
    body: Option<Json<Restore>>,
) -> Reply {
    let req = body.map(|Json(v)| v).unwrap_or_default();
    let by = crate::bound_privacy::reader_of(&app, Some(&p), &headers).await?;
    let source = if p.is_agent_request(&headers) || !p.connector_owner(&app) {
        attribution::source(&app, &by).or_else(|| Some(attribution::unknown()))
    } else {
        None
    };
    let readers = LeftOut::of(&app, by);
    queue::dispatch(
        app,
        Dispatch {
            source,
            target: id,
            action: "preset.apply".into(),
            params: json!({}),
            actor: req.actor,
            wait_ms: req.wait_ms,
            force: false,
        },
        true,
        crate::edge::turn_of(&headers),
        &readers,
    )
    .await
    .map(Json)
}
