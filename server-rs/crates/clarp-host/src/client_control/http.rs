use super::*;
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

async fn all(State(app): State<App>) -> Reply {
    Ok(Json(json!({"devices":devices(&app,"all").await?})))
}

async fn state(State(app): State<App>, Path(id): Path<String>) -> Reply {
    Ok(Json(device(&app, &id).await?.view(app.clock.now_ms())))
}

async fn upload(app: State<App>, Json(body): Json<Value>) -> Reply {
    let id = text(&body, "device_id")?.to_owned();
    sync(app, Path(id), Json(body)).await
}

async fn upload_delta(State(app): State<App>, Json(body): Json<Value>) -> Reply {
    let id = text(&body, "device_id")?.to_owned();
    report_delta(&app, &id, body).await.map(Json)
}

async fn catalog(State(app): State<App>, Path(id): Path<String>) -> Reply {
    let d = device(&app, &id).await?;
    Ok(Json(
        json!({"device_id":id, "online":d.online(app.clock.now_ms()),
        "last_seen_ms":d.last_seen_ms, "commands":schema::catalog(&d.state)}),
    ))
}

async fn ui(State(app): State<App>, Path(id): Path<String>) -> Reply {
    let d = device(&app, &id).await?;
    Ok(Json(
        json!({"device_id":id, "online":d.online(app.clock.now_ms()),
        "last_seen_ms":d.last_seen_ms, "ui":d.state["ui"]}),
    ))
}

async fn sync(State(app): State<App>, Path(id): Path<String>, Json(body): Json<Value>) -> Reply {
    report(&app, &id, body).await.map(Json)
}

#[derive(Deserialize)]
struct Filter {
    #[serde(alias = "device")]
    device_id: Option<String>,
    limit: Option<usize>,
}

async fn describe(State(app): State<App>, Query(filter): Query<Filter>) -> Reply {
    schema::describe(&app, filter.device_id.as_deref().unwrap_or("all"))
        .await
        .map(Json)
}

async fn send(State(app): State<App>, Json(req): Json<Dispatch>) -> Reply {
    queue::dispatch(app, req, false).await.map(Json)
}

async fn pending(State(app): State<App>, Path(id): Path<String>) -> Reply {
    queue::history(&app, &id, usize::MAX, true).await.map(Json)
}

async fn receipt(State(app): State<App>, Path(id): Path<String>, Json(body): Json<Value>) -> Reply {
    queue::receipt(app, id, body).await.map(Json)
}

async fn command(State(app): State<App>, Path(id): Path<String>) -> Reply {
    queue::command(&app, &id).await.map(Json)
}

async fn history(State(app): State<App>, Query(filter): Query<Filter>) -> Reply {
    queue::history(
        &app,
        filter.device_id.as_deref().unwrap_or("all"),
        filter.limit.unwrap_or(50),
        false,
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
    body: Option<Json<Restore>>,
) -> Reply {
    let req = body.map(|Json(v)| v).unwrap_or_default();
    queue::dispatch(
        app,
        Dispatch {
            target: id,
            action: "preset.apply".into(),
            params: json!({}),
            actor: req.actor,
            wait_ms: req.wait_ms,
            force: false,
        },
        true,
    )
    .await
    .map(Json)
}
