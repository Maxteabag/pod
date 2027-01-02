//! Client controls. A Host serializes read/modify/write operations, including event
//! publication. A disconnected request must not cancel a commit or its notification.
mod attribution;
mod cli;
#[cfg(test)]
pub(crate) use attribution::driven;
pub(crate) use attribution::{
    command_sender, controlled, driven_chat, driving_reader, nameless, scope_request,
    sign_in as stream_key, stream_for, who_acts,
};
mod http;
mod queue;
mod schema;
mod screen;
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;

use axum::http::StatusCode;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use tokio::sync::{Mutex, oneshot};

use crate::bound_privacy::{LeftOut, Reader};
use crate::edge::{ApiError, App};
use crate::kept::{self, Key, Kind};
use clarp_kernel::python;
pub(crate) use cli::tool;
pub(crate) use http::routes;

type Result<T> = std::result::Result<T, ApiError>;
type Row = (&'static str, String, Vec<u8>);
type Waiters = HashMap<String, oneshot::Sender<Value>>;

#[derive(Default)]
pub struct Bus {
    writer: Mutex<Waiters>,
    streams: std::sync::Mutex<HashMap<String, usize>>,
}

impl Bus {
    /// Serialize stream subscription with saving and publishing a command.
    pub(crate) async fn subscribing(&self) -> impl Drop + '_ {
        self.writer.lock().await
    }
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
    #[serde(default)]
    sign_in: Option<String>,
    /// Keep the pairing's origin even when that pairing has since gone.
    #[serde(default)]
    paired_by_agent: bool,
    /// Set by the app's authenticated state report, not by reading a queue.
    #[serde(default)]
    reported: bool,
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

async fn state_row(
    app: &App,
    id: &str,
    mut state: Value,
    sign_in: Option<String>,
) -> Result<(u64, Row, Option<String>)> {
    screen::state_without_words(&mut state);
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
    let previous = read::<Device>(app, DEVICES, id).await?;
    let paired_by_agent = match sign_in.as_deref() {
        Some(key) => !key.is_empty() && !crate::edge::paired_by_the_user(app, key),
        None => previous.as_ref().is_some_and(|old| old.paired_by_agent),
    };
    if paired_by_agent
        && previous.as_ref().is_some_and(|old| {
            !old.paired_by_agent
                && old
                    .sign_in
                    .as_deref()
                    .is_some_and(|id| id.is_empty() || crate::edge::paired_by_the_user(app, id))
        })
    {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "app identity changed"));
    }
    let replacement = sign_in
        .as_ref()
        .filter(|new| {
            previous
                .as_ref()
                .is_some_and(|d| d.sign_in.as_ref() != Some(*new))
        })
        .cloned();
    let revision = previous.as_ref().map_or(1, |d| d.revision + 1);
    let device = Device {
        reported: sign_in.is_some() || previous.as_ref().is_some_and(|d| d.reported),
        paired_by_agent,
        sign_in: sign_in.or_else(|| previous.and_then(|d| d.sign_in)),
        state,
        revision,
        last_seen_ms: app.clock.now_ms(),
    };
    Ok((revision, row(DEVICES, id, &device)?, replacement))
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

/// Names the command catalog a device has: the same for the same catalog, also after a restart,
/// and never the same on two devices. `None` where the device never sent one.
fn catalog_revision(id: &str, commands: &Value) -> Option<String> {
    commands.is_array().then(|| {
        let digest = Sha256::new()
            .chain_update(python::canonical(&json!(id)))
            .chain_update("\n")
            .chain_update(python::canonical(commands))
            .finalize();
        format!("{digest:x}")
    })
}

/// Keeps what the app on a device says of itself now, and answers what the app is told of that.
pub(crate) async fn report(app: &App, id: &str, state: Value) -> Result<Value> {
    let _guard = app.client_control.writer.lock().await;
    keep_state(app, id, state, None).await
}

/// As [`report`], for a state that names the catalog the device already has here in place of
/// sending it again. Refused where that is not the very catalog this Host holds for the device.
async fn report_delta(
    app: &App,
    id: &str,
    mut state: Value,
    sign_in: Option<String>,
) -> Result<Value> {
    let fields = state
        .as_object_mut()
        .ok_or_else(|| bad("invalid_device_state"))?;
    if fields.contains_key("commands") {
        return Err(bad("commands_not_allowed"));
    }
    let named = fields.shift_remove("catalog_revision");
    // Held from the comparison to the write, so that no other report changes the catalog between.
    let _guard = app.client_control.writer.lock().await;
    let commands = read::<Device>(app, DEVICES, id)
        .await?
        .map(|mut device| device.state["commands"].take())
        .filter(|commands| {
            catalog_revision(id, commands).is_some_and(|held| named == Some(json!(held)))
        })
        .ok_or_else(|| ApiError::new(StatusCode::CONFLICT, "catalog_revision_mismatch"))?;
    fields.insert("commands".into(), commands);
    keep_state(app, id, state, sign_in).await
}

/// The caller holds the writer.
async fn keep_state(app: &App, id: &str, state: Value, sign_in: Option<String>) -> Result<Value> {
    let catalog = catalog_revision(id, &state["commands"]);
    let (revision, row, replacement) = state_row(app, id, state, sign_in).await?;
    if let Some(key) = replacement {
        queue::move_app(app, id, key, row).await?;
    } else {
        app.fleet.keep_together(vec![row]).await.map_err(storage)?;
    }
    Ok(json!({"ok":true,"revision":revision,"catalog_revision":catalog}))
}

/// Has one device do something, and waits for its receipt for `wait_ms` at most. Answers the
/// command as it then stands, without what the page says: this answer is kept elsewhere.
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
        source: Some(attribution::unknown()),
        wait_ms,
        force: false,
    };
    let readers = LeftOut::of(app, Reader::Unknown);
    let mut sent = queue::dispatch(app.clone(), request, false, None, &readers).await?;
    Ok(screen::without_words(sent["commands"][0].take()))
}

/// A command as it stands now, whole as in [`run`]: the way back is in its answer.
pub(crate) async fn became(app: &App, command: &str) -> Result<Value> {
    let readers = LeftOut::of(app, Reader::Owner);
    queue::command(app, command, &readers).await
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
