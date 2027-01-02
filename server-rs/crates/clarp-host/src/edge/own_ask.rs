//! An agent's tool asks a route of its own Host, in the same process.
//!
//! A command that does what a route does is answered by that route: the same checks, the same
//! refusals, the same words kept from the same readers, whether an agent uses the command or
//! the address.

use axum::Extension;
use axum::body::Body;
use axum::http::{HeaderValue, Method, Request, StatusCode, header};
use axum::middleware;
use serde_json::{Value, json};
use tower::ServiceExt as _;

use super::app::served;
use super::guards::looked_at_only;
use super::{App, Presented, Principal, ToolCaller};
use crate::tools::ToolCall;

/// The largest answer a command prints.
const MOST: usize = 32 * 1024 * 1024;

/// Asks `path` (with its query) as whoever called the tool: the agent whose turn the call
/// carries, else the owner where the owner's token came with it, else an agent that cannot say
/// whose turn it is. Answers the status and the answer's JSON.
pub(crate) async fn own_ask(
    app: &App,
    call: &ToolCall,
    owner_token: bool,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> (u16, Value) {
    let failed = |why: String| (500, json!({ "error": why }));
    let turn = call
        .env
        .get(crate::turn_identity::TURN_ENV)
        .map(|token| token.trim())
        .filter(|token| !token.is_empty());
    let principal = if owner_token {
        Principal::Administrator
    } else {
        Principal::Tools
    };
    if super::auth::out_of_scope(&principal, &method, path) {
        return (403, json!({ "error": "forbidden" }));
    }
    let mut request = Request::builder()
        .method(method.clone())
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(turn) = turn {
        let Ok(turn) = HeaderValue::from_str(turn) else {
            return failed("the turn's token cannot be sent".into());
        };
        request = request.header(crate::turn_identity::HEADER, turn);
    }
    let body = body.map_or_else(Body::empty, |body| Body::from(body.to_string()));
    let mut request = match request.body(body) {
        Ok(request) => request,
        Err(why) => return failed(why.to_string()),
    };
    let caller = crate::coordination::token_of(app, turn)
        .await
        .ok()
        .flatten()
        .map(|(agent_id, turn)| ToolCaller { agent_id, turn });
    let who = super::format_agent_caller(caller.as_ref());
    if let Some(caller) = caller {
        request.extensions_mut().insert(caller);
    }
    let routes: axum::Router = served(app)
        .layer(middleware::from_fn_with_state(app.clone(), looked_at_only))
        .layer(Extension(principal))
        .layer(Extension(Presented::Header))
        .with_state(app.clone());
    let response = match routes.oneshot(request).await {
        Ok(response) => response,
        Err(never) => match never {},
    };
    let status = response.status();
    if method != Method::GET {
        let verb: Vec<&str> = call.argv.iter().take(2).map(String::as_str).collect();
        eprintln!(
            "clarp-host: agent tool ({who}): {} {} -> {}",
            call.tool,
            verb.join(" "),
            status.as_u16()
        );
    }
    let preview = status.is_success() && path.starts_with("/voice-preview?");
    let media_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|s| s.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let bytes = match axum::body::to_bytes(response.into_body(), MOST).await {
        Ok(bytes) => bytes,
        Err(why) => return failed(why.to_string()),
    };
    let answer = if preview && media_type.starts_with("audio/") {
        use base64::Engine as _;
        json!({"content_type":media_type,"audio_base64":base64::engine::general_purpose::STANDARD.encode(&bytes)})
    } else if bytes.is_empty() && status == StatusCode::NO_CONTENT {
        json!({ "ok": true })
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| json!({ "error": String::from_utf8_lossy(&bytes) }))
    };
    (status.as_u16(), answer)
}

/// One segment of a path, with what would end it or start another written as signs.
pub(crate) fn path_segment(raw: &str) -> String {
    raw.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                char::from(byte).to_string()
            }
            other => format!("%{other:02X}"),
        })
        .collect()
}
