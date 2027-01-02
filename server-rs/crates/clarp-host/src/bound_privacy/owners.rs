//! What is done as the owner of this computer, or over every agent on it. It reaches agents in the
//! owner's name and names none of them, so there is nobody in it to hold it by: an organization's
//! agent does none of it.

use axum::extract::Request;
use axum::http::{Method, StatusCode};
use serde_json::json;

use super::{OTHER_ORG, Reader, TOOL_REFUSED, reader_of};
use crate::edge::{ApiError, App, Principal};
use crate::tools::{ToolAnswer, ToolCall};

/// Where a request reads or requests owner data that `org_agents_reach_owner` can open.
const OWNER_DATA: [&str; 2] = ["/calendar", "/location"];
/// Where a request acts and reads as the owner: their app on a phone or a computer, and what its
/// buttons do; installed functions and plugins; the Oracle, which speaks for them; the devices
/// that are theirs, a code that makes one, and what is pushed to them; and the agents on their
/// other computers. Closed to organization agents even when `org_agents_reach_owner` is enabled.
const AS_THE_OWNER: [&str; 12] = [
    "/backend-auth",
    "/client-control/",
    "/controller-actions",
    "/devices",
    "/functions",
    "/harness-providers",
    "/oracle",
    "/paired-devices",
    "/pairing/issue",
    "/peers/snapshot",
    "/plugins",
    "/remote-action",
];
/// What sets the Host's own helpers to work, manages the owner's call or what they mean to do,
/// takes in an agent of another Host or lets another Host in, where it is changed.
const OVER_EVERYONE: [&str; 34] = [
    "/agents/import",
    "/automation-settings",
    "/avatar-settings",
    "/call-thinking/settings",
    "/calls",
    "/coordination-settings",
    "/diagnostics/settings",
    "/heartbeat/settings",
    "/herald/settings",
    "/hotseat",
    "/intentions",
    "/janitor-policy",
    "/janitor-runs",
    "/janitors",
    "/lane-settings",
    "/managed-skills",
    "/modules",
    "/notification-settings",
    "/orchestrator/addressing",
    "/orchestrator/settings",
    "/peers",
    "/personalities/settings",
    "/personas",
    "/proactive-settings",
    "/pulse-lab",
    "/send-settings",
    "/text-turn-ack/settings",
    "/transcription-guidance",
    "/transcription-models",
    "/transcription-providers",
    "/transcription-settings",
    "/tts/providers",
    "/vocab",
    "/voice-humanness",
];
/// Any agent rings its owner, as itself.
const RINGS: &str = "/calls/ring";
/// The words of such a refusal.
const FOR_THE_OWNER: &str = "This is done as the owner of this computer, or over every agent on \
                             it. An agent that works for an organization may not do it.";

const PROOF: &str = "This Host has organization agents, so use a verified personal turn \
    (send X-Clarp-Turn with HTTP) or the owner's own sign-in.";

/// Whether the route is one of `places`, or lies under one.
pub(super) fn under(route: &str, places: &[&str]) -> bool {
    places.iter().any(|place| {
        let rest = route.strip_prefix(place.trim_end_matches('/'));
        rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    })
}

/// A request let on to its route, unless an organization's agent asks for what is the owner's to
/// do.
pub(super) async fn request(app: &App, route: &str, request: Request) -> Result<Request, ApiError> {
    let reads = matches!(*request.method(), Method::GET | Method::HEAD);
    let owner_data = under(route, &OWNER_DATA);
    let always_owner =
        (!reads && route != RINGS && under(route, &OVER_EVERYONE)) || under(route, &AS_THE_OWNER);
    if !owner_data && !always_owner {
        return Ok(request);
    }
    let principal = request.extensions().get::<Principal>().cloned();
    let reader = reader_of(app, principal.as_ref(), request.headers())
        .await
        .inspect_err(|_| {
            eprintln!(
                "clarp-host: refused {} {route} caller=unverified",
                request.method()
            );
        })?;
    let blocked = if always_owner {
        reader.org_id().is_some()
    } else {
        reader.kept_from_owner()
    };
    // Without a signed turn the shared tools credential cannot distinguish
    // a personal script from an organization's agent on the same computer.
    let (code, why) = match &reader {
        Reader::Unknown if super::crossing::drawn(&app.fleet.directory()) => {
            ("verified_turn_required", PROOF)
        }
        _ if blocked => (OTHER_ORG, FOR_THE_OWNER),
        _ => return Ok(request),
    };
    let who = reader.agent_id().unwrap_or("unverified");
    eprintln!(
        "clarp-host: refused {} {route} caller={who} reason={code}",
        request.method()
    );
    let body = json!({ "error": code, "message": why });
    Err(ApiError::custom(StatusCode::FORBIDDEN, why, body))
}

/// The same of a tool's call: the owner's app and call, their paired devices, a copy of everything
/// here, the Host's own helpers.
pub(crate) fn owners_tool(call: &ToolCall, reader: &Reader, mixed: bool) -> Option<ToolAnswer> {
    let unknown = mixed && *reader == Reader::Unknown;
    if !unknown && reader.org_id().is_none() {
        return None;
    }
    let app = matches!(call.tool.as_str(), "pod-app" | "clarp-app");
    let argv: Vec<&str> = call.argv.iter().map(String::as_str).collect();
    // Help only where the tool reads it as that: elsewhere it is a word like any other.
    let help = |word: &str| matches!(word, "help" | "--help" | "-h");
    let owner_data = matches!(
        argv.as_slice(),
        ["location" | "calendar", rest @ ..] if !rest.first().is_some_and(|word| help(word))
    );
    let always_owner = match argv.as_slice() {
        [first, ..] if app => !help(first),
        // Whether any agent may ring at all is a switch of theirs.
        ["call", "rings", switch, ..] => !help(switch) && *switch != "status",
        ["call", verb, ..] => !verb.starts_with("ring") && !help(verb) && *verb != "status",
        ["persona", "create", ..] | ["voice", "migrate", ..] => true,
        ["transcription", "settings", ..] => true,
        ["janitor", verb, ..] => !help(verb) && !["list", "templates"].contains(verb),
        [
            "jobs" | "queue" | "accounts" | "backup" | "controller-action" | "intention" | "oracle"
            | "pair",
            verb,
            ..,
        ] => !help(verb),
        _ => false,
    };
    let blocked = if always_owner {
        unknown || reader.org_id().is_some()
    } else if owner_data {
        unknown || reader.kept_from_owner()
    } else {
        false
    };
    if !blocked {
        return None;
    }
    // Log the operation, never an argument or a supplied identity.
    let verb = if app {
        "app"
    } else {
        argv.first().copied().unwrap_or("command")
    };
    let who = reader.agent_id().unwrap_or("unverified");
    eprintln!("clarp-host: refused {} {verb} caller={who}", call.tool);
    if unknown {
        Some(ToolAnswer::said(
            TOOL_REFUSED,
            format!("{}: verified_turn_required: {PROOF}", call.tool),
        ))
    } else {
        Some(refused(call, FOR_THE_OWNER))
    }
}

/// The refusal of a tool's call at the line between organizations.
pub(super) fn refused(call: &ToolCall, why: &str) -> ToolAnswer {
    let said = format!("{}: {OTHER_ORG}: {why}", call.tool);
    ToolAnswer::said(TOOL_REFUSED, said)
}
