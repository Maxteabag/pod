use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use clarp_e2e::tunnel::{ClientHandshake, E2eSession, HostIdentity, http};
use futures_util::{SinkExt as _, StreamExt as _};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::net::{TcpListener as AsyncListener, TcpStream as AsyncStream};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{Error as SocketError, Message, WebSocket, error::ProtocolError, protocol::Role},
};

const CODEX: &str = r#"#!/usr/bin/env python3
import json
import sys

if sys.argv[1:2] != ["exec"]:
    sys.exit(0)
assert "ECIT-PAYROLL-SECRET-99421" in sys.stdin.read()
for event in [
    {"type": "thread.started", "thread_id": "00000000-0000-7000-8000-000000000919"},
    {"type": "turn.started"},
    {"type": "item.completed", "item": {"id": "reply", "type": "agent_message",
                                      "text": "CONFIDENTIAL-REPLY-77103"}},
    {"type": "turn.completed", "usage": {"input_tokens": 1, "cached_input_tokens": 0,
                                        "output_tokens": 1, "reasoning_output_tokens": 0}},
]:
    print(json.dumps(event), flush=True)
"#;

type Socket = WebSocketStream<MaybeTlsStream<AsyncStream>>;

struct Relay {
    url: String,
    streams: Arc<Mutex<Vec<Arc<Trace>>>>,
    listener: tokio::task::JoinHandle<()>,
}

#[derive(Default)]
struct Trace {
    up: Mutex<Vec<u8>>,
    down: Mutex<Vec<u8>>,
}

impl Relay {
    async fn start(host: String) -> Self {
        let listener = AsyncListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/e2e/tunnel", listener.local_addr().unwrap());
        let streams = Arc::new(Mutex::new(Vec::new()));
        let traces = Arc::clone(&streams);
        let listener = tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let trace = Arc::new(Trace::default());
                traces.lock().unwrap().push(trace.clone());
                let host = host.clone();
                tokio::spawn(async move {
                    let upstream = AsyncStream::connect(host).await.unwrap();
                    let (read_client, write_client) = client.into_split();
                    let (read_host, write_host) = upstream.into_split();
                    let _ = tokio::join!(
                        record(read_client, write_host, &trace.up),
                        record(read_host, write_client, &trace.down),
                    );
                });
            }
        });
        Self {
            url,
            streams,
            listener,
        }
    }

    fn assert_no_plaintext(&self, token: &str) {
        let base64_artifact = STANDARD.encode(ARTIFACT);
        let markers: &[&[u8]] = &[
            PROMPT.as_bytes(),
            REPLY.as_bytes(),
            ARTIFACT,
            base64_artifact.as_bytes(),
            token.as_bytes(),
        ];
        let streams = self.streams.lock().unwrap();
        assert_eq!(streams.len(), 5);
        for trace in streams.iter() {
            let up = trace.up.lock().unwrap();
            let down = trace.down.lock().unwrap();
            assert!(up.starts_with(b"GET /e2e/tunnel HTTP/1.1\r\n"));
            assert!(down.starts_with(b"HTTP/1.1 101 "));
            let client_data = up
                .windows(4)
                .position(|bytes| bytes == b"\r\n\r\n")
                .unwrap()
                + 4;
            let server_data = down
                .windows(4)
                .position(|bytes| bytes == b"\r\n\r\n")
                .unwrap()
                + 4;
            assert!(up.len() >= client_data + 32);
            assert!(down.len() >= server_data + 96);
            assert_absent(&up, markers);
            assert_absent(&down, markers);
            assert_decoded_frames_absent(&up[client_data..], Role::Server, markers);
            assert_decoded_frames_absent(&down[server_data..], Role::Client, markers);
        }
    }
}

// WebSocket masking is public to a proxy. Inspect decoded payloads as well as raw wire bytes.
fn assert_decoded_frames_absent(frames: &[u8], receiving_as: Role, markers: &[&[u8]]) {
    let data = std::io::Cursor::new(frames.to_vec());
    let mut socket = WebSocket::from_raw_socket(data, receiving_as, None);
    let mut handshake_seen = false;
    loop {
        match socket.read() {
            Ok(Message::Binary(bytes)) => {
                handshake_seen = true;
                assert_absent(&bytes, markers);
            }
            Ok(Message::Text(text)) => assert_absent(text.as_bytes(), markers),
            Ok(Message::Close(_))
            | Err(SocketError::Protocol(ProtocolError::ResetWithoutClosingHandshake)) => break,
            Ok(_) => (),
            Err(error) => panic!("invalid recorded WebSocket stream: {error}"),
        }
    }
    assert!(handshake_seen);
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.listener.abort();
    }
}

async fn record(
    mut source: impl AsyncRead + Unpin,
    mut dest: impl AsyncWrite + Unpin,
    trace: &Mutex<Vec<u8>>,
) {
    let mut bytes = [0; 4096];
    while let Ok(size) = source.read(&mut bytes).await {
        if size == 0 {
            break;
        }
        trace.lock().unwrap().extend_from_slice(&bytes[..size]);
        if dest.write_all(&bytes[..size]).await.is_err() {
            return;
        }
    }
    let _ = dest.shutdown().await;
}

async fn receive(socket: &mut Socket) -> Message {
    tokio::time::timeout(Duration::from_secs(10), socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap()
}

async fn binary(socket: &mut Socket) -> bytes::Bytes {
    match receive(socket).await {
        Message::Binary(bytes) => bytes,
        other => panic!("expected binary WebSocket frame, got {other:?}"),
    }
}

async fn closed(socket: &mut Socket) {
    assert!(
        matches!(receive(socket).await, Message::Close(Some(frame)) if u16::from(frame.code) == 1008)
    );
}

async fn handshake(relay: &Relay, host_id: &str, pin: [u8; 32]) -> (Socket, E2eSession) {
    let (mut socket, _) = connect_async(&relay.url).await.unwrap();
    let handshake = ClientHandshake::start(host_id, pin).unwrap();
    socket
        .send(Message::Binary(handshake.hello().to_vec().into()))
        .await
        .unwrap();
    let session = handshake.finish(&binary(&mut socket).await).unwrap();
    (socket, session)
}

fn request<'a>(path: &'a str, token: &'a str) -> http::Request<'a> {
    http::Request {
        method: "GET",
        path,
        bearer: token,
        content_type: None,
        upload_session: None,
        upload_name: None,
        upload_id: None,
    }
}

async fn exchange(socket: &mut Socket, session: &mut E2eSession, frame: Vec<u8>) -> (u16, Vec<u8>) {
    socket.send(Message::Binary(frame.into())).await.unwrap();
    let reply = session.open(&binary(socket).await).unwrap();
    let (metadata, body) = http::Reply::decode(&reply).unwrap();
    (metadata.status, body.to_vec())
}

async fn messages_and_upload(
    relay: &Relay,
    host_id: &str,
    pin: [u8; 32],
    token: &str,
    agent: &str,
) {
    let (mut socket, mut session) = handshake(relay, host_id, pin).await;
    let body = json!({"session":agent, "text":PROMPT, "client_msg_id":"private-one"});
    let send = http::Request {
        method: "POST",
        content_type: Some("application/json"),
        ..request("/send", token)
    }
    .encode(body.to_string().as_bytes())
    .unwrap();
    let frame = session.seal(&send).unwrap();
    let (status, answer) = exchange(&mut socket, &mut session, frame).await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&answer));

    let log = format!("/log?session={agent}&limit=100");
    let list = request(&log, token).encode(&[]).unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let frame = session.seal(&list).unwrap();
            let (status, log) = exchange(&mut socket, &mut session, frame).await;
            assert_eq!(status, 200);
            let rows: Value = serde_json::from_slice(&log).unwrap();
            let rows = rows["turns"].as_array().unwrap();
            if rows
                .iter()
                .any(|row| row["role"] == "assistant" && row["text"] == REPLY)
            {
                assert!(
                    rows.iter()
                        .any(|row| row["role"] == "user" && row["text"] == PROMPT)
                );
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();

    let upload = http::Request {
        method: "POST",
        content_type: Some("image/png"),
        upload_session: Some(agent),
        upload_name: Some("archive.png"),
        upload_id: Some("archive-upload-1"),
        ..request("/upload", token)
    }
    .encode(ARTIFACT)
    .unwrap();
    let frame = session.seal(&upload).unwrap();
    let (status, uploaded) = exchange(&mut socket, &mut session, frame).await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&uploaded));

    let uploaded: Value = serde_json::from_slice(&uploaded).unwrap();
    let name = std::path::Path::new(uploaded["path"].as_str().unwrap())
        .file_name()
        .unwrap()
        .to_str()
        .unwrap();
    let url = format!("/upload-image/{agent}/{name}");
    let frame = session
        .seal(&request(&url, token).encode(&[]).unwrap())
        .unwrap();
    assert_eq!(
        exchange(&mut socket, &mut session, frame).await,
        (200, ARTIFACT.to_vec())
    );
    socket.close(None).await.unwrap();
}

#[tokio::test]
async fn relay_wiretap_tampering_replay_and_wrong_pin() {
    let place = Place::new("privacy-wiretap");
    let identity = HostIdentity::generate().unwrap();
    let secret = place.root.join("identity");
    std::fs::write(&secret, identity.seed()).unwrap();
    let codex = place.root.join("codex");
    program(&codex, CODEX);
    let host = place.start_in(
        ADMIN,
        &["--launcher", "direct"],
        &[
            ("POD_E2E_IDENTITY_FILE", secret.to_str().unwrap()),
            ("CLARP_CODEX_PROGRAM", codex.to_str().unwrap()),
        ],
    );
    assert_eq!(host.get("/peers"), json!([]));
    let info = host.get("/server-info");
    assert_eq!(info["contract"]["features"]["e2e_tunnel_v1"], 256);
    let host_id = info["server_id"].as_str().unwrap();
    let (token, _) = pair(&host, "Privacy fixture phone", "full");
    let pin = identity.public_key().unwrap();
    let agent = host.post("/agents", json!({"name":"Privacy", "backend":"codex"}));
    let agent = agent["session"].as_str().unwrap();
    let relay = Relay::start(host.address.clone()).await;
    messages_and_upload(&relay, host_id, pin, &token, agent).await;

    let raw = request("/server-info", &token).encode(&[]).unwrap();
    let (mut socket, mut session) = handshake(&relay, host_id, pin).await;
    let frame = session.seal(&raw).unwrap();
    assert_eq!(
        exchange(&mut socket, &mut session, frame.clone()).await.0,
        200
    );
    socket.send(Message::Binary(frame.into())).await.unwrap();
    closed(&mut socket).await;

    let (mut socket, mut session) = handshake(&relay, host_id, pin).await;
    let mut frame = session.seal(&raw).unwrap();
    // The final byte of the ciphertext immediately precedes the 16-byte Poly1305 tag.
    let ciphertext_byte = frame.len() - 17;
    frame[ciphertext_byte] ^= 1;
    socket.send(Message::Binary(frame.into())).await.unwrap();
    closed(&mut socket).await;

    let (mut socket, mut session) = handshake(&relay, host_id, pin).await;
    let admin = request("/server-info", ADMIN).encode(&[]).unwrap();
    socket
        .send(Message::Binary(session.seal(&admin).unwrap().into()))
        .await
        .unwrap();
    closed(&mut socket).await;

    let (mut socket, _) = connect_async(&relay.url).await.unwrap();
    let impostor = HostIdentity::generate().unwrap();
    let handshake = ClientHandshake::start(host_id, impostor.public_key().unwrap()).unwrap();
    socket
        .send(Message::Binary(handshake.hello().to_vec().into()))
        .await
        .unwrap();
    assert!(matches!(
        handshake.finish(&binary(&mut socket).await),
        Err(clarp_e2e::Error::Authentication)
    ));
    socket.close(None).await.unwrap();
    relay.assert_no_plaintext(&token);
}
