//! Opt-in encrypted transport over direct or carried Host sockets.

mod checkpoint;
pub use checkpoint::{command, identity_from_environment};

use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes, to_bytes};
use axum::extract::{Extension, State};
use axum::http::{HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use clarp_e2e::tunnel::{E2eSession, HostIdentity, MAX_PLAINTEXT, http};
use serde_json::json;
use tokio::sync::Semaphore;
use tokio::time::timeout;
use tower::ServiceExt as _;
use zeroize::Zeroizing;

use crate::edge::{App, Principal};
use crate::line::{Heard, Line, Socket, Told};
use crate::pairing::Scope;

/// Unforgeable request extension attached exclusively by `/e2e/tunnel` after verifying the
/// E2E session handshake. Plaintext HTTP requests never carry this marker.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ViaE2eTunnel;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const IDLE_TIMEOUT: Duration = Duration::from_secs(120);
const HTTP_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone)]
struct Tunnel {
    identity: Arc<HostIdentity>,
    host_id: String,
    app: App,
    inner: Router,
    slots: Arc<Semaphore>,
}

pub(crate) fn at_edge(app: App, inner: Router) -> Router {
    let Some(identity) = app.e2e_identity.clone() else {
        return inner;
    };
    let tunnel = Tunnel {
        identity,
        host_id: app.server_id.clone(),
        app,
        inner: inner.clone(),
        slots: Arc::new(Semaphore::new(64)),
    };
    // This single path takes the socket before HTTP authentication. Inner requests go through
    // the original router, including device scope, startup, and bound-privacy middleware.
    inner.merge(
        Router::new()
            .route("/e2e/tunnel", get(upgrade))
            .with_state(tunnel),
    )
}

async fn upgrade(State(tunnel): State<Tunnel>, socket: Socket) -> Response {
    let Ok(permit) = tunnel.slots.clone().try_acquire_owned() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    socket.open(move |mut line| async move {
        let _permit = permit;
        if serve(&tunnel, &mut line).await.is_err() {
            let _ = line
                .tell(Told::Close(1008, "E2E session closed".to_owned()))
                .await;
        }
    })
}

async fn serve(tunnel: &Tunnel, line: &mut Line) -> Result<(), ()> {
    let Ok(Some(Heard::Bytes(hello))) = timeout(HANDSHAKE_TIMEOUT, line.heard()).await else {
        return Err(());
    };
    let (reply, mut session) = tunnel
        .identity
        .accept(&tunnel.host_id, &hello)
        .map_err(|_| ())?;
    if !line.tell(Told::Bytes(reply)).await {
        return Ok(());
    }
    while let Ok(Some(frame)) = timeout(IDLE_TIMEOUT, line.heard()).await {
        let Heard::Bytes(frame) = frame else {
            return Err(());
        };
        let reply = answer(tunnel, &mut session, &frame).await?;
        if !line.tell(Told::Bytes(reply)).await {
            return Ok(());
        }
    }
    Ok(())
}

async fn answer(tunnel: &Tunnel, session: &mut E2eSession, frame: &[u8]) -> Result<Vec<u8>, ()> {
    let message = session.open(frame).map_err(|_| ())?;
    let (metadata, body) = http::Request::decode(&message).map_err(|_| ())?;
    let response = dispatch(tunnel, metadata, body).await?;
    let plaintext = http::Reply {
        status: response.0.as_u16(),
        content_type: response.1.as_ref().and_then(|value| value.to_str().ok()),
    }
    .encode(&response.2)
    .map_err(|_| ())?;
    session.seal(&plaintext).map_err(|_| ())
}

async fn dispatch(
    tunnel: &Tunnel,
    metadata: http::Request<'_>,
    body: &[u8],
) -> Result<(StatusCode, Option<HeaderValue>, bytes::Bytes), ()> {
    let method = Method::from_bytes(metadata.method.as_bytes()).map_err(|_| ())?;
    let uri: Uri = metadata.path.parse().map_err(|_| ())?;
    if !matches!(
        method,
        Method::GET | Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    ) || !uri.path().starts_with('/')
        || uri.path().starts_with("//")
        || uri.scheme().is_some()
        || uri.authority().is_some()
        || tunnel
            .app
            .fleet
            .directory()
            .device(metadata.bearer)
            .is_none()
    {
        return Err(());
    }
    // An administrator alias takes precedence over device authentication in the inner router.
    if tunnel
        .app
        .config
        .administrator_aliases()
        .iter()
        .any(|alias| alias == metadata.bearer)
    {
        return Err(());
    }
    let authorization = zeroize::Zeroizing::new(format!("Bearer {}", metadata.bearer));
    let mut bearer = HeaderValue::from_str(&authorization).map_err(|_| ())?;
    drop(authorization);
    bearer.set_sensitive(true);
    let mut request = axum::http::Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, bearer)
        .header(header::CONTENT_LENGTH, body.len().to_string());
    if let Some(content_type) = metadata.content_type {
        request = request.header(header::CONTENT_TYPE, content_type);
    }
    if metadata.method == "POST" && metadata.path == "/upload" {
        if let Some(session) = metadata.upload_session {
            request = request.header("x-session", session);
        }
        if let Some(name) = metadata.upload_name {
            request = request.header("x-file-name", name);
        }
        if let Some(id) = metadata.upload_id {
            request = request.header("x-upload-id", id);
        }
    }
    // No ConnectInfo or caller-provided routing headers. A tunnel principal is a remote device
    // even when the cloud proxy or tunnel client connects from loopback.
    let mut request = request.body(Body::from(body.to_vec())).map_err(|_| ())?;
    request.extensions_mut().insert(ViaE2eTunnel);
    timeout(HTTP_TIMEOUT, async {
        let response = tunnel
            .inner
            .clone()
            .oneshot(request)
            .await
            .map_err(|_| ())?;
        let (head, body) = response.into_parts();
        let bytes = to_bytes(body, MAX_PLAINTEXT - 1024).await.map_err(|_| ())?;
        Ok((
            head.status,
            head.headers.get(header::CONTENT_TYPE).cloned(),
            bytes,
        ))
    })
    .await
    .map_err(|_| ())?
}

/// Inner routes for `/e2e/device-key`. Mounted on the inner router so plaintext HTTP requests
/// hit these handlers and are explicitly rejected with `403 Forbidden` (missing `ViaE2eTunnel`).
pub(crate) fn device_key_routes() -> Router<App> {
    Router::new().route(
        "/e2e/device-key",
        get(device_key_status).post(receive_device_key),
    )
}

fn require_tunnel_full_device(
    app: &App,
    principal: &Principal,
    via_tunnel: Option<&ViaE2eTunnel>,
) -> Result<String, Box<Response>> {
    if via_tunnel.is_none() {
        return Err(Box::new(
            (
                StatusCode::FORBIDDEN,
                Json(json!({
                    "error": "e2e_tunnel_required",
                    "message": "/e2e/device-key requires an attested /e2e/tunnel session"
                })),
            )
                .into_response(),
        ));
    }
    let Principal::Device {
        device_id,
        scope: Scope::Full,
    } = principal
    else {
        return Err(Box::new(
            (
                StatusCode::FORBIDDEN,
                Json(json!({
                    "error": "paired_device_required",
                    "message": "/e2e/device-key requires a full-scope paired device"
                })),
            )
                .into_response(),
        ));
    };
    let is_human_device = app
        .fleet
        .directory()
        .devices
        .values()
        .any(|d| d.device_id == *device_id && !d.agent_issued && d.scope == Scope::Full);
    if !is_human_device {
        return Err(Box::new(
            (
                StatusCode::FORBIDDEN,
                Json(json!({
                    "error": "paired_device_required",
                    "message": "agent-issued or revoked devices cannot release vault keys"
                })),
            )
                .into_response(),
        ));
    }
    Ok(device_id.clone())
}

async fn device_key_status(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    via_tunnel: Option<Extension<ViaE2eTunnel>>,
) -> Response {
    if let Err(resp) =
        require_tunnel_full_device(&app, &principal, via_tunnel.as_ref().map(|e| &e.0))
    {
        return *resp;
    }
    Json(app.managed.status()).into_response()
}

async fn receive_device_key(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    via_tunnel: Option<Extension<ViaE2eTunnel>>,
    body: Bytes,
) -> Response {
    let device_id =
        match require_tunnel_full_device(&app, &principal, via_tunnel.as_ref().map(|e| &e.0)) {
            Ok(id) => id,
            Err(resp) => return *resp,
        };
    if body.len() != 32 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "invalid_key_length",
                "message": "device key release payload must be exactly 32 raw bytes"
            })),
        )
            .into_response();
    }
    let mut raw = Zeroizing::new([0u8; 32]);
    raw.copy_from_slice(&body);
    match app.managed.install_device_key(&device_id, raw) {
        Ok(status) => (StatusCode::OK, Json(status)).into_response(),
        Err(err) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({
                "error": "vault_unlock_failed",
                "message": err
            })),
        )
            .into_response(),
    }
}
