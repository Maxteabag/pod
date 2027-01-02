//! What is done as the owner of this computer, or over every agent on it. It reaches agents in the
//! owner's name and names none of them, so there is nobody in it to hold it by: an organization's
//! agent does none of it.

use axum::extract::Request;
use axum::http::{Method, StatusCode};
use serde_json::json;

use super::{OTHER_ORG, Reader, TOOL_REFUSED, reader_of};
use crate::edge::{ApiError, App, Principal};
use crate::tools::{ToolAnswer, ToolCall};

/// Where a request acts and reads as the owner: their app on a phone or a computer, and what its
/// buttons do; the Oracle, which speaks for them; the devices that are theirs, a code that makes
/// one, and what is pushed to them; and the agents on their other computers.
const AS_THE_OWNER: [&str; 8] = [
    "/client-control/",
    "/controller-actions",
    "/devices",
    "/oracle",
    "/paired-devices",
    "/pairing/issue",
    "/peers/snapshot",
    "/remote-action",
];
/// What sets the Host's own helpers to work, manages the owner's call or what they mean to do,
/// takes in an agent of another Host or lets another Host in, where it is changed.
const OVER_EVERYONE: [&str; 8] = [
    "/agents/import",
    "/calls",
    "/intentions",
    "/janitor-policy",
    "/janitor-runs",
    "/janitors",
    "/modules",
    "/peers",
];
/// Any agent rings its owner, as itself.
const RINGS: &str = "/calls/ring";
/// The words of such a refusal.
const FOR_THE_OWNER: &str = "This is done as the owner of this computer, or over every agent on \
                             it. An agent that works for an organization may not do it.";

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
    let changes = !reads && route != RINGS && under(route, &OVER_EVERYONE);
    if !changes && !under(route, &AS_THE_OWNER) {
        return Ok(request);
    }
    let principal = request.extensions().get::<Principal>().cloned();
    let reader = reader_of(app, principal.as_ref(), request.headers()).await?;
    if reader.org_id().is_none() {
        return Ok(request);
    }
    let body = json!({ "error": OTHER_ORG, "message": FOR_THE_OWNER });
    Err(ApiError::custom(StatusCode::FORBIDDEN, FOR_THE_OWNER, body))
}

/// The same of a tool's call: the owner's app and call, their paired devices, a copy of everything
/// here, the Host's own helpers.
pub(crate) fn owners_tool(call: &ToolCall, reader: &Reader) -> Option<ToolAnswer> {
    reader.org_id()?;
    let app = matches!(call.tool.as_str(), "pod-app" | "clarp-app");
    let argv: Vec<&str> = call.argv.iter().map(String::as_str).collect();
    // Help only where the tool reads it as that: elsewhere it is a word like any other.
    let help = |word: &str| matches!(word, "help" | "--help" | "-h");
    let owners = match argv.as_slice() {
        [first, ..] if app => !help(first),
        // Whether any agent may ring at all is a switch of theirs.
        ["call", "rings", switch, ..] => !help(switch) && *switch != "status",
        ["call", verb, ..] => !verb.starts_with("ring") && !help(verb) && *verb != "status",
        ["janitor", verb, ..] => !help(verb) && !["list", "templates"].contains(verb),
        [
            "jobs" | "queue" | "accounts" | "backup" | "controller-action" | "intention" | "oracle"
            | "pair",
            verb,
            ..,
        ] => !help(verb),
        _ => false,
    };
    owners.then(|| refused(call, FOR_THE_OWNER))
}

/// The refusal of a tool's call at the line between organizations.
pub(super) fn refused(call: &ToolCall, why: &str) -> ToolAnswer {
    let said = format!("{}: {OTHER_ORG}: {why}", call.tool);
    ToolAnswer::said(TOOL_REFUSED, said)
}
