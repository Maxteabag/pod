use super::*;

/// What a device a user paired with limited access is refused with: the Python Host's words.
pub const LIMITED_REFUSAL: &str = "full device access required";

/// What a device with limited access may send (`_LIMITED_DEVICE_POST_EXACT`).
pub const LIMITED_POSTS: [&str; 13] = [
    "/artifact-sync",
    "/send",
    // The buttons of a failed turn: a try again is a send (`docs/turn-errors.md`).
    "/turn-retry",
    "/transcribe",
    "/upload",
    "/select",
    "/focus",
    "/clips/ack",
    "/clog",
    "/location",
    "/calendar/response",
    "/remote-action",
    "/voice-events",
];

/// The reference's explicit gallery and conversation read policy, including route families.
const LIMITED_GETS: &[&str] = &[
    "/server-info",
    "/events",
    "/live",
    "/status",
    "/lockdown",
    "/agents/snapshot",
    "/agent-conversations",
    "/log",
    "/log-row",
    "/search",
    "/message-tool-details",
    "/turn-queue",
    "/send-settings",
    "/location",
    "/attention",
    "/attention/inbox",
    "/artifacts",
    "/pinned-artifacts",
    "/task-plan",
    "/task-plans",
    "/task-plan/document",
    "/goal-ledger",
    "/clips/message",
    "/clips/recoverable",
    "/media",
    "/voice-events",
    "/voice-events/utterances",
    "/voices",
    "/voice-catalog",
    "/voice-preview",
    "/voice-humanness",
    "/transcription-guidance",
    "/transcription-capabilities",
    "/transcription-providers",
    "/transcription-audio",
    "/transcribe/live",
    "/controller-actions",
    "/controller-narration",
];

const LIMITED_GET_PREFIXES: &[&str] = &[
    "/artifacts/",
    "/artifact-catalogs/",
    "/clips/",
    "/media/",
    "/audio/",
    "/avatars/",
    "/stt/stream",
    "/controller-actions/",
];

/// Where the actions a controller offers are, and how one of them is invoked.
const CONTROLLER_ACTIONS: &str = "/controller-actions";
const INVOKE: &str = "/invoke";

/// The action a request invokes (`POST /controller-actions/<id>/invoke`), its id read with
/// its `%XX`: none where the id is empty or holds a slash.
pub fn invoked(path: &str) -> Option<String> {
    let id = path
        .strip_prefix(CONTROLLER_ACTIONS)?
        .strip_prefix('/')?
        .strip_suffix(INVOKE)?;
    let bytes = id.as_bytes();
    let mut read = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = bytes
            .get(at + 1..at + 3)
            .and_then(|two| std::str::from_utf8(two).ok())
            .and_then(|two| u8::from_str_radix(two, 16).ok());
        match (bytes[at], hex) {
            (b'%', Some(byte)) => {
                read.push(byte);
                at += 3;
            }
            (byte, _) => {
                read.push(byte);
                at += 1;
            }
        }
    }
    let id = String::from_utf8_lossy(&read).into_owned();
    (!id.is_empty() && !id.contains('/')).then_some(id)
}

/// Whether a path is `/events/{stream_id}/live`: the change of what an open stream follows.
fn is_stream_follow_change(path: &str) -> bool {
    path.strip_prefix("/events/")
        .and_then(|rest| rest.strip_suffix("/live"))
        .is_some_and(|id| !id.is_empty() && !id.contains('/'))
}

/// Whether a device with limited access is refused before routing.
pub fn limited_refused(method: &str, path: &str) -> bool {
    if let Some(rest) = path.strip_prefix("/upload/chunked/") {
        let token = |s: &str| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit());
        return !match method {
            "POST" => rest == "start" || rest.strip_suffix("/finish").is_some_and(token),
            "PUT" | "DELETE" => token(rest),
            _ => false,
        };
    }
    if method == "POST" && path == "/paired-devices/revoke" {
        return false;
    }
    // A limited device reads the event stream, so it may change what its own stream follows
    // (feature `events_live_change`); the route answers only the token that opened the stream.
    if method == "POST" && is_stream_follow_change(path) {
        return false;
    }
    if method == "GET" {
        if path.starts_with("/artifacts/") && path.trim_end_matches('/').ends_with("/export") {
            return true;
        }
        return !LIMITED_GETS.contains(&path)
            && !LIMITED_GET_PREFIXES
                .iter()
                .any(|prefix| path.starts_with(*prefix));
    }
    if path == CONTROLLER_ACTIONS || path.starts_with("/controller-actions/") {
        return !(method == "POST" && invoked(path).is_some());
    }
    method != "POST" || !LIMITED_POSTS.contains(&path)
}

/// The fixed identity, compatibility and connection fields a limited device may receive.
pub fn limited_server_info(mut info: Value) -> Value {
    const KEYS: &[&str] = &[
        "server_id",
        "previous_server_ids",
        "name",
        "deployment_mode",
        "host_mode",
        "managed_org_name",
        "routing_profiles",
        "version",
        "image_version",
        "clarp_version",
        "min_app_version",
        "capabilities",
        "modules",
        "contract",
        "client",
        "local_connection",
    ];
    const CONNECTION_KEYS: &[&str] = &[
        "enabled",
        "port",
        "certificate_sha256",
        "service_type",
        "urls",
    ];
    if let Some(fields) = info.as_object_mut() {
        fields.retain(|key, _| KEYS.contains(&key.as_str()));
        if let Some(connection) = fields
            .get_mut("local_connection")
            .and_then(Value::as_object_mut)
        {
            let failed = connection.get("error").is_some_and(crate::python::truthy);
            connection.retain(|key, _| CONNECTION_KEYS.contains(&key.as_str()));
            if failed {
                connection.insert("error".into(), json!("failed"));
            }
        }
    }
    info
}

/// Keep the required cwd string in each limited snapshot row without sharing its path.
pub fn limit_snapshot_cwd(agents: &mut [Value]) {
    for cwd in agents.iter_mut().filter_map(|agent| agent.get_mut("cwd")) {
        *cwd = Value::String(String::new());
    }
}
