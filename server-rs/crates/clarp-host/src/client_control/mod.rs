//! Client controls. A Host serializes read/modify/write operations, including event
//! publication. A disconnected request must not cancel a commit or its notification.
mod cli;
mod http;
mod queue;
mod schema;
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;

use axum::http::StatusCode;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::collections::HashMap;
use tokio::sync::{Mutex, oneshot};

use crate::edge::{ApiError, App};
use crate::kept::{self, Key, Kind};
pub(crate) use cli::tool;
pub(crate) use http::routes;

type Result<T> = std::result::Result<T, ApiError>;
type Row = (&'static str, String, Vec<u8>);
type Waiters = HashMap<String, oneshot::Sender<Value>>;

#[derive(Default)]
pub struct Bus {
    writer: Mutex<Waiters>,
}

/// The platforms an app may report. Each is also a target that selects its devices.
const PLATFORMS: &[&str] = &["ios", "desktop", "android"];

const DEVICES: &str = "client-control-devices";
const PRESETS: &str = "client-control-presets";
const SNAPSHOTS: &str = "client-control-snapshots";
const COMMANDS: &str = "client-control-commands";
const INDEX: &str = "client-control-index";
pub(crate) const KEPT: &[Kind] = &[
    Kind::rows(DEVICES, Key::Secret, kept::fits::<Device>),
    Kind::rows(PRESETS, Key::Secret, kept::json),
    Kind::rows(SNAPSHOTS, Key::Secret, kept::json),
    Kind::rows(COMMANDS, Key::Plain, kept::json).when_read(),
    Kind::book(INDEX, Key::Plain, kept::fits::<queue::Index>).when_read(),
];

fn bad(message: &str) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, message)
}
fn missing(message: &str) -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, message)
}
fn storage<E>(_: E) -> ApiError {
    ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "client_control_storage")
}

fn row(kind: &'static str, key: &str, value: &impl Serialize) -> Result<Row> {
    Ok((
        kind,
        key.into(),
        serde_json::to_vec(value).map_err(storage)?,
    ))
}

async fn read<T: DeserializeOwned>(app: &App, kind: &'static str, key: &str) -> Result<Option<T>> {
    let bytes = app
        .fleet
        .kept_book(kind, key.into())
        .await
        .map_err(storage)?;
    bytes
        .map(|b| serde_json::from_slice(&b).map_err(storage))
        .transpose()
}

async fn list<T: DeserializeOwned>(app: &App, kind: &'static str) -> Result<Vec<(String, T)>> {
    app.fleet
        .kept_listed(kind)
        .await
        .map_err(storage)?
        .into_iter()
        .map(|(k, b)| Ok((k, serde_json::from_slice(&b).map_err(storage)?)))
        .collect()
}

#[derive(Serialize, Deserialize)]
struct Device {
    revision: u64,
    last_seen_ms: i64,
    state: Value,
}

impl Device {
    fn online(&self, now: i64) -> bool {
        now.saturating_sub(self.last_seen_ms) < 90_000
    }
    fn view(&self, now: i64) -> Value {
        let mut value = self.state.clone();
        value["online"] = json!(self.online(now));
        value["last_seen_ms"] = json!(self.last_seen_ms);
        value["revision"] = json!(self.revision);
        value
    }
}

async fn state_row(app: &App, id: &str, state: Value) -> Result<(u64, Row)> {
    if !names_a_device(id)
        || state["device_id"] != id
        || !state["platform"]
            .as_str()
            .is_some_and(|platform| PLATFORMS.contains(&platform))
        || !state["settings"].is_object()
        || !schema::valid_extensions(&state)
    {
        return Err(bad("invalid_device_state"));
    }
    let revision = read::<Device>(app, DEVICES, id)
        .await?
        .map_or(1, |d| d.revision + 1);
    let device = Device {
        state,
        revision,
        last_seen_ms: app.clock.now_ms(),
    };
    Ok((revision, row(DEVICES, id, &device)?))
}

async fn devices(app: &App, target: &str) -> Result<Vec<Value>> {
    let now = app.clock.now_ms();
    let mut found = Vec::new();
    for (id, device) in list::<Device>(app, DEVICES).await? {
        if target == "all" || target == id || device.state["platform"] == target {
            let s = &device.state;
            found.push(
                json!({"device_id":id,"name":s["name"],"platform":s["platform"],
                "active_route":s["active_route"],"active_host_id":s["active_host_id"],
                "online":device.online(now),"last_seen_ms":device.last_seen_ms,"revision":device.revision,"state":s}),
            );
        }
    }
    Ok(found)
}

async fn device(app: &App, id: &str) -> Result<Device> {
    read(app, DEVICES, id)
        .await?
        .ok_or_else(|| missing("unknown_device"))
}

/// Whether this is the name of one device, and not of several.
pub(crate) fn names_a_device(id: &str) -> bool {
    !id.trim().is_empty() && id != "all" && !PLATFORMS.contains(&id)
}

/// What the app on a device last said of itself, `None` where it never did.
pub(crate) async fn reported(app: &App, id: &str) -> Result<Option<Value>> {
    let device = read::<Device>(app, DEVICES, id).await?;
    Ok(device.map(|device| device.view(app.clock.now_ms())))
}

/// Keeps what the app on a device says of itself now.
pub(crate) async fn report(app: &App, id: &str, state: Value) -> Result<u64> {
    let _guard = app.client_control.writer.lock().await;
    let (revision, row) = state_row(app, id, state).await?;
    app.fleet.keep_together(vec![row]).await.map_err(storage)?;
    Ok(revision)
}

/// Has one device do something, and waits for its receipt for `wait_ms` at most. Answers the
/// command as it then stands.
pub(crate) async fn run(
    app: &App,
    device: &str,
    (action, params): (&str, Value),
    actor: &str,
    wait_ms: u64,
) -> Result<Value> {
    let request = queue::Dispatch {
        target: device.to_owned(),
        action: action.to_owned(),
        params,
        actor: actor.to_owned(),
        wait_ms,
        force: false,
    };
    let mut sent = queue::dispatch(app.clone(), request, false).await?;
    Ok(sent["commands"][0].take())
}

/// A command as it stands now.
pub(crate) async fn became(app: &App, command: &str) -> Result<Value> {
    queue::command(app, command).await
}

async fn presets(app: &App) -> Result<Value> {
    let items = list::<Value>(app, PRESETS)
        .await?
        .into_iter()
        .collect::<serde_json::Map<_, _>>();
    Ok(json!({"presets":items}))
}

async fn preset(app: &App, name: &str, value: Option<Value>) -> Result<Value> {
    if name.trim().is_empty()
        || value.as_ref().is_some_and(|v| {
            !v["settings"].is_object()
                || ["route", "host_id"]
                    .iter()
                    .any(|k| !v[k].is_null() && !v[k].is_string())
        })
    {
        return Err(bad("invalid_preset"));
    }
    app.fleet
        .keep(
            PRESETS,
            name.into(),
            value.map(|v| v.to_string().into_bytes()),
        )
        .await
        .map_err(storage)?;
    Ok(json!({"ok":true,"name":name}))
}

async fn snapshot(app: &App, target: &str) -> Result<Value> {
    let _guard = app.client_control.writer.lock().await;
    let devices = devices(app, target).await?;
    if devices.is_empty() {
        return Err(missing("unknown_device"));
    }
    let mut saved = Vec::new();
    let mut ids = Vec::new();
    for d in devices {
        let id = text(&d, "device_id")?;
        saved.push(row(SNAPSHOTS, id, &d["state"]["settings"])?);
        ids.push(id.to_owned());
    }
    app.fleet.keep_together(saved).await.map_err(storage)?;
    Ok(json!({"ok":true,"devices":ids}))
}

fn text<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| bad(&format!("missing {k}")))
}
