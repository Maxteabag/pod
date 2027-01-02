//! A command and the app route it uses pass through this same check.
//! Only successful actions are entered. The log has no request bodies.
use super::Reader;
use crate::edge::{ApiError, App, Principal};
use axum::{
    body::{Body, to_bytes},
    extract::Request,
    http::{Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use serde_json::Value;

fn command(route: &str) -> Option<&'static str> {
    Some(match route {
        "/hotseat/switch" => "accounts switch",
        "/hotseat/switching" => "accounts switching",
        "/hotseat/resume" => "accounts resume",
        "/agent-profile" => "agent profile",
        "/agent-voice" => "agent voice",
        "/tts/providers" => "voice set",
        "/transcription-settings" | "/transcription-providers" => "transcription settings",
        "/send-settings" => "settings send",
        "/heartbeat/settings" => "settings heartbeat",
        "/agent-heartbeat" => "agent heartbeat",
        "/managed-skills" => "skills set",
        "/janitors/defaults" => "janitor defaults",
        "/vocab/packs" => "vocab new-pack",
        "/vocab/packs/update" => "vocab edit-pack",
        "/vocab/packs/delete" => "vocab drop-pack",
        "/vocab/terms" => "vocab add",
        "/vocab/terms/update" => "vocab edit",
        "/vocab/terms/delete" => "vocab remove",
        "/vocab/profiles" => "vocab new-profile",
        "/vocab/profiles/delete" => "vocab drop-profile",
        "/vocab/profiles/workspace" => "vocab workspace",
        "/vocab/profiles/packs" => "vocab attach",
        "/vocab/profiles/packs/remove" => "vocab detach",
        "/vocab/assign" => "vocab assign",
        "/vocab/unassign" => "vocab unassign",
        _ => return None,
    })
}

struct Receipt {
    by: Reader,
    operation: &'static str,
    target: Option<String>,
    item: Option<String>,
}

async fn admit(
    app: &App,
    route: &str,
    request: Request,
) -> Result<(Request, Option<Receipt>), ApiError> {
    let queue = super::owners::under(route, &["/turn-queue"]);
    let action = command(route);
    if !queue && (action.is_none() || matches!(*request.method(), Method::GET | Method::HEAD)) {
        return Ok((request, None));
    }
    let Some(principal) = request.extensions().get::<Principal>() else {
        return Ok((request, None));
    };
    if !principal.is_agent_request(request.headers()) {
        return Ok((request, None));
    }
    let chat = queue
        || matches!(
            route,
            "/agent-profile" | "/agent-voice" | "/agent-heartbeat"
        );
    let headers = request.headers();
    let who = crate::turn_identity::presented(app, crate::edge::turn_of(headers)).await?;
    let by = match who {
        Some(member)
            if principal.device_id().is_none() && !crate::coordination::from_a_peer(headers) =>
        {
            let by = super::reader_of_agent(app, &member.record);
            if !chat && !crate::controls::personal(app, &by) {
                return Err(ApiError::new(StatusCode::FORBIDDEN, "organization_managed"));
            }
            by
        }
        None if *principal == Principal::Tools
            && super::local_script(app)
            && (chat || !crate::features::package_control::managed(app))
            && route != "/hotseat/switching" =>
        {
            Reader::Unknown
        }
        _ => {
            eprintln!(
                "clarp-host: refused {} {route} caller=unverified",
                request.method()
            );
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "Use a verified turn (X-Clarp-Turn for HTTP) or the owner's sign-in.",
            ));
        }
    };
    // Queue operations log the exact item and target at the mailbox.
    let Some(mut operation) = action else {
        return Ok((request, None));
    };
    let (parts, body) = request.into_parts();
    let bytes = to_bytes(body, clarp_kernel::request_body::JSON_LIMIT)
        .await
        .map_err(|_| ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "Cannot read request body"))?;
    let data: Value = serde_json::from_slice(&bytes).unwrap_or_default();
    let dir = app.fleet.directory();
    let target = match route {
        "/agent-profile" | "/agent-voice" | "/agent-heartbeat" => data["session"]
            .as_str()
            .and_then(|s| dir.named(clarp_kernel::python::strip(s)))
            .map(|m| m.as_ref()),
        "/vocab/assign" | "/vocab/unassign" => data["agent_id"]
            .as_str()
            .and_then(|id| dir.by_id(id.trim())),
        _ => None,
    };
    if let Some(member) = target
        && ((!chat && member.record.org_id.is_some()) || !super::may_read(&by, &member.record))
    {
        return Err(super::words_refused(&member.record.persona));
    }
    if route == "/hotseat/switching" {
        operation = if data["enabled"] == true {
            "accounts enable-switching"
        } else {
            "accounts disable-switching"
        };
    } else if route == "/agent-profile" && data["personality"].is_string() {
        operation = "agent personality";
    }
    let item = match route {
        "/managed-skills" => data["skill_id"].as_str(),
        "/tts/providers" | "/hotseat/switch" => data["provider"].as_str(),
        _ => None,
    }
    .filter(|s| {
        s.len() <= 100
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
    })
    .map(str::to_owned);
    let row = Receipt {
        by,
        operation,
        target: target.map(|m| m.record.agent_id.clone()),
        item,
    };
    Ok((Request::from_parts(parts, Body::from(bytes)), Some(row)))
}

pub(super) async fn run(app: &App, route: &str, request: Request, next: Next) -> Response {
    let (request, row) = match admit(app, route, request).await {
        Ok(allowed) => allowed,
        Err(why) => return why.into_response(),
    };
    let reply = next.run(request).await;
    if reply.status().is_success()
        && let Some(row) = row
    {
        crate::admin_tool::activity::item(
            app,
            &row.by,
            row.operation,
            row.target.as_deref(),
            row.item.as_deref(),
        )
        .await;
    }
    reply
}
