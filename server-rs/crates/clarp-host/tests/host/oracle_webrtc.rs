//! Exercise the real Host HTTP routes and a separate loopback Live API.
use super::*;
use std::sync::mpsc::{self, Receiver};

pub(super) const ADMIN: &str = "rtc-test-admin";
pub(super) const PATH: &str = "/oracle/v2/calls";
pub(super) const AUDIO: &str =
    "v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=rtpmap:111 opus/48000/2\r\n";
const VIDEO: &str = "m=video 9 UDP/TLS/RTP/SAVPF 102\r\na=sendonly\r\na=rtpmap:102 H264/90000\r\n";

pub(super) struct Live {
    pub(super) address: String,
    pub(super) requests: Receiver<Value>,
    pub(super) sockets: Receiver<End>,
    status: Arc<AtomicU64>,
    attach: Arc<AtomicBool>,
    unavailable: Arc<AtomicU64>,
    fail_finalization: Arc<AtomicBool>,
}

pub(super) fn stand_in() -> Live {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let (requests, request) = mpsc::channel();
    let (sockets, socket) = mpsc::channel();
    let status = Arc::new(AtomicU64::new(201));
    let attach = Arc::new(AtomicBool::new(true));
    let (reply_status, accept_attach) = (status.clone(), attach.clone());
    let unavailable = Arc::new(AtomicU64::new(0));
    let retry = unavailable.clone();
    let fail_finalization = Arc::new(AtomicBool::new(false));
    let failed = fail_finalization.clone();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut first = [0_u8; 1];
            stream.peek(&mut first).unwrap();
            if first[0] == b'P' {
                let mut read = BufReader::new(stream);
                let mut line = String::new();
                read.read_line(&mut line).unwrap();
                let path = line.split_whitespace().nth(1).unwrap().to_owned();
                assert!(!path.contains('?'));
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
                let mut body: Value = serde_json::from_slice(&bytes).unwrap();
                let answer = body["transport"]["sdp"]
                    .as_str()
                    .unwrap()
                    .replace("a=sendonly", "a=recvonly");
                body["upstream_path"] = json!(path);
                requests.send(body).unwrap();
                let transport = json!({"type":"webrtc","sdp":answer});
                let (status, response) = match reply_status.load(Ordering::SeqCst) {
                    200 => ("200 OK", json!({"expires_at": 2_000_000_001_i64})),
                    201 => {
                        let response = match path.as_str() {
                            "/v1/live/connections" => json!({
                                "id":"ticket_1", "expires_at":2_000_000_000_i64,"transport":transport,
                            }),
                            "/v1/live/connections/ticket_1" => json!({
                                "id":"ticket_2", "expires_at":2_000_000_002_i64,"transport":transport,
                            }),
                            "/v1/live/sessions" => {
                                json!({"session":{"id":"live_canonical-id"}, "transport":transport})
                            }
                            "/v1/live/sessions/live_instant/fork" => {
                                json!({"session":{"id":"live_fork"}, "transport":transport})
                            }
                            _ => panic!("Unexpected upstream request {path}"),
                        };
                        ("201 Created", response)
                    }
                    404 => ("404 Not Found", json!({})),
                    409 => ("409 Conflict", json!({})),
                    410 => ("410 Gone", json!({})),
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
            let remaining = retry.load(Ordering::SeqCst);
            if let Some(next) = remaining.checked_sub(1)
                && retry
                    .compare_exchange(remaining, next, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok()
            {
                let mut reader = BufReader::new(&mut stream);
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap() > 0 && line != "\r\n" {
                    line.clear();
                }
                stream.write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                continue;
            }
            let mut session_id = String::new();
            #[allow(clippy::result_large_err)]
            let check = |req: &tungstenite::handshake::server::Request, response| {
                let path = req.uri().path();
                let id = path
                    .strip_prefix("/v1/live/sessions/")
                    .unwrap()
                    .strip_suffix("/attach")
                    .unwrap();
                assert!(matches!(
                    id,
                    "live_canonical-id" | "live_instant" | "live_fork"
                ));
                session_id = id.to_owned();
                assert!(req.uri().query().is_none());
                assert!(req.headers()["authorization"] == "Bearer local-live-key");
                Ok(response)
            };
            let Ok(socket) = tungstenite::accept_hdr(stream, check) else {
                continue;
            };
            let failed = failed.clone();
            let end = End::of(
                socket,
                Arc::new(move |event| match event["type"].as_str() {
                    Some("session.close") if failed.load(Ordering::SeqCst) => {
                        Some(json!({"type":"session.closed", "reason":"finalization_failed"}))
                    }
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
            end.says(&json!({"type":"session.started", "session":{"id":session_id,"expires_at":2_000_000_000}}));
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
        unavailable,
        fail_finalization,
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
    assert_eq!(
        posted["session"]["delegation"],
        json!({"type":"client","acknowledgement_delay_ms":800})
    );
    for omitted in ["store", "idle_timeout_s", "wake_policy"] {
        assert!(posted["session"].get(omitted).is_none());
    }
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

const PICKER: &str = "/oracle/voice-provider?provider_models=1";
const PREPARE: &str = "/oracle/v2/calls/prepare";
const REFRESH: &str = "/oracle/v2/calls/refresh";
const ATTACH: &str = "/oracle/v2/calls/attach";
const FORK: &str = "/oracle/v2/calls/fork";
const CAPABILITY: &str = "/oracle/v2/capability";
const CONTROL: &str = "/oracle/v2/calls/control";
const CLOSE: &str = "/oracle/v2/calls/close";

#[test]
fn oracle_webrtc_pack_settings_are_validated_and_persisted() {
    let place = Place::new("oracle-pack-settings");
    let owners = place.root.join("owners.toml");
    std::fs::write(&owners, "# Operator notes\n[muse]\nvoice = 'jade'\n").unwrap();
    let start = || {
        place.start_without(
            ADMIN,
            &["--speech-keys", owners.to_str().unwrap()],
            &[("OPENAI_API_KEY", "local-live-key")],
            &["CLARP_OPENAI_BASE_URL", "GEMINI_API_KEY"],
        )
    };
    let host = start();
    let info = host.get("/server-info");
    assert_eq!(info["contract"]["host"], clarp_host::edge::HOST_CONTRACT);
    assert_eq!(
        info["contract"]["features"]["oracle_openai_live_1_2_pack"],
        266
    );
    let defaults = host.get(PICKER);
    let openai = &defaults["openai"];
    assert_eq!(openai["model"], "gpt-live-1.2");
    assert_eq!(
        openai["models"],
        json!(["gpt-live-1.2", "gpt-live-1.1", "gpt-live-1"])
    );
    assert_eq!(openai["voice"], "marin");
    assert_eq!(openai["speech_eagerness"], "medium");
    assert!(openai["standby_idle_timeout_s"].is_null());
    assert_eq!(openai["standby_vad_threshold"], 0.5);
    assert_eq!(openai["store_sessions"], false);
    let voices = "marin aabha bailin beacon bossa brise calandria cinder compas delta destello flitz gleam halo harema hornero juni lino luciernaga meridian nader nira noeul nuri orkun pearl quartz ripple sandeul senda shida sillage stone tanyang tempo vesper willow yaz yomna";
    assert_eq!(
        openai["voices"],
        json!(voices.split_whitespace().collect::<Vec<_>>())
    );
    for (index, voice) in voices.split_whitespace().enumerate() {
        let method = if index % 2 == 0 { "PUT" } else { "POST" };
        let (status, saved) = host.ask(
            method,
            PICKER,
            Some(&json!({
                "provider":"openai", "voice": format!(" {} ", voice.to_ascii_uppercase()),
            })),
        );
        assert_eq!(status, 200, "{saved}");
        assert_eq!(saved["openai"]["voice"], voice);
    }
    host.post(
        PICKER,
        json!({
            "provider":"openai","speech_eagerness":"high","standby_idle_timeout_s":60,
            "standby_vad_threshold":1,"store_sessions":true,
        }),
    );
    for (field, value) in [
        ("voice", json!("unknown")),
        ("voice", Value::Null),
        ("speech_eagerness", json!("fast")),
        ("standby_idle_timeout_s", json!(4)),
        ("standby_idle_timeout_s", json!(61)),
        ("standby_idle_timeout_s", json!(5.5)),
        ("standby_vad_threshold", json!(-0.1)),
        ("standby_vad_threshold", json!(1.1)),
        ("store_sessions", json!("true")),
    ] {
        let mut request = json!({"provider":"openai", "voice":"marin"});
        request[field] = value;
        assert_eq!(host.ask("PUT", PICKER, Some(&request)).0, 400, "{request}");
    }
    drop(host);
    let host = start();
    let saved = host.get(PICKER);
    assert_eq!(saved["openai"]["voice"], "yomna");
    assert_eq!(saved["openai"]["speech_eagerness"], "high");
    assert_eq!(saved["openai"]["standby_idle_timeout_s"], 60);
    assert_eq!(saved["openai"]["standby_vad_threshold"], 1.0);
    assert_eq!(saved["openai"]["store_sessions"], true);
    let partial = host.post(
        PICKER,
        json!({"provider":"openai", "speech_eagerness":"low"}),
    );
    assert_eq!(partial["openai"]["standby_idle_timeout_s"], 60);
    let cleared = host.post(
        PICKER,
        json!({"provider":"openai","standby_idle_timeout_s":null}),
    );
    assert!(cleared["openai"]["standby_idle_timeout_s"].is_null());
    assert!(
        std::fs::read_to_string(owners)
            .unwrap()
            .contains("# Operator notes")
    );
}

#[test]
fn oracle_webrtc_pack_prepares_refreshes_attaches_and_forks() {
    let live = stand_in();
    let place = Place::new("oracle-pack-instant");
    let owners = place.root.join("owners.toml");
    std::fs::write(&owners, "").unwrap();
    let host = place.start_without(
        ADMIN,
        &["--speech-keys", owners.to_str().unwrap()],
        &[
            ("OPENAI_API_KEY", "local-live-key"),
            ("CLARP_OPENAI_BASE_URL", &live.address),
        ],
        &["GEMINI_API_KEY", "CLARP_LIVE_ENDPOINT"],
    );
    let theo = host.new_agent("Theo");
    let (phone, _) = pair(&host, "Instant phone", "full");
    let (other, _) = pair(&host, "Other phone", "full");
    let read = || live.requests.recv_timeout(Duration::from_secs(2)).unwrap();
    let post = |path, request: &Value| {
        let (status, body, headers) = host.ask_as_headers(&phone, "POST", path, Some(request));
        assert_eq!(status, 200, "{path}: {body}");
        if matches!(path, PREPARE | REFRESH) {
            assert!(
                headers
                    .to_ascii_lowercase()
                    .contains("\r\ncache-control: private, no-store")
            );
        }
        body
    };
    let capability = || host.ask_as(&phone, "GET", CAPABILITY, None).1;
    for flag in [
        "instant_connect",
        "warp_dcid",
        "fork_reconnect",
        "screen_share",
    ] {
        assert_eq!(capability()[flag], true);
        assert_eq!(host.get("/oracle/status")["v2_tinkered"][flag], true);
    }
    host.post(
        PICKER,
        json!({
            "provider":"openai","voice":"vesper","speech_eagerness":"low",
            "standby_idle_timeout_s":5,"standby_vad_threshold":0.25,"store_sessions":true,
        }),
    );
    let sdp = format!("{AUDIO}{VIDEO}");
    let mut offer = offer("instant", &sdp, &theo);
    offer["dcid"] = json!(65534);
    let mut refresh = offer.clone();
    refresh["ticket_id"] = json!("ticket_1");
    let attach = json!({"attempt_id":"instant","ticket_id":"ticket_2","session_id":"live_instant"});
    let fork = json!({"attempt_id":"fork","source_session_id":"live_instant","sdp":sdp,"dcid":0,
        "oracle_session":theo,"delegation_strategy":"direct_contact"});
    for (path, request) in [
        (PREPARE, &offer),
        (REFRESH, &refresh),
        (ATTACH, &attach),
        (FORK, &fork),
    ] {
        assert_eq!(
            host.ask_as(&clarp_host::tool_token(ADMIN), "POST", path, Some(request))
                .0,
            403
        );
    }
    for (path, request) in [
        (PATH, &offer),
        (PREPARE, &offer),
        (REFRESH, &refresh),
        (FORK, &fork),
    ] {
        let mut bad = request.clone();
        bad["dcid"] = json!(65535);
        assert_eq!(host.ask_as(&phone, "POST", path, Some(&bad)).0, 400);
    }
    for (path, request, field) in [
        (ATTACH, &attach, "session_id"),
        (ATTACH, &attach, "ticket_id"),
        (REFRESH, &refresh, "ticket_id"),
        (FORK, &fork, "source_session_id"),
    ] {
        let mut bad = request.clone();
        bad[field] = json!("../live_instant");
        assert_eq!(host.ask_as(&phone, "POST", path, Some(&bad)).0, 400);
    }
    let mut direct = offer.clone();
    direct["attempt_id"] = json!("direct");
    assert_eq!(post(PATH, &direct)["video"], true);
    let body = read();
    assert_eq!(body["upstream_path"], "/v1/live/sessions");
    assert_eq!(body["transport"]["dcid"], 65534);
    assert_eq!(
        body["session"]["audio"],
        json!({"output":{"voice":"vesper"}})
    );
    assert_eq!(
        body["session"]["wake_policy"],
        json!({"type":"speech","vad_threshold":0.25})
    );
    assert_eq!(body["session"]["idle_timeout_s"], 5);
    assert_eq!(body["session"]["speech_eagerness"], "low");
    assert_eq!(
        body["session"]["delegation"]["acknowledgement_delay_ms"],
        800
    );
    assert_eq!(body["session"]["store"], true);
    let direct_socket = live.sockets.recv_timeout(Duration::from_secs(2)).unwrap();

    assert_eq!(
        post(PREPARE, &offer),
        json!({
            "attempt_id":"instant","ticket_id":"ticket_1","expires_at":2_000_000_000_i64,
            "sdp":sdp.replace("a=sendonly","a=recvonly"),"mode":"api","model":"gpt-live-1.2",
            "voice":"vesper","video":true,"speech_eagerness":"low",
        })
    );
    let prepared = read();
    assert_eq!(prepared["upstream_path"], "/v1/live/connections");
    // Each session is told the time it was made at, to the second: the rest is the same.
    let timeless = |session: &Value| {
        let said = session.to_string();
        let (before, from) = said.split_once(r#"\"now\":\""#).unwrap();
        let (_, after) = from.split_once(r#"\""#).unwrap();
        format!("{before}{after}")
    };
    assert_eq!(timeless(&prepared["session"]), timeless(&body["session"]));
    assert_eq!(prepared["transport"], body["transport"]);
    let mute = |attempt_id: &str| json!({"attempt_id":attempt_id,"event":{"type":"session.input_audio.mute"}});
    assert_eq!(post(CONTROL, &mute("direct"))["accepted"], true);
    direct_socket.told_of("session.input_audio.mute", 1);
    live.fail_finalization.store(true, Ordering::SeqCst);
    assert_eq!(post(CLOSE, &json!({"attempt_id":"direct"}))["closed"], true);
    assert!(capability()["last_stored_session_id"].is_null());
    live.fail_finalization.store(false, Ordering::SeqCst);

    assert_eq!(host.ask_as(&other, "POST", REFRESH, Some(&refresh)).0, 404);
    live.status.store(200, Ordering::SeqCst);
    refresh["sdp"] = json!(AUDIO);
    refresh["dcid"] = json!(0);
    assert_eq!(
        post(REFRESH, &refresh),
        json!({
            "attempt_id":"instant","ticket_id":"ticket_1","expires_at":2_000_000_001_i64,
            "replaced":false,"sdp":null,"video":true,
        })
    );
    let kept = read();
    assert_eq!(kept["upstream_path"], "/v1/live/connections/ticket_1");
    assert_eq!(kept["transport"]["dcid"], 0);

    live.status.store(201, Ordering::SeqCst);
    assert_eq!(
        post(REFRESH, &refresh),
        json!({
            "attempt_id":"instant","ticket_id":"ticket_2","expires_at":2_000_000_002_i64,
            "replaced":true,"sdp":AUDIO,"video":false,
        })
    );
    assert_eq!(read()["transport"]["sdp"], AUDIO);
    assert_eq!(host.ask_as(&phone, "POST", REFRESH, Some(&refresh)).0, 404);
    assert_eq!(host.ask_as(&other, "POST", ATTACH, Some(&attach)).0, 404);
    live.unavailable.store(2, Ordering::SeqCst);
    let attached = post(ATTACH, &attach);
    assert_eq!(
        attached,
        json!({
            "attempt_id":"instant","session_id":"live_instant","attached":true,"mode":"api",
            "model":"gpt-live-1.2","voice":"vesper","video":false,
        })
    );
    assert_eq!(post(ATTACH, &attach), attached);
    assert_eq!(live.unavailable.load(Ordering::SeqCst), 0);
    let socket = live.sockets.recv_timeout(Duration::from_secs(2)).unwrap();
    let status_path = format!("{PATH}/status?attempt_id=instant");
    let status = || host.ask_as(&phone, "GET", &status_path, None).1;
    socket.says(&json!({"type":"session.paused"}));
    socket.says(&json!({"type":"session.resumed"}));
    wait_for("both standby events", || {
        let state = status();
        let events = incoming(&state);
        assert_eq!(state["closed"], false);
        assert!(state["error"].is_null());
        ["session.paused", "session.resumed"]
            .iter()
            .all(|kind| events.iter().any(|event| event["type"] == *kind))
    });
    post(
        CONTROL,
        &json!({"attempt_id":"instant","event":{"type":"oracle_v2.preferences","narration":"off"}}),
    );
    socket.told_of("session.instructions.append", 1);
    socket.says(&json!({"type":"session.delegation.created","delegation":{"id":"quiet"}}));
    let thinking = socket.told_of("session.thinking.append", 1);
    assert_eq!(thinking[0]["delegation_id"], "quiet");
    assert_eq!(thinking[0]["content"], "");
    assert!(thinking[0]["event_id"].is_string());
    assert_eq!(
        post(CLOSE, &json!({"attempt_id":"instant"}))["closed"],
        true
    );
    assert_eq!(post(ATTACH, &attach), attached);
    assert_eq!(capability()["last_stored_session_id"], "live_instant");
    assert!(host.ask_as(&other, "GET", CAPABILITY, None).1["last_stored_session_id"].is_null());
    assert_eq!(
        host.ask_as(&phone, "GET", "/oracle/status", None).1["v2"]["last_stored_session_id"],
        "live_instant"
    );
    assert_eq!(host.ask_as(&other, "POST", FORK, Some(&fork)).0, 409);
    for (code, expected) in [(404, 410), (409, 409), (410, 410), (400, 400)] {
        let mut failure = fork.clone();
        failure["attempt_id"] = json!(format!("fork-{code}"));
        live.status.store(code, Ordering::SeqCst);
        assert_eq!(
            host.ask_as(&phone, "POST", FORK, Some(&failure)).0,
            expected
        );
        assert_eq!(
            read()["upstream_path"],
            "/v1/live/sessions/live_instant/fork"
        );
    }
    live.status.store(201, Ordering::SeqCst);
    let forked = post(FORK, &fork);
    assert_eq!(forked["forked_from"], "live_instant");
    assert_eq!(forked["session_id"], "live_fork");
    assert_eq!(forked["voice"], "vesper");
    assert_eq!(forked["video"], true);
    let upstream = read();
    assert_eq!(
        upstream["transport"],
        json!({"type":"webrtc","sdp":sdp,"dcid":0})
    );
    assert!(upstream.get("session").is_none());
    let fork_socket = live.sockets.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(post(CLOSE, &json!({"attempt_id":"fork"}))["closed"], true);
    fork_socket.told_of("session.close", 1);
    assert_eq!(capability()["last_stored_session_id"], "live_fork");
    host.post(PICKER, json!({"provider":"openai","store_sessions":false}));
    assert!(capability()["last_stored_session_id"].is_null());
}
