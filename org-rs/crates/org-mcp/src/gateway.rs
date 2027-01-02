use super::*;
use crate::events::{EventStream, Unreadable};
use axum::http::header::CONTENT_TYPE;
use axum::response::{IntoResponse, Response};
use org_core::auth::Session;

fn extract_approval_id(headers: &HeaderMap, params: &Value) -> Option<String> {
    if let Some(val) = headers
        .get("x-pod-approval-id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(val.to_string());
    }
    if let Some(val) = params
        .get("approval_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return Some(val.to_string());
    }
    if let Some(val) = params
        .get("_meta")
        .and_then(|m| m.get("approval_id"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return Some(val.to_string());
    }
    params
        .get("arguments")
        .and_then(|a| a.get("approval_id"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

/// The approval a call is made with. The arguments may carry its id, which then is no argument of
/// the tool and is taken out of them. Anything else of that name is the tool's own: it reaches the
/// tool, so it stays where the approver sees it.
fn take_approval_id(headers: &HeaderMap, params: &mut Value) -> Option<String> {
    let id = extract_approval_id(headers, params)?;
    if let Some(arguments) = params.get_mut("arguments").and_then(Value::as_object_mut) {
        if arguments.get("approval_id").and_then(Value::as_str) == Some(id.as_str()) {
            arguments.remove("approval_id");
        }
    }
    Some(id)
}

fn extract_agent_id(headers: &HeaderMap, params: &Value) -> Option<String> {
    if let Some(val) = headers
        .get("x-pod-agent-id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(val.to_string());
    }
    params
        .get("_meta")
        .and_then(|m| m.get("agent_id"))
        .and_then(Value::as_str)
        .or_else(|| params.get("agent_id").and_then(Value::as_str))
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

pub(super) async fn gateway_proxy(
    State(state): State<AppState>,
    initial: Principal,
    session: Session,
    Path(server_id): Path<String>,
    headers: HeaderMap,
    Json(mut req): Json<JsonRpcRequest>,
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let principal = state
        .db
        .with_conn(|conn| access::current(conn, &session, &initial))?;

    if initial.is_external_guest() || principal.is_external_guest() {
        return Err(ApiError::forbidden(
            "guest_forbidden",
            "external guests cannot invoke org MCP servers",
        ));
    }

    let server = state
        .db
        .with_conn(|conn| load_server_by_id(conn, &server_id))?
        .ok_or_else(|| ApiError::not_found("server_not_found", "MCP server not found"))?;

    let agent_id = extract_agent_id(&headers, &req.params);
    let tool_name = if req.method == "tools/call" {
        req.params
            .get("name")
            .and_then(Value::as_str)
            .map(ToString::to_string)
    } else {
        None
    };

    if !initial.can_read_scope(&server.public.scope)
        || !principal.can_read_scope(&server.public.scope)
    {
        let _ = state.db.audit(
            Some(&principal.user_id),
            "mcp.gateway.call",
            &format!("mcp:{server_id}"),
            "denied",
            json!({
                "user_id": principal.user_id,
                "agent_id": agent_id,
                "server_id": server_id,
                "tool_name": tool_name,
                "decision": "forbidden_scope",
                "latency_ms": started.elapsed().as_millis() as i64,
            }),
        );
        return Err(ApiError::forbidden(
            "forbidden_scope",
            "caller does not have access to this MCP server's scope",
        ));
    }

    if !server.public.enabled {
        let _ = state.db.audit(
            Some(&principal.user_id),
            "mcp.gateway.call",
            &format!("mcp:{server_id}"),
            "denied",
            json!({
                "user_id": principal.user_id,
                "agent_id": agent_id,
                "server_id": server_id,
                "tool_name": tool_name,
                "decision": "server_disabled",
                "latency_ms": started.elapsed().as_millis() as i64,
            }),
        );
        return Err(ApiError::forbidden(
            "server_disabled",
            "this MCP server is disabled",
        ));
    }

    let org_denied_by_name = if server.public.scope != "org" {
        state.db.with_conn(|conn| {
            let count: i64 = conn.query_row(
                "SELECT COUNT(1) FROM mcp_servers
                 WHERE scope = 'org'
                   AND enabled != 0
                   AND policy = 'denied'
                   AND LOWER(name) = LOWER(?1)",
                params![server.public.name],
                |r| r.get(0),
            )?;
            Ok(count > 0)
        })?
    } else {
        false
    };

    if server.public.policy == "denied" || org_denied_by_name {
        let _ = state.db.audit(
            Some(&principal.user_id),
            "mcp.gateway.call",
            &format!("mcp:{server_id}"),
            "denied",
            json!({
                "user_id": principal.user_id,
                "agent_id": agent_id,
                "server_id": server_id,
                "tool_name": tool_name,
                "decision": "server_denied",
                "latency_ms": started.elapsed().as_millis() as i64,
            }),
        );
        return Err(ApiError::forbidden(
            "server_denied",
            "this MCP server is denied by org policy",
        ));
    }

    let rpc_id = req.id.clone().unwrap_or(Value::Null);

    let gateway = approvals::Gateway {
        db: &state.db,
        session: &session,
        initial: &initial,
        server: &server.public,
        agent_id: agent_id.as_deref(),
        started,
    };
    let mut approval = None;
    // Check allowed_tools and requires_approval_tools gate on tools/call.
    if req.method == "tools/call" {
        let Some(ref tname) = tool_name else {
            return Err(ApiError::bad_request(
                "missing_tool_name",
                "tools/call params must include 'name'",
            ));
        };

        if !server.public.allowed_tools.is_empty()
            && !server.public.allowed_tools.iter().any(|t| t == tname)
        {
            let _ = state.db.audit(
                Some(&principal.user_id),
                "mcp.tools.call",
                &format!("mcp:{server_id}:{tname}"),
                "denied",
                json!({
                    "user_id": principal.user_id,
                    "agent_id": agent_id,
                    "server_id": server_id,
                    "tool_name": tname,
                    "decision": "tool_not_allowed",
                    "latency_ms": started.elapsed().as_millis() as i64,
                }),
            );
            return Err(ApiError::forbidden(
                "tool_not_allowed",
                "tool is not in this MCP server's allowed_tools list",
            ));
        }

        let needs_approval = server
            .public
            .requires_approval_tools
            .iter()
            .any(|t| t == tname);

        if needs_approval {
            if let Some(id) = take_approval_id(&headers, &mut req.params) {
                approval = Some(gateway.preview(id, tname, &req.params)?);
            } else {
                let apr_id = gateway.request(tname, &req.params)?;
                return Ok(Json(json!({
                    "jsonrpc": "2.0",
                    "id": rpc_id,
                    "result": {
                        "status": "approval_required",
                        "approval_required": true,
                        "approval_id": apr_id,
                        "server_id": server_id,
                        "tool_name": tname,
                        "message": "Admin approval is required before invoking this tool"
                    }
                }))
                .into_response());
            }
        }
    }

    let upstream_url = server
        .public
        .url
        .as_deref()
        .filter(|u| !u.trim().is_empty())
        .ok_or_else(|| {
            ApiError::bad_request(
                "missing_upstream_url",
                "MCP server has no streamable_http upstream url configured",
            )
        })?;

    validate_upstream_headers(&server.upstream_headers)?;
    let pinned = resolve_and_pin_outbound_url(upstream_url, state.allow_loopback_outbound).await?;

    // Build clean JSON-RPC request for upstream (never leaking client auth headers).
    let upstream_payload = json!({
        "jsonrpc": req.jsonrpc,
        "id": rpc_id,
        "method": req.method,
        "params": req.params,
    });

    let mut out_req = pinned
        .client
        .post(pinned.url)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/event-stream");

    for (k, v) in &server.upstream_headers {
        out_req = out_req.header(k.as_str(), v.as_str());
    }

    let out_req = out_req.json(&upstream_payload);
    let sent_id = upstream_payload["id"].clone();
    gateway.before_dispatch(approval.as_ref())?;
    let audit_action = if req.method == "tools/call" {
        "mcp.tools.call"
    } else {
        "mcp.gateway.forward"
    };
    let resource = match &tool_name {
        Some(t) => format!("mcp:{server_id}:{t}"),
        None => format!("mcp:{server_id}"),
    };

    // The upstream may have done what it was asked however the call ends: it answers what cannot
    // be read, or not in time, or the caller hangs up. The evidence is written in every case, on
    // a task of its own that does not end with the request.
    let db = state.db.clone();
    let agent = agent_id.clone();
    let call = tokio::spawn(async move {
        let mut upstream_status = None;
        let answer = exchange(out_req, &sent_id, &mut upstream_status).await;
        let mut evidence = json!({
            "user_id": principal.user_id,
            "agent_id": agent,
            "server_id": server_id,
            "tool_name": tool_name,
            "method": req.method,
            "decision": "allowed",
            "upstream_status": upstream_status,
            "latency_ms": started.elapsed().as_millis() as i64,
        });
        if let Err(error) = &answer {
            evidence["error"] = json!(error.code);
        }
        db.write(|conn| {
            record_audit(
                conn,
                Some(&principal.user_id),
                audit_action,
                &resource,
                "allowed",
                &principal.noting(evidence),
            )
        })?;
        answer
    });
    let answer = call
        .await
        .map_err(|_| ApiError::internal("the MCP call was cut short"))?;

    // The caller may have lost access meanwhile, and then is told nothing of the answer.
    state.db.write(|conn| gateway.reader(conn).map(drop))?;
    let (status, body) = answer?;
    Ok((status, Json(body)).into_response())
}

const ANSWER_LIMIT: usize = 32 * 1024 * 1024;

async fn exchange(
    request: reqwest::RequestBuilder,
    id: &Value,
    upstream_status: &mut Option<u16>,
) -> Result<(StatusCode, Value), ApiError> {
    let failed = |code: &str, message: &str| ApiError::new(StatusCode::BAD_GATEWAY, code, message);
    let mut answer = request.send().await.map_err(|_| {
        failed(
            "upstream_unreachable",
            "failed to reach upstream MCP server",
        )
    })?;
    let status = answer.status();
    *upstream_status = Some(status.as_u16());
    if status.is_redirection() {
        return Err(failed(
            "upstream_redirect_blocked",
            "upstream MCP server attempted a redirect",
        ));
    }
    let unreadable = || {
        failed(
            "upstream_invalid_json",
            "upstream MCP server returned invalid JSON",
        )
    };
    let too_large = || {
        failed(
            "upstream_too_large",
            "upstream MCP server returned too much",
        )
    };
    let streamed = answer
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("text/event-stream"));
    if streamed {
        // The tool may have run by now. A caller that is only told of a failure repeats the call.
        let unanswered = || {
            failed(
                "upstream_answer_missing",
                "the upstream MCP server's stream ended before its answer; the call may have been carried out, so check before repeating it",
            )
        };
        let mut events = EventStream::default();
        let mut taken = 0;
        while let Some(chunk) = answer.chunk().await.map_err(|_| unanswered())? {
            taken += chunk.len();
            if taken > ANSWER_LIMIT {
                return Err(too_large());
            }
            // The server may keep the stream open after its answer. Nobody waits for the rest.
            if let Some(body) = events.feed(&chunk, id).map_err(|Unreadable| unreadable())? {
                return Ok((status, body));
            }
        }
        let last = events.finish(id).map_err(|Unreadable| unanswered())?;
        return last.map(|body| (status, body)).ok_or_else(unanswered);
    }
    let mut body = Vec::new();
    while let Some(chunk) = answer.chunk().await.map_err(|_| unreadable())? {
        if body.len() + chunk.len() > ANSWER_LIMIT {
            return Err(too_large());
        }
        body.extend_from_slice(&chunk);
    }
    let body = serde_json::from_slice(&body).map_err(|_| unreadable())?;
    Ok((status, body))
}
