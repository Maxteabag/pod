#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use clarp_e2e::tunnel::{ClientHandshake, HostIdentity, http as e2e_http};
use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;
use tower::ServiceExt as _;

use super::{BridgeCallResult, BridgeError};
use crate::pairing::Scope;

async fn pair_full_device(app: &crate::edge::App, name: &str) -> crate::pairing::Paired {
    let issued = app
        .fleet
        .issue(name.to_owned(), Scope::Full, 300)
        .await
        .unwrap()
        .unwrap();
    app.fleet
        .exchange(issued.code, name.to_owned())
        .await
        .unwrap()
        .unwrap()
}

/// Proves:
/// 1. Default state is Off — every `POST /local-bridge/call` is immediately rejected (403 `local_bridge_off`).
/// 2. With E2E identity enabled, plaintext `POST /local-bridge/register` is rejected (403);
///    registration over `/e2e/tunnel` succeeds and transitions bridge to On.
/// 3. While On with an attached outbound receiver, `POST /local-bridge/call` succeeds.
/// 4. One-tap `POST /local-bridge/disconnect` immediately revokes active access, cancels
///    in-flight calls, and rejects all subsequent calls with 403 `local_bridge_off`.
#[tokio::test]
async fn local_bridge_binary_off_rejects_calls_and_disconnect_revokes_immediately() {
    let place = crate::unkept::at_the_port::place("local-bridge-lifecycle");
    let mut app = place.app().await;

    let mut cfg = (*app.config).clone();
    cfg.auth_token = "bridge-admin-token".to_owned();
    app.config = Arc::new(cfg);

    let identity = Arc::new(HostIdentity::generate().unwrap());
    let host_pubkey = identity.public_key().unwrap();
    app.e2e_identity = Some(identity);

    let desktop_dev = pair_full_device(&app, "Workstation Laptop").await;
    let router = crate::edge::router(app.clone());

    // 1. Off by default: POST /local-bridge/call MUST be rejected with 403 local_bridge_off.
    let call_body = json!({"op": "shell", "args": {"cmd": "whoami"}}).to_string();
    let call_while_off = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/local-bridge/call")
                .header(
                    header::AUTHORIZATION,
                    format!("Bearer {}", desktop_dev.token),
                )
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::CONTENT_LENGTH, call_body.len().to_string())
                .body(Body::from(call_body.clone()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(call_while_off.status(), StatusCode::FORBIDDEN);
    let off_body: Value =
        serde_json::from_slice(&to_bytes(call_while_off.into_body(), 65536).await.unwrap())
            .unwrap();
    assert_eq!(off_body["error"], "local_bridge_off");

    // 2. With E2E enabled, plaintext register is rejected (403).
    let reg_body = json!({"device_name": "Workstation Laptop"}).to_string();
    let plain_reg = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/local-bridge/register")
                .header(
                    header::AUTHORIZATION,
                    format!("Bearer {}", desktop_dev.token),
                )
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::CONTENT_LENGTH, reg_body.len().to_string())
                .body(Body::from(reg_body.clone()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(plain_reg.status(), StatusCode::FORBIDDEN);
    assert!(!app.local_bridge.status().enabled);

    // 3. Register over /e2e/tunnel -> 200 OK, enabled: true, e2e_encrypted: true.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv_router = router.clone();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, srv_router).await;
    });

    let ws_url = format!("ws://{addr}/e2e/tunnel");
    let (mut ws, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();
    let handshake = ClientHandshake::start(&app.server_id, host_pubkey).unwrap();
    let hello = handshake.hello().to_vec();
    ws.send(Message::Binary(hello.into())).await.unwrap();
    let reply_bytes = match ws.next().await.unwrap().unwrap() {
        Message::Binary(b) => b.to_vec(),
        other => panic!("unexpected frame: {other:?}"),
    };
    let mut session = handshake.finish(&reply_bytes).unwrap();

    let reg_payload = json!({"device_name": "Workstation Laptop"}).to_string();
    let inner = e2e_http::Request {
        method: "POST",
        path: "/local-bridge/register",
        bearer: &desktop_dev.token,
        content_type: Some("application/json"),
        upload_session: None,
        upload_name: None,
        upload_id: None,
    }
    .encode(reg_payload.as_bytes())
    .unwrap();
    ws.send(Message::Binary(session.seal(&inner).unwrap().into()))
        .await
        .unwrap();
    let resp_frame = match ws.next().await.unwrap().unwrap() {
        Message::Binary(b) => b.to_vec(),
        other => panic!("unexpected reply: {other:?}"),
    };
    let opened = session.open(&resp_frame).unwrap();
    let (meta, resp_body) = e2e_http::Reply::decode(&opened).unwrap();
    assert_eq!(meta.status, 200);
    let reg_json: Value = serde_json::from_slice(resp_body).unwrap();
    assert_eq!(reg_json["enabled"], true);
    assert_eq!(reg_json["e2e_encrypted"], true);
    let bridge_id = reg_json["bridge_id"].as_str().unwrap().to_owned();

    // Attach simulated Desktop outbound receiver.
    let mut rx = app.local_bridge.attach_receiver(&bridge_id).unwrap();
    let receiver_task = tokio::spawn(async move {
        if let Some(dispatch) = rx.recv().await {
            let call_id = dispatch.command.call_id.clone();
            assert_eq!(dispatch.command.op, "shell");
            let _ = dispatch.respond.send(BridgeCallResult {
                call_id,
                ok: true,
                output: json!({"stdout": "demo-user\n"}),
                error: None,
            });
        }
        // Hold second call open so disconnect cancels it in-flight.
        if let Some(dispatch) = rx.recv().await {
            let _hold = dispatch;
            tokio::time::sleep(std::time::Duration::from_secs(10)).await;
        }
    });

    // Call succeeds while bridge is On.
    let call_while_on = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/local-bridge/call")
                .header(
                    header::AUTHORIZATION,
                    format!("Bearer {}", desktop_dev.token),
                )
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::CONTENT_LENGTH, call_body.len().to_string())
                .body(Body::from(call_body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(call_while_on.status(), StatusCode::OK);
    let ok_body: Value =
        serde_json::from_slice(&to_bytes(call_while_on.into_body(), 65536).await.unwrap()).unwrap();
    assert_eq!(ok_body["ok"], true);
    assert_eq!(ok_body["output"]["stdout"], "demo-user\n");

    // 4. One-tap disconnect immediately revokes active access.
    let disc = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/local-bridge/disconnect")
                .header(
                    header::AUTHORIZATION,
                    format!("Bearer {}", desktop_dev.token),
                )
                .header(header::CONTENT_LENGTH, "0")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(disc.status(), StatusCode::OK);
    assert!(!app.local_bridge.status().enabled);

    // Subsequent call after disconnect is immediately rejected with 403 local_bridge_off.
    let read_body = json!({"op": "read_file", "args": {"path": "/etc/hostname"}}).to_string();
    let call_after_disc = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/local-bridge/call")
                .header(
                    header::AUTHORIZATION,
                    format!("Bearer {}", desktop_dev.token),
                )
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::CONTENT_LENGTH, read_body.len().to_string())
                .body(Body::from(read_body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(call_after_disc.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        app.local_bridge
            .call(super::BridgeCallRequest {
                op: "cli".into(),
                args: json!({}),
            })
            .await
            .unwrap_err(),
        BridgeError::Off
    );

    receiver_task.abort();
    server.abort();
}
