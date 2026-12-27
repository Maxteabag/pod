//! Optional Pod Desktop Local Computer Bridge (Host side).
//!
//! Strictly binary On/Off controlled by the single toggle `"Let my Pod use this computer"`:
//! - **Off:** Zero access to the local machine (every `/local-bridge/call` is immediately rejected).
//! - **On:** Full local access while the computer is awake over an outbound E2E-encrypted channel,
//!   with one-tap disconnect that immediately revokes active access and cancels in-flight calls.

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Extension, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use crate::edge::{ApiError, App, Principal};
use crate::line::{Heard, Socket, Told};
use crate::pairing::Scope;
use crate::privacy_e2e::ViaE2eTunnel;

const CALL_TIMEOUT: Duration = Duration::from_secs(30);
const OUTBOUND_QUEUE_CAP: usize = 64;

/// Public non-secret status of the Local Computer Bridge.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BridgeStatus {
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bridge_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connected_at_ms: Option<i64>,
    pub e2e_encrypted: bool,
}

/// Request payload for `POST /local-bridge/register`.
#[derive(Debug, Default, Deserialize)]
pub struct RegisterRequest {
    #[serde(default)]
    pub device_name: Option<String>,
}

/// Request payload for `POST /local-bridge/call`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BridgeCallRequest {
    /// Operation kind: e.g. `"shell"`, `"read_file"`, `"write_file"`, `"list_dir"`, `"cli"`.
    pub op: String,
    #[serde(default)]
    pub args: Value,
}

/// Outbound command delivered to the connected Desktop receiver.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BridgeCommand {
    pub call_id: String,
    pub op: String,
    pub args: Value,
}

/// Result returned by the connected Desktop receiver for a [`BridgeCommand`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BridgeCallResult {
    pub call_id: String,
    pub ok: bool,
    #[serde(default)]
    pub output: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Internal dispatch envelope sent to an attached receiver.
pub struct BridgeDispatch {
    pub command: BridgeCommand,
    pub respond: oneshot::Sender<BridgeCallResult>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BridgeError {
    Off,
    ReceiverUnavailable,
    Disconnected,
    Timeout,
    InvalidOperation,
}

struct ActiveBridge {
    bridge_id: String,
    device_id: String,
    device_name: String,
    connected_at_ms: i64,
    e2e_encrypted: bool,
    tx: Option<mpsc::Sender<BridgeDispatch>>,
    pending: HashMap<String, oneshot::Sender<BridgeCallResult>>,
}

/// Binary On/Off state desk for the Local Computer Bridge.
#[derive(Default)]
pub struct LocalBridge {
    state: Mutex<Option<ActiveBridge>>,
}

impl LocalBridge {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the current binary On/Off status.
    pub fn status(&self) -> BridgeStatus {
        let Ok(guard) = self.state.lock() else {
            return BridgeStatus {
                enabled: false,
                bridge_id: None,
                device_id: None,
                device_name: None,
                connected_at_ms: None,
                e2e_encrypted: false,
            };
        };
        match guard.as_ref() {
            None => BridgeStatus {
                enabled: false,
                bridge_id: None,
                device_id: None,
                device_name: None,
                connected_at_ms: None,
                e2e_encrypted: false,
            },
            Some(active) => BridgeStatus {
                enabled: true,
                bridge_id: Some(active.bridge_id.clone()),
                device_id: Some(active.device_id.clone()),
                device_name: Some(active.device_name.clone()),
                connected_at_ms: Some(active.connected_at_ms),
                e2e_encrypted: active.e2e_encrypted,
            },
        }
    }

    /// Transitions the bridge to **On** for the authenticated device.
    /// Any previously active session is cleanly disconnected first.
    pub fn register(
        &self,
        device_id: String,
        device_name: String,
        connected_at_ms: i64,
        e2e_encrypted: bool,
    ) -> BridgeStatus {
        let bridge_id = format!("br-{}", crate::ids::uuid());
        let active = ActiveBridge {
            bridge_id: bridge_id.clone(),
            device_id: device_id.clone(),
            device_name: device_name.clone(),
            connected_at_ms,
            e2e_encrypted,
            tx: None,
            pending: HashMap::new(),
        };
        if let Ok(mut guard) = self.state.lock() {
            // Dropping any prior ActiveBridge drops its outbound sender and pending oneshots.
            *guard = Some(active);
        }
        BridgeStatus {
            enabled: true,
            bridge_id: Some(bridge_id),
            device_id: Some(device_id),
            device_name: Some(device_name),
            connected_at_ms: Some(connected_at_ms),
            e2e_encrypted,
        }
    }

    /// Attaches an outbound command receiver to an active bridge session.
    pub fn attach_receiver(
        &self,
        bridge_id: &str,
    ) -> Result<mpsc::Receiver<BridgeDispatch>, BridgeError> {
        let mut guard = self.state.lock().map_err(|_| BridgeError::Disconnected)?;
        let Some(active) = guard.as_mut() else {
            return Err(BridgeError::Off);
        };
        if active.bridge_id != bridge_id {
            return Err(BridgeError::Disconnected);
        }
        let (tx, rx) = mpsc::channel(OUTBOUND_QUEUE_CAP);
        active.tx = Some(tx);
        Ok(rx)
    }

    /// One-tap disconnect: immediately transitions to **Off**, drops the outbound channel, and
    /// revokes all active/in-flight access.
    pub fn disconnect(&self) -> BridgeStatus {
        if let Ok(mut guard) = self.state.lock() {
            let _ = guard.take();
        }
        self.status()
    }

    /// Disconnects only if `bridge_id` is still the active session (used when a receiver stream drops).
    pub fn disconnect_if_matching(&self, bridge_id: &str) {
        if let Ok(mut guard) = self.state.lock()
            && guard
                .as_ref()
                .is_some_and(|active| active.bridge_id == bridge_id)
        {
            let _ = guard.take();
        }
    }

    /// Completes a pending call from a WebSocket receiver frame.
    pub fn complete_call(&self, bridge_id: &str, result: BridgeCallResult) {
        if let Ok(mut guard) = self.state.lock()
            && let Some(active) = guard.as_mut()
            && active.bridge_id == bridge_id
            && let Some(tx) = active.pending.remove(&result.call_id)
        {
            let _ = tx.send(result);
        }
    }

    /// Dispatches a local machine operation to the active Desktop receiver.
    /// When Off, immediately returns `Err(BridgeError::Off)`.
    pub async fn call(&self, req: BridgeCallRequest) -> Result<BridgeCallResult, BridgeError> {
        if req.op.trim().is_empty() || req.op.len() > 64 {
            return Err(BridgeError::InvalidOperation);
        }
        let (tx, rx) = {
            let guard = self.state.lock().map_err(|_| BridgeError::Disconnected)?;
            let Some(active) = guard.as_ref() else {
                return Err(BridgeError::Off);
            };
            let Some(sender) = active.tx.clone() else {
                return Err(BridgeError::ReceiverUnavailable);
            };
            let (resp_tx, resp_rx) = oneshot::channel();
            let dispatch = BridgeDispatch {
                command: BridgeCommand {
                    call_id: format!("call-{}", crate::ids::uuid()),
                    op: req.op,
                    args: req.args,
                },
                respond: resp_tx,
            };
            (sender, (dispatch, resp_rx))
        };

        let (dispatch, resp_rx) = rx;
        tx.send(dispatch)
            .await
            .map_err(|_| BridgeError::Disconnected)?;
        match tokio::time::timeout(CALL_TIMEOUT, resp_rx).await {
            Ok(Ok(result)) => Ok(result),
            Ok(Err(_)) => Err(BridgeError::Disconnected),
            Err(_) => Err(BridgeError::Timeout),
        }
    }
}

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/local-bridge/status", get(status_handler))
        .route("/local-bridge/register", post(register_handler))
        .route("/local-bridge/disconnect", post(disconnect_handler))
        .route("/local-bridge/call", post(call_handler))
        .route("/local-bridge/stream", get(stream_handler))
}

/// Who has the bridge in hand: a device by its id, the administrator, or an agent in its own
/// name.
async fn require_bridge_owner(
    app: &App,
    principal: &Principal,
    headers: &HeaderMap,
    what: &str,
) -> Result<String, ApiError> {
    let refusal = || {
        let why = "Local computer bridge control requires an owner or full-scope paired device";
        let body = json!({ "error": "bridge_owner_required", "message": why });
        ApiError::custom(StatusCode::FORBIDDEN, why, body)
    };
    let owner = principal.connector_owner(app);
    let by = crate::controls::owner_or_agent(app, principal, headers, what, owner, refusal).await?;
    Ok(match principal.device_id() {
        Some(device) => device.to_owned(),
        None if by == clarp_kernel::control::USER => "administrator".to_owned(),
        None => by,
    })
}

async fn status_handler(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
) -> Response {
    let what = "read the local bridge";
    if let Err(why) = require_bridge_owner(&app, &principal, &headers, what).await {
        return why.into_response();
    }
    Json(app.local_bridge.status()).into_response()
}

async fn register_handler(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    via_tunnel: Option<Extension<ViaE2eTunnel>>,
    headers: HeaderMap,
    Json(req): Json<RegisterRequest>,
) -> Response {
    let what = "register the local bridge";
    let device_id = match require_bridge_owner(&app, &principal, &headers, what).await {
        Ok(id) => id,
        Err(why) => return why.into_response(),
    };
    let e2e_encrypted = via_tunnel.is_some();
    if app.e2e_identity.is_some() && !e2e_encrypted {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({
                "error": "e2e_tunnel_required",
                "message": "Local computer bridge registration requires an E2E-encrypted tunnel"
            })),
        )
            .into_response();
    }
    let device_name = req
        .device_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Pod Desktop")
        .to_owned();
    let status =
        app.local_bridge
            .register(device_id, device_name, app.clock.now_ms(), e2e_encrypted);
    (StatusCode::OK, Json(status)).into_response()
}

async fn disconnect_handler(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
) -> Response {
    let what = "disconnect the local bridge";
    if let Err(why) = require_bridge_owner(&app, &principal, &headers, what).await {
        return why.into_response();
    }
    Json(app.local_bridge.disconnect()).into_response()
}

async fn call_handler(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    Json(req): Json<BridgeCallRequest>,
) -> Response {
    let allowed = matches!(
        principal,
        Principal::Administrator
            | Principal::Tools
            | Principal::Device {
                scope: Scope::Full,
                ..
            }
    );
    if !allowed {
        return StatusCode::FORBIDDEN.into_response();
    }
    match app.local_bridge.call(req).await {
        Ok(result) => (StatusCode::OK, Json(result)).into_response(),
        Err(BridgeError::Off) => (
            StatusCode::FORBIDDEN,
            Json(json!({
                "error": "local_bridge_off",
                "message": "Local computer bridge is Off"
            })),
        )
            .into_response(),
        Err(BridgeError::Disconnected) => (
            StatusCode::GONE,
            Json(json!({
                "error": "local_bridge_disconnected",
                "message": "Local computer bridge disconnected"
            })),
        )
            .into_response(),
        Err(BridgeError::ReceiverUnavailable) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({
                "error": "local_bridge_receiver_unavailable",
                "message": "Local computer bridge receiver is not attached"
            })),
        )
            .into_response(),
        Err(BridgeError::Timeout) => (
            StatusCode::GATEWAY_TIMEOUT,
            Json(json!({
                "error": "local_bridge_timeout",
                "message": "Local computer bridge call timed out"
            })),
        )
            .into_response(),
        Err(BridgeError::InvalidOperation) => (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "invalid_bridge_operation",
                "message": "Local computer bridge operation name is invalid"
            })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct StreamQuery {
    bridge_id: String,
}

async fn stream_handler(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    Query(query): Query<StreamQuery>,
    headers: HeaderMap,
    socket: Socket,
) -> Response {
    let what = "stream the local bridge";
    if let Err(why) = require_bridge_owner(&app, &principal, &headers, what).await {
        return why.into_response();
    }
    let rx = match app.local_bridge.attach_receiver(&query.bridge_id) {
        Ok(rx) => rx,
        Err(_) => return StatusCode::GONE.into_response(),
    };
    let bridge = Arc::clone(&app.local_bridge);
    let bridge_id = query.bridge_id;
    socket.open(move |mut line| async move {
        let mut rx = rx;
        loop {
            tokio::select! {
                cmd = rx.recv() => {
                    let Some(dispatch) = cmd else {
                        break;
                    };
                    let call_id = dispatch.command.call_id.clone();
                    let Ok(text) = serde_json::to_string(&dispatch.command) else {
                        continue;
                    };
                    if let Ok(mut guard) = bridge.state.lock()
                        && let Some(active) = guard.as_mut()
                        && active.bridge_id == bridge_id
                    {
                        active.pending.insert(call_id, dispatch.respond);
                    }
                    if !line.tell(Told::Text(text)).await {
                        break;
                    }
                }
                incoming = line.heard() => {
                    match incoming {
                        Some(Heard::Text(text)) => {
                            if let Ok(result) = serde_json::from_str::<BridgeCallResult>(&text) {
                                bridge.complete_call(&bridge_id, result);
                            }
                        }
                        Some(Heard::Bytes(bytes)) => {
                            if let Ok(result) = serde_json::from_slice::<BridgeCallResult>(&bytes) {
                                bridge.complete_call(&bridge_id, result);
                            }
                        }
                        None => break,
                    }
                }
            }
        }
        // Dropping the receiver stream immediately revokes local access.
        bridge.disconnect_if_matching(&bridge_id);
    })
}
