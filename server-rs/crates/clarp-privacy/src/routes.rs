//! Route privacy classification table, path decoding, and target resolution.

use crate::redact::Withheld;

/// What a route answers, for the privacy guard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// No agent's words.
    NoWords,
    /// Upload handlers enforce signed session ownership before selecting rows or serving bytes.
    Uploads,
    /// A list of the whole Host whose handler leaves out the rows of withheld agents, and those
    /// whose maker cannot be told.
    Rows,
    /// Agents' words: refused when naming a withheld agent; otherwise JSON-redacted.
    Words(Names),
    /// SSE event stream: redacted frame by frame.
    Stream,
    /// Private operator status and non-JSON surfaces such as files or audio.
    /// If any agent is withheld, only a named readable agent can be served.
    OwnerOnly(Names),
}

/// How a route identifies the target agent(s) beyond query parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Names {
    /// Query parameters alone (`session`, `agent_id`).
    Query,
    /// Path segment at index `usize` (0-based after leading `/`).
    Segment(usize),
    /// Path segment at index `usize` is an artifact id.
    Artifact(usize),
    /// Query parameter `plan_id` identifies the owning agent.
    Plan,
    /// Path segment at index `usize` is a clip number.
    Clip(usize),
    /// Path segment at index `usize` is a gallery asset id.
    Media(usize),
    /// Route does not identify a single agent.
    Nobody,
}

use Class::{NoWords, OwnerOnly, Rows, Stream, Words};
use Names::{Artifact, Clip, Media, Nobody, Plan, Query, Segment};

/// Every `GET` route declared by the Host and its privacy class.
pub const CLASSES: &[(&str, Class)] = &[
    ("/", NoWords),
    // The organizations this computer belongs to. Each handler asks for itself who may read what
    // is said and kept there, which is no agent's of this Host.
    ("/orgs", Rows),
    ("/orgs/{org_id}/members", Rows),
    ("/orgs/{org_id}/members/{user_id}", Rows),
    ("/orgs/{org_id}/members/{user_id}/hosts", Rows),
    ("/orgs/{org_id}/profile", Rows),
    ("/orgs/{org_id}/rooms", Rows),
    ("/orgs/{org_id}/rooms/{room_id}/history", Rows),
    ("/orgs/{org_id}/rooms/{room_id}/calls", Rows),
    ("/orgs/{org_id}/calls/{call_id}", Rows),
    ("/orgs/{org_id}/calls/{call_id}/recording", Rows),
    ("/orgs/{org_id}/calls/{call_id}/transcript", Rows),
    ("/orgs/{org_id}/dms", Rows),
    ("/orgs/{org_id}/artifacts", Rows),
    ("/orgs/{org_id}/artifacts/{id}", Rows),
    ("/orgs/{org_id}/artifacts/{id}/revisions", Rows),
    ("/orgs/{org_id}/artifacts/{id}/sharing", Rows),
    ("/orgs/{org_id}/artifacts/{id}/media", Rows),
    ("/orgs/{org_id}/artifacts/{id}/media/{media_id}", Rows),
    ("/orgs/{org_id}/subscriptions", Rows),
    ("/orgs/{org_id}/changes", Rows),
    ("/orgs/{org_id}/settings", Rows),
    ("/orgs/{org_id}/shield", Rows),
    // What the owner was sent by a link, as it arrives.
    ("/received/{receipt_id}", OwnerOnly(Nobody)),
    // Owner recordings are shared with all agents, independent of chat history. The audio of a
    // call is left out for a reader who may not read one of its agents.
    ("/recordings", Rows),
    ("/recordings/{id}", Rows),
    ("/recordings/{id}/audio", Rows),
    ("/recordings/{id}/review", Rows),
    ("/recordings/review-settings", NoWords),
    ("/recordings/upload-options", NoWords),
    ("/recordings/sessions", Rows),
    ("/recordings/sessions/{id}", Rows),
    // A call has no Live Agent.
    ("/recordings/{id}/live-agent", NoWords),
    ("/recordings/sessions/{id}/live-agent", NoWords),
    // Only the app whose call it is reads what was said and found in it.
    ("/call-thinking/sessions/{id}/timeline", NoWords),
    ("/call-thinking/settings", NoWords),
    ("/lockdown", NoWords),
    ("/lockdown/notes", NoWords),
    ("/lockdown/presets", NoWords),
    ("/pulse-lab", NoWords),
    ("/proactive-audit", Rows),
    ("/proactive-settings", NoWords),
    ("/agent-conversations", Words(Query)),
    ("/agent-folders/{session}", Rows),
    ("/agent-file", OwnerOnly(Query)),
    ("/agent-files", OwnerOnly(Query)),
    ("/agent-goal", Words(Query)),
    ("/agent-heartbeat/status", Words(Query)),
    ("/agent-helper-state", NoWords),
    ("/agent-model-options", NoWords),
    ("/agent-portrait-generation", NoWords),
    ("/agent-portraits", NoWords),
    ("/agent-portraits/{id}/content", NoWords),
    ("/agent-profile", Words(Query)),
    ("/agent-tags", Rows),
    ("/agent-schedules", Words(Query)),
    ("/agent-schedules/one-offs", Words(Query)),
    ("/agent-transit", Words(Query)),
    ("/agents/archived", Words(Query)),
    // The hosts of an agent ask each other, as the owner whose both are.
    ("/agents/places", OwnerOnly(Nobody)),
    ("/agents/snapshot", Words(Query)),
    ("/agents/{session}", Words(Query)),
    ("/agents/{session}/cost", OwnerOnly(Segment(1))),
    ("/agents/{session}/diff", OwnerOnly(Segment(1))),
    ("/agents/{session}/sessions", OwnerOnly(Segment(1))),
    (
        "/agents/{session}/sessions/{history_id}",
        OwnerOnly(Segment(1)),
    ),
    ("/artifact-catalogs/clarp.form/1", NoWords),
    ("/artifact-catalogs/clarp.form/2", NoWords),
    ("/artifact-types", NoWords),
    ("/artifact-types/{type_id}", NoWords),
    ("/artifacts", Words(Query)),
    ("/browser-handoffs/{id}", Words(Nobody)),
    ("/browser-handoffs/{id}/ws", OwnerOnly(Nobody)),
    ("/artifact-libraries", NoWords),
    ("/artifacts/playback-history", Words(Query)),
    ("/artifacts/{*rest}", Words(Artifact(1))),
    ("/attention", Words(Query)),
    ("/attention/inbox", Words(Query)),
    ("/audio-central/status", OwnerOnly(Nobody)),
    ("/audio/", OwnerOnly(Nobody)),
    ("/audio/{*name}", OwnerOnly(Nobody)),
    ("/automation-settings", NoWords),
    ("/avatar-settings", NoWords),
    ("/avatars/{agent}", NoWords),
    ("/backend-auth", NoWords),
    ("/backend-usage", NoWords),
    ("/background-jobs", Words(Query)),
    ("/background-jobs/{job_id}", Words(Query)),
    ("/calls", Words(Query)),
    ("/calls/ring", Words(Query)),
    ("/calls/ring/device", Words(Query)),
    ("/calls/ring/live", OwnerOnly(Nobody)),
    ("/calls/ring/settings", NoWords),
    ("/cartesia-voice-preview", NoWords),
    ("/cartesia-voices", NoWords),
    ("/client-log", NoWords),
    ("/clips/message", Words(Query)),
    ("/clips/recoverable", Words(Query)),
    ("/clips/{clip}/complete.mp3", OwnerOnly(Clip(1))),
    ("/clips/{clip}/stream", OwnerOnly(Clip(1))),
    ("/client-control/devices", NoWords),
    ("/client-control/devices/{device_id}/commands", NoWords),
    ("/client-control/devices/{device_id}/ui", NoWords),
    ("/client-control/devices/{device_id}/state", NoWords),
    ("/client-control/devices/{device_id}/pending", NoWords),
    ("/client-control/schema", NoWords),
    ("/client-control/commands/{command_id}", NoWords),
    ("/client-control/history", NoWords),
    ("/client-control/presets", NoWords),
    // Configuration and status carry no conversation content. Only
    // operators can see the arguments awaiting their approval.
    ("/connectors", NoWords),
    ("/connectors/{id}", NoWords),
    ("/connectors/{id}/{action}", NoWords),
    ("/connectors/{id}/approvals", OwnerOnly(Nobody)),
    ("/controller-actions", Words(Query)),
    ("/controller-actions/audit", Words(Query)),
    ("/controller-narration", NoWords),
    ("/coordination-settings", NoWords),
    ("/dashboards", Rows),
    ("/dashboards/{id}", Rows),
    ("/dashboards/{id}/assets/{*path}", Rows),
    ("/devices/push-tokens", NoWords),
    ("/diagnostics/health", NoWords),
    ("/diagnostics/settings", NoWords),
    ("/dirs", OwnerOnly(Nobody)),
    ("/events", Stream),
    ("/favorite-paths", NoWords),
    ("/goal-ledger", Words(Plan)),
    ("/goal-ledger/delegations", Words(Query)),
    ("/harness-providers", NoWords),
    ("/harness-providers/models", NoWords),
    ("/heartbeat/settings", NoWords),
    ("/herald/settings", NoWords),
    ("/host/activity", OwnerOnly(Nobody)),
    ("/host/start", NoWords),
    ("/hotseat/desk", NoWords),
    ("/hotseat/status", NoWords),
    ("/icon.png", NoWords),
    ("/intentions", OwnerOnly(Nobody)),
    ("/intentions/{id}", OwnerOnly(Nobody)),
    ("/janitor-policy", NoWords),
    ("/janitor-runs/{*rest}", Words(Query)),
    ("/janitor-triggers", Words(Query)),
    ("/janitor-triggers/preview", Words(Query)),
    ("/janitors", Words(Query)),
    ("/janitors/defaults", NoWords),
    ("/janitors/{session}", Words(Segment(1))),
    ("/janitors/{session}/{action}", Words(Segment(1))),
    ("/judgments/settings", NoWords),
    ("/lane-settings", NoWords),
    ("/launch-directories", NoWords),
    ("/live", Words(Query)),
    ("/location", NoWords),
    ("/log", Words(Query)),
    ("/log-row", Words(Query)),
    ("/search", Words(Query)),
    ("/notification-settings", NoWords),
    ("/send-settings", NoWords),
    ("/managed-skills", NoWords),
    ("/functions", Rows),
    ("/functions/{id}", Rows),
    ("/plugins/source/{digest}", NoWords),
    ("/plugins/{id}/scheduled", Rows),
    ("/plugins/{id}/export", Rows),
    ("/modules", Rows),
    ("/modules/{id}", Rows),
    ("/manifest.json", NoWords),
    ("/mcp/loaded", Words(Query)),
    ("/media", Words(Query)),
    ("/media/", OwnerOnly(Nobody)),
    ("/media/deleted", Words(Query)),
    ("/media/{*asset_id}", OwnerOnly(Media(1))),
    ("/message-tool-details", Words(Query)),
    ("/network/relay", NoWords),
    ("/notification-avatars/{agent}", NoWords),
    ("/oracle/calls/status", Words(Query)),
    ("/oracle/contact", Words(Query)),
    ("/oracle/delegations", Words(Query)),
    ("/oracle/handoff", Words(Query)),
    ("/oracle/primary", NoWords),
    ("/oracle/status", Words(Query)),
    ("/oracle/transcript", OwnerOnly(Nobody)),
    ("/oracle/v2", OwnerOnly(Nobody)),
    ("/oracle/v2/capability", NoWords),
    ("/oracle/v2/calls/status", OwnerOnly(Nobody)),
    ("/oracle/realtime", OwnerOnly(Nobody)),
    ("/oracle/voice-provider", NoWords),
    ("/orchestrator/decisions", Words(Query)),
    ("/orchestrator/settings", NoWords),
    ("/paired-devices", NoWords),
    ("/pairing/identity", NoWords),
    ("/past-sessions", Rows),
    ("/peers", NoWords),
    ("/peers/snapshot", Words(Query)),
    ("/persona-avatars/{id}", NoWords),
    ("/personalities/settings", NoWords),
    ("/text-turn-ack/settings", NoWords),
    ("/pinned-artifacts", Words(Query)),
    ("/remote-action", NoWords),
    ("/e2e/device-key", OwnerOnly(Nobody)),
    ("/e2e/tunnel", OwnerOnly(Nobody)),
    ("/local-bridge/status", OwnerOnly(Nobody)),
    ("/local-bridge/stream", OwnerOnly(Nobody)),
    ("/server-info", NoWords),
    ("/server-terminal", OwnerOnly(Nobody)),
    ("/server-update", NoWords),
    ("/toolchain-update", NoWords),
    ("/skills/loaded", Words(Query)),
    ("/static/", NoWords),
    ("/static/{*path}", NoWords),
    ("/status", Words(Query)),
    ("/stt/stream", OwnerOnly(Query)),
    ("/styles.css", NoWords),
    ("/sw.js", NoWords),
    ("/task-plan", Words(Query)),
    ("/task-plan/document", Words(Plan)),
    ("/task-plans", Words(Query)),
    ("/terminal/{*named}", OwnerOnly(Segment(1))),
    ("/transcribe/live", OwnerOnly(Query)),
    ("/transcription-audio", OwnerOnly(Nobody)),
    ("/transcription-capabilities", NoWords),
    ("/transcription-guidance", NoWords),
    ("/transcription-providers", NoWords),
    ("/transcription/discover", NoWords),
    ("/tts/providers", NoWords),
    ("/turn-queue", Words(Query)),
    ("/uploads", Class::Uploads),
    ("/uploads/{id}", Class::Uploads),
    ("/uploads/{id}/content", Class::Uploads),
    ("/upload-file/{session}/{stored_name}", Class::Uploads),
    ("/upload-image/{session}/{name}", OwnerOnly(Nobody)),
    ("/viz", NoWords),
    ("/vocab/assignments", Rows),
    ("/vocab/budgets", NoWords),
    ("/vocab/packs", Rows),
    ("/vocab/preview", Rows),
    ("/vocab/profile", Rows),
    ("/vocab/profiles", Rows),
    ("/vocab/run", Rows),
    ("/vocab/runs", Rows),
    ("/vocab/terms", Rows),
    ("/voice-catalog", NoWords),
    ("/voice-events", Words(Query)),
    ("/voice-events/utterances", Words(Query)),
    ("/voice-humanness", NoWords),
    ("/voice-preview", NoWords),
    ("/voices", NoWords),
    ("/widgets", Rows),
    ("/widgets/{id}", Rows),
];

/// The routes that write one of a [`Class::Rows`] list and answer it, or run what it holds:
/// their handlers are told who asks and what is left out, as those that read are.
const ROW_WRITES: &[&str] = &[
    "/dashboards/{id}",
    "/dashboards/{id}/action",
    "/recordings",
    "/recordings/{id}",
    "/recordings/{id}/keep",
    "/recordings/sessions",
    "/recordings/sessions/{id}",
    "/recordings/sessions/{id}/chunks/{seq}",
    "/recordings/sessions/{id}/finalize",
];

/// Whether a write of `route` is told what its answer leaves out.
pub fn writes_rows(route: &str) -> bool {
    ROW_WRITES.contains(&route)
}

/// Looks up the privacy class declared for `route`; `None` for undeclared routes.
pub fn class_of(route: &str) -> Option<Class> {
    CLASSES
        .iter()
        .find(|(path, _)| *path == route)
        .map(|(_, class)| *class)
}

/// Fail-closed privacy class for `route`: undeclared routes default to `OwnerOnly(Nobody)`.
pub fn effective_class(route: &str) -> Class {
    class_of(route).unwrap_or(OwnerOnly(Nobody))
}

/// Sentinel indicating a clip or asset could not be mapped to any known agent.
pub const UNKNOWN_AGENT: &str = "\0unknown";

/// Classification of the agents referenced by a request.
#[derive(Debug, PartialEq, Eq)]
pub enum About {
    /// Request names no agent (or an unresolvable resource).
    Nobody,
    /// Request names only agents the reader is permitted to read.
    Readable,
    /// Request names an agent withheld from the reader.
    Withheld {
        persona: String,
        /// Withheld because it does not work for the same organization.
        across_orgs: bool,
    },
}

/// Percent-decodes a single URL path segment while preserving literal `+` characters.
pub fn percent_decode_segment(segment: &str) -> String {
    let bytes = segment.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Splits a URL path into percent-decoded segments after stripping any leading `/`.
pub fn path_segments(path: &str) -> Vec<String> {
    path.trim_start_matches('/')
        .split('/')
        .map(percent_decode_segment)
        .collect()
}

/// Evaluates whether the collected target agent identifiers in `asked` name any withheld
/// agent, resolving its display persona via `resolve_persona`.
pub fn evaluate_named(
    asked: &[String],
    withheld: &Withheld,
    resolve_persona: impl Fn(&str) -> Option<String>,
) -> About {
    if asked.iter().any(|agent| agent == UNKNOWN_AGENT) {
        return About::Nobody;
    }
    let non_empty: Vec<&str> = asked
        .iter()
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .collect();
    if let Some((persona, across_orgs)) = non_empty
        .iter()
        .filter(|agent| withheld.has(agent))
        .find_map(|agent| Some((resolve_persona(agent)?, withheld.across_orgs(agent))))
    {
        return About::Withheld {
            persona,
            across_orgs,
        };
    }
    if non_empty.is_empty() {
        About::Nobody
    } else {
        About::Readable
    }
}
