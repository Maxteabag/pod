//! Exercise the real Host HTTP routes and a separate loopback Live API.
use super::*;
use std::sync::mpsc::{self, Receiver};

const ADMIN: &str = "rtc-test-admin";
const PATH: &str = "/oracle/v2/calls";
const AUDIO: &str = "v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=rtpmap:111 opus/48000/2\r\n";
const VIDEO: &str = "m=video 9 UDP/TLS/RTP/SAVPF 102\r\na=sendonly\r\na=rtpmap:102 H264/90000\r\n";

struct Live {
    address: String,
    requests: Receiver<Value>,
    sockets: Receiver<End>,
    status: Arc<AtomicU64>,
    attach: Arc<AtomicBool>,
}

fn stand_in() -> Live {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let (requests, request) = mpsc::channel();
    let (sockets, socket) = mpsc::channel();
    let status = Arc::new(AtomicU64::new(201));
    let attach = Arc::new(AtomicBool::new(true));
    let (reply_status, accept_attach) = (status.clone(), attach.clone());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut first = [0_u8; 1];
            stream.peek(&mut first).unwrap();
            if first == [b'P'] {
                let mut read = BufReader::new(stream);
                let mut line = String::new();
                read.read_line(&mut line).unwrap();
                assert_eq!(line.trim_end(), "POST /v1/live/sessions HTTP/1.1");
                let mut size = 0;
                let mut local_bearer = false;
                loop {
                    line.clear();
                    read.read_line(&mut line).unwrap();
                    if line == "\r\n" {
                        break;
                    }
                    if let Some((name, value)) = line.split_once(':') {
                        if name.eq_ignore_ascii_case("content-length") {
                            size = value.trim().parse().unwrap();
                        }
                        if name.eq_ignore_ascii_case("authorization") {
                            local_bearer = value.trim() == "Bearer local-live-key";
                        }
                    }
                }
                assert!(local_bearer);
                let mut bytes = vec![0; size];
                read.read_exact(&mut bytes).unwrap();
                let body: Value = serde_json::from_slice(&bytes).unwrap();
                let answer = body["transport"]["sdp"]
                    .as_str()
                    .unwrap()
                    .replace("a=sendonly", "a=recvonly");
                requests.send(body).unwrap();
                let (status, response) = match reply_status.load(Ordering::SeqCst) {
                    201 => (
                        "201 Created",
                        json!({"session":{"id":"live_canonical-id"}, "transport":{"type":"webrtc","sdp":answer}}),
                    ),
                    429 => (
                        "429 Too Many Requests",
                        json!({"error":{"code":"credit_balance_exhausted"}}),
                    ),
                    _ => (
                        "400 Bad Request",
                        json!({"error":{"code":"invalid_request"}}),
                    ),
                };
                let response = response.to_string();
                let mut stream = read.into_inner();
                write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).unwrap();
                continue;
            }
            if !accept_attach.load(Ordering::SeqCst) {
                drop(stream);
                continue;
            }
            #[allow(clippy::result_large_err)]
            let check = |req: &tungstenite::handshake::server::Request, response| {
                assert_eq!(
                    req.uri().path(),
                    "/v1/live/sessions/live_canonical-id/attach"
                );
                assert!(req.uri().query().is_none());
                assert!(req.headers()["authorization"] == "Bearer local-live-key");
                Ok(response)
            };
            let Ok(socket) = tungstenite::accept_hdr(stream, check) else {
                continue;
            };
            let end = End::of(
                socket,
                Arc::new(|event| match event["type"].as_str() {
                    Some("session.close") => Some(json!({
                        "type":"session.closed", "reason":"close_requested",
                        "usage":{"seconds":49.5,"active_seconds":45,"paused_seconds":4.5}
                    })),
                    Some("session.input_audio.mute") => {
                        Some(json!({"type":"session.input_audio.muted"}))
                    }
                    Some("session.input_audio.unmute") => {
                        Some(json!({"type":"session.input_audio.unmuted"}))
                    }
                    _ => None,
                }),
            );
            end.says(&json!({"type":"session.started", "session":{"id":"live_canonical-id","expires_at":2_000_000_000}}));
            if sockets.send(end).is_err() {
                break;
            }
        }
    });
    Live {
        address,
        requests: request,
        sockets: socket,
        status,
        attach,
    }
}

fn offer(attempt: &str, sdp: &str, contact: &str) -> Value {
    json!({
        "attempt_id":attempt, "sdp":sdp, "oracle_session":contact, "mode":"api",
        "delegation_strategy":"direct_contact"
    })
}

fn incoming(snapshot: &Value) -> Vec<Value> {
    snapshot["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| serde_json::from_str(row["json"].as_str().unwrap()).unwrap())
        .collect()
}

#[test]
fn oracle_webrtc_exchanges_sdp_and_runs_the_canonical_conversation() {
    let live = stand_in();
    let place = Place::new("oracle-webrtc");
    let host = place.start_without(
        ADMIN,
        &[],
        &[
            ("CLARP_OPENAI_BASE_URL", &live.address),
            ("OPENAI_API_KEY", "local-live-key"),
        ],
        &["GEMINI_API_KEY", "CLARP_LIVE_ENDPOINT"],
    );
    let theo = host.new_agent("Theo");
    let (phone, _) = pair(&host, "WebRTC phone", "full");
    let (other, _) = pair(&host, "Other phone", "full");
    let (limited, _) = pair(&host, "Limited", "limited");
    let cap = host.ask_as(&phone, "GET", "/oracle/v2/capability", None);
    assert_eq!(cap.0, 200);
    for key in ["available", "webrtc", "video"] {
        assert_eq!(cap.1[key], true);
    }
    assert_eq!(cap.1["transport"], "webrtc");
    assert_eq!(cap.1["model"], "gpt-live-1.2");
    assert_eq!(host.get("/oracle/status")["v2_tinkered"]["webrtc"], true);
    assert_eq!(
        host.get("/server-info")["contract"]["features"]["oracle_openai_live_video"],
        265
    );
    let status_path =
        |id: &str, cursor: u64| format!("{PATH}/status?attempt_id={id}&after={cursor}");
    let sdp = format!("{AUDIO}{VIDEO}");
    let first = offer("with-video", &sdp, &theo);
    assert_eq!(host.ask_as(&limited, "POST", PATH, Some(&first)).0, 403);
    let (status, created) = host.ask_as(&phone, "POST", PATH, Some(&first));
    assert_eq!(status, 200, "{created}");
    assert_eq!(
        created,
        json!({
            "attempt_id":"with-video", "session_id":"live_canonical-id", "mode":"api",
            "model":"gpt-live-1.2", "voice":"marin", "video":true,
            "sdp":sdp.replace("a=sendonly", "a=recvonly")
        })
    );
    assert_eq!(
        host.ask_as(&phone, "POST", PATH, Some(&first)),
        (200, created)
    );
    assert_eq!(
        host.ask_as(&other, "GET", &status_path("with-video", 0), None)
            .0,
        410
    );

    let posted = live.requests.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(posted["transport"], json!({"type":"webrtc","sdp":sdp}));
    assert_eq!(posted["session"]["model"], "gpt-live-1.2");
    assert_eq!(
        posted["session"]["audio"],
        json!({"output":{"voice":"marin"}})
    );
    assert_eq!(posted["session"]["delegation"], json!({"type":"client"}));
    assert!(
        posted["session"]["instructions"]
            .as_str()
            .unwrap()
            .contains(&theo)
    );
    assert!(live.requests.try_recv().is_err());
    let socket = live.sockets.recv_timeout(Duration::from_secs(2)).unwrap();
    let poll = |after| {
        host.ask_as(&phone, "GET", &status_path("with-video", after), None)
            .1
    };
    let mut opened = Value::Null;
    wait_for("the canonical context", || {
        opened = poll(0);
        incoming(&opened)
            .iter()
            .any(|event| event["type"] == "oracle_v2.context")
    });
    let thread = incoming(&opened)
        .into_iter()
        .find(|event| event["type"] == "oracle_v2.context")
        .unwrap()["thread_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let cursor = opened["cursor"].as_u64().unwrap();
    let pcm = clarp_kernel::python::b64encode(&[0xe8, 0x03].repeat(240));
    socket.says(&json!({"type":"session.input_audio.append","audio":pcm}));
    socket.says(&json!({"type":"session.output_audio.delta","delta":pcm,"start_ms":1,"end_ms":10}));
    socket.says(
        &json!({"type":"session.input_transcript.delta","event_id":"transcript-1",
        "delta":"Check the pump pressure", "start_ms":0, "end_ms":100}),
    );
    socket.says(
        &json!({"type":"session.output_transcript.delta","event_id":"transcript-2",
        "delta":"I'll check with the agent.", "start_ms":150, "end_ms":250}),
    );
    socket.says(&json!({"type":"conversation.delegation.created","delegation":{"id":"del_pump"}}));
    socket.says(&json!({"type":"session.usage.updated","usage":{"seconds":12}}));
    let output = socket.told_with("session.thinking.append", "operation_id");
    assert_eq!(output["delegation_id"], "del_pump");
    assert!(
        socket
            .of_kind("session.thinking.append")
            .iter()
            .any(|event| event["delegation_id"] == "del_pump" && event["content"] == "")
    );
    let mut work = Value::Null;
    wait_for("the canonical work snapshot", || {
        work = poll(cursor);
        work["work"].as_array().is_some_and(|rows| !rows.is_empty())
    });
    assert_eq!(work["work"][0]["session"], theo);
    assert!(
        work["work"][0]["request"]
            .as_str()
            .unwrap()
            .contains("pump pressure")
    );
    assert_eq!(work["usage"]["seconds"], 12);
    assert!(
        work["events"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["cursor"].as_u64().unwrap() > cursor)
    );
    assert!(
        incoming(&work)
            .iter()
            .any(|event| event["type"] == "session.input_transcript.delta")
    );
    assert!(
        incoming(&work)
            .iter()
            .any(|event| event["type"] == "session.output_transcript.delta")
    );
    assert!(
        poll(work["cursor"].as_u64().unwrap())["events"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["cursor"].as_u64().unwrap() > work["cursor"].as_u64().unwrap())
    );
    assert!(socket.of_kind("session.start").is_empty());
    assert!(socket.of_kind("session.input_audio.append").is_empty());
    assert!(!incoming(&work).iter().any(|event| matches!(
        event["type"].as_str(),
        Some("session.output_audio.delta" | "session.input_audio.append")
    )));

    let altered = offer("with-video", AUDIO, &theo);
    assert_eq!(host.ask_as(&phone, "POST", PATH, Some(&altered)).0, 409);

    let command = |event: Value| {
        host.ask_as(
            &phone,
            "POST",
            &format!("{PATH}/control"),
            Some(&json!({"attempt_id":"with-video","event":event})),
        )
    };
    for kind in ["session.input_audio.mute", "session.input_audio.unmute"] {
        assert_eq!(
            command(json!({"type":kind})),
            (200, json!({"accepted":true}))
        );
        socket.told_of(kind, 1);
    }
    assert_eq!(
        command(json!({"type":"session.input_audio.append","audio":"AAAA"})).0,
        400
    );
    assert_eq!(command(json!({"type":"oracle_v2.interrupt"})).0, 200);
    socket.told_of("session.instructions.append", 1);
    assert_eq!(
        command(json!({"type":"oracle_v2.context.add", "context_id":"ctx-1",
        "text":"Check the north gauge", "submit":true}))
        .0,
        200
    );
    socket.told_with("session.thinking.append", "Check the north gauge");
    wait_for("the canonical context receipt", || {
        incoming(&poll(cursor)).iter().any(|event| {
            event["type"] == "oracle_v2.context"
                && event["context_id"] == "ctx-1"
                && event["items"][0]["content_hash"].is_string()
        })
    });

    let close = |attempt: &str| {
        host.ask_as(
            &phone,
            "POST",
            &format!("{PATH}/close"),
            Some(&json!({"attempt_id":attempt})),
        )
    };
    let (status, closed) = close("with-video");
    assert_eq!(status, 200, "{closed}");
    assert_eq!(closed["closed"], true);
    assert_eq!(closed["usage"]["seconds"], 49.5);
    assert_eq!(closed["usage"]["usage_final"], true);
    assert!(closed["usage"]["voice_estimate_usd"].is_null());
    assert_eq!(socket.told_of("session.close", 1).len(), 1);
    socket.ends();
    assert_eq!(close("with-video"), (200, closed));

    let mut audio = offer("audio-only", AUDIO, &theo);
    audio["thread_id"] = json!(thread);
    let (code, created) = host.ask_as(&phone, "POST", PATH, Some(&audio));
    assert_eq!(code, 200, "{created}");
    assert_eq!(created["video"], false);
    let posted = live.requests.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(posted["transport"]["sdp"], AUDIO);
    assert!(
        posted["session"]["input"]
            .to_string()
            .contains("pump pressure"),
        "{posted}"
    );
    assert!(
        posted["session"]["input"]
            .to_string()
            .contains("Check the north gauge")
    );
    let second = live.sockets.recv_timeout(Duration::from_secs(2)).unwrap();
    let (accepted, _) = host.ask_as(
        &phone,
        "POST",
        &format!("{PATH}/control"),
        Some(&json!({
            "attempt_id":"audio-only", "event":{"type":"session.close"}
        })),
    );
    assert_eq!(accepted, 200);
    let (code, final_audio) = close("audio-only");
    assert_eq!(code, 200, "{final_audio}");
    assert_eq!(final_audio["usage"]["usage_final"], true);
    assert!(final_audio["usage"]["voice_estimate_usd"].is_number());
    second.ends();
}

#[test]
fn oracle_webrtc_reports_provider_errors_and_disconnect_without_final_usage() {
    let live = stand_in();
    let place = Place::new("oracle-webrtc-errors");
    let world = [(
        "CLARP_LIVE_ENDPOINT",
        live.address.replacen("http:", "ws:", 1),
    )];
    let without = ["OPENAI_API_KEY", "CLARP_OPENAI_BASE_URL", "GEMINI_API_KEY"];
    let host = place.start_without(ADMIN, &[], &[(world[0].0, &world[0].1)], &without);
    let create = |host: &Host, id| host.ask("POST", PATH, Some(&offer(id, AUDIO, "")));
    assert_eq!(create(&host, "no-key").0, 503);
    assert_eq!(host.get("/oracle/v2/capability")["webrtc"], false);
    assert!(live.requests.try_recv().is_err());
    drop(host);

    let place = Place::new("oracle-webrtc-provider-errors");
    let host = place.start_without(
        ADMIN,
        &[],
        &[
            (world[0].0, &world[0].1),
            ("OPENAI_API_KEY", "local-live-key"),
        ],
        &["CLARP_OPENAI_BASE_URL", "GEMINI_API_KEY"],
    );
    live.status.store(429, Ordering::SeqCst);
    let (status, error) = create(&host, "exhausted");
    assert_eq!(status, 429);
    assert!(
        error["error"]
            .as_str()
            .unwrap()
            .contains("credit_balance_exhausted")
    );
    assert_eq!(create(&host, "exhausted").0, 410);
    live.status.store(400, Ordering::SeqCst);
    assert_eq!(create(&host, "invalid-upstream").0, 502);
    live.status.store(201, Ordering::SeqCst);
    live.attach.store(false, Ordering::SeqCst);
    assert_eq!(create(&host, "no-attach").0, 502);
    live.attach.store(true, Ordering::SeqCst);
    assert_eq!(create(&host, "abandoned").0, 200);
    let socket = live.sockets.recv_timeout(Duration::from_secs(2)).unwrap();
    let status = format!("{PATH}/status?attempt_id=abandoned");
    wait_for("the sideband to publish its initial usage", || {
        host.get(&status)["usage"].is_object()
    });
    live.attach.store(false, Ordering::SeqCst);
    socket.leaves();
    let mut final_snapshot = Value::Null;
    wait_for("the disconnected call to stop", || {
        final_snapshot = host.get(&status);
        final_snapshot["closed"] == true
    });
    assert!(
        final_snapshot["error"]
            .as_str()
            .unwrap()
            .contains("before OpenAI confirmed")
    );
    assert_eq!(final_snapshot["usage"]["usage_final"], false);
    assert_eq!(
        host.ask("GET", &format!("{PATH}/status?attempt_id=missing"), None)
            .0,
        410
    );
    assert_eq!(live.requests.try_iter().count(), 4);
}

#[test]
fn oracle_webrtc_reaps_a_phone_that_never_polls() {
    let live = stand_in();
    let place = Place::new("oracle-webrtc-idle");
    let host = place.start_without(
        ADMIN,
        &[],
        &[
            ("CLARP_OPENAI_BASE_URL", &live.address),
            ("OPENAI_API_KEY", "local-live-key"),
        ],
        &["GEMINI_API_KEY"],
    );
    let (status, result) = host.ask("POST", PATH, Some(&offer("orphan", AUDIO, "")));
    assert_eq!(status, 200, "{result}");
    let socket = live.sockets.recv_timeout(Duration::from_secs(2)).unwrap();
    wait_within(
        "the idle phone's provider session to close",
        Duration::from_secs(40),
        || !socket.of_kind("session.close").is_empty(),
    );
    socket.ends();
    let status = format!("{PATH}/status?attempt_id=orphan");
    wait_for("the orphan's final receipt", || {
        host.get(&status)["closed"] == true
    });
    assert_eq!(host.get(&status)["usage"]["usage_final"], true);
}
