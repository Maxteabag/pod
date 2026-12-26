//! Streamable HTTP MCP discovery and tool execution for the native Rust `gateway` backend.
//!
//! Enforces strict `allowed_tools` allowlists, `clarp_org::EffectivePolicy` denials, and
//! unconditionally forbids raw bash/shell execution tools.

use std::collections::BTreeMap;
use std::io::BufRead as _;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use clarp_org::{EffectivePolicy, OrgMcpServer, PolicyBundle, ToolDecision};
use serde_json::{Value, json};

use super::gateway_wait as wait;

/// Maximum response bytes read from a single MCP JSON-RPC HTTP response.
const MCP_MAX_BODY_BYTES: u64 = 1024 * 1024;
/// The longest name a model's provider takes for a tool.
const TOOL_NAME_MOST: usize = 64;
/// How many pages of its tools a server is asked for.
const TOOL_PAGES_MOST: usize = 20;
/// Tool names unconditionally blocked on the native gateway lane (zero raw shell execution).
const FORBIDDEN_SHELL_TOOLS: &[&str] = &[
    "bash",
    "sh",
    "shell",
    "shell_exec",
    "exec",
    "run_command",
    "terminal",
    "cmd",
    "powershell",
];

/// A configured Streamable HTTP MCP server available to a gateway turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayMcpEndpoint {
    pub id: String,
    pub url: String,
    pub bearer_token: Option<String>,
    pub allowed_tools: Vec<String>,
}

impl GatewayMcpEndpoint {
    /// Builds active Streamable HTTP MCP endpoints from a verified [`PolicyBundle`].
    ///
    /// When `org_url` is present, routes through `pod-org-host`'s `/v1/mcp/gateway/<id>` so
    /// upstream credentials never leave the org host. Otherwise falls back to the server's
    /// declared `url` (only when `https://` or loopback `http://`).
    pub fn from_bundle(
        bundle: &PolicyBundle,
        org_url: Option<&str>,
        host_token: Option<&str>,
    ) -> Vec<Self> {
        let org_base = org_url
            .map(|u| u.trim().trim_end_matches('/'))
            .filter(|u| !u.is_empty());
        let token = host_token
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_owned);
        let mut out = Vec::new();
        for server in &bundle.mcp_servers {
            if let Some(ep) = Self::from_org_server(server, org_base, token.as_deref()) {
                out.push(ep);
            }
        }
        out
    }

    fn from_org_server(
        server: &OrgMcpServer,
        org_base: Option<&str>,
        host_token: Option<&str>,
    ) -> Option<Self> {
        if !server.enabled || server.policy.eq_ignore_ascii_case("denied") {
            return None;
        }
        if !server.policy.eq_ignore_ascii_case("required")
            && !server.policy.eq_ignore_ascii_case("approved")
        {
            return None;
        }
        if !server.transport.eq_ignore_ascii_case("streamable_http") {
            return None;
        }
        let url = if let Some(base) = org_base {
            format!("{base}/v1/mcp/gateway/{}", server.id)
        } else {
            let direct = server.url.as_deref()?.trim();
            if !is_safe_http_url(direct) {
                return None;
            }
            direct.to_string()
        };
        Some(Self {
            id: server.id.clone(),
            url,
            // The token is the organization's: a server that is asked directly is not told it.
            bearer_token: org_base.and(host_token).map(str::to_owned),
            allowed_tools: server.allowed_tools.clone(),
        })
    }

    /// Checks whether `tool_name` is allowed by this endpoint's `allowed_tools` allowlist and
    /// is never a raw shell/bash execution tool.
    pub fn permits_tool(&self, tool_name: &str) -> bool {
        let normalized = tool_name.trim().to_ascii_lowercase();
        if normalized.is_empty() || is_forbidden_shell_tool(&normalized) {
            return false;
        }
        if self.allowed_tools.is_empty() {
            return true;
        }
        self.allowed_tools
            .iter()
            .any(|allowed| allowed.trim().eq_ignore_ascii_case(&normalized))
    }
}

/// Returns `true` if `normalized_lower` is a forbidden raw shell/bash execution tool.
pub(crate) fn is_forbidden_shell_tool(normalized_lower: &str) -> bool {
    FORBIDDEN_SHELL_TOOLS.contains(&normalized_lower)
        || normalized_lower.ends_with("__bash")
        || normalized_lower.ends_with("__shell")
        || normalized_lower.ends_with("__shell_exec")
}

fn is_safe_http_url(url: &str) -> bool {
    let local = ["http://127.0.0.1:", "http://localhost:", "http://[::1]:"];
    url.starts_with("https://") || local.iter().any(|p| url.starts_with(p))
}

/// Discovered OpenAI tool definitions and dispatch table for approved MCP tools.
#[derive(Debug, Default)]
pub(crate) struct ToolCatalog {
    /// OpenAI `tools` JSON array entries (`{"type":"function","function":{...}}`).
    pub openai_tools: Vec<Value>,
    /// Maps exposed OpenAI tool name -> `(endpoint_index, remote_mcp_tool_name)`.
    routes: BTreeMap<String, (usize, String)>,
    /// The servers that did not say what tools they have, or not all of them, and why.
    missed: Vec<(String, String)>,
}

/// The approved tools of one turn. A Stop ends the turn at once, whatever a server is doing.
pub(crate) struct Tools(Arc<Approved>);

struct Approved {
    endpoints: Vec<GatewayMcpEndpoint>,
    policy: Option<EffectivePolicy>,
    catalog: ToolCatalog,
}

impl Tools {
    pub fn found(
        endpoints: &[GatewayMcpEndpoint],
        policy: Option<&EffectivePolicy>,
        cancel: &AtomicBool,
    ) -> Result<Self, String> {
        let (endpoints, policy) = (endpoints.to_vec(), policy.cloned());
        let find = move || Approved {
            catalog: ToolCatalog::discover(&endpoints, policy.as_ref()),
            endpoints,
            policy,
        };
        Ok(Self(Arc::new(wait::unless_stopped(cancel, find)?)))
    }

    pub fn offered(&self) -> &[Value] {
        &self.0.catalog.openai_tools
    }

    /// What the user, and then the model, is told of the servers whose tools are not all here.
    /// The model is told which, and never a server's own words: they are not the Host's.
    pub fn missed(&self) -> Option<(String, String)> {
        let missed = &self.0.catalog.missed;
        let told = |servers: Vec<String>| {
            let servers = servers.join("; ");
            format!("Some tools are not available in this turn, from: {servers}.")
        };
        (!missed.is_empty()).then(|| {
            let whys = missed.iter().map(|(id, why)| format!("{id} ({why})"));
            let ids = missed.iter().map(|(id, _)| id.clone());
            (told(whys.collect()), told(ids.collect()))
        })
    }

    /// What the tool answered, or why it did not. The outer error: the turn was stopped.
    pub fn call(
        &self,
        cancel: &AtomicBool,
        seq: u64,
        name: &str,
        arguments: Value,
    ) -> Result<Result<String, String>, String> {
        let (approved, name) = (self.0.clone(), name.to_owned());
        wait::unless_stopped(cancel, move || {
            let policy = approved.policy.as_ref();
            let endpoints = &approved.endpoints;
            approved
                .catalog
                .execute(endpoints, policy, seq, &name, arguments)
        })
    }
}

/// The arguments a model gave a tool: none at all are an empty object. What cannot be read is
/// told to the model, which can ask again; the tool never runs without them.
pub(crate) fn arguments_of(text: &str) -> Result<Value, String> {
    if text.trim().is_empty() {
        return Ok(json!({}));
    }
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Null) => Ok(json!({})),
        Ok(arguments) if arguments.is_object() => Ok(arguments),
        Ok(_) => Err("the tool was not run: its arguments are not a JSON object".to_string()),
        Err(why) => Err(format!(
            "the tool was not run: its arguments are not valid JSON ({why})"
        )),
    }
}

/// A name as a model's provider takes it.
fn provider_name(name: &str) -> String {
    let sign = |c: char| match c {
        'a'..='z' | 'A'..='Z' | '0'..='9' | '_' | '-' => c,
        _ => '_',
    };
    name.chars().map(sign).take(TOOL_NAME_MOST).collect()
}

/// Every tool a server says it has, page by page, and why the rest is missing where it is.
fn listed(agent: &ureq::Agent, endpoint: &GatewayMcpEndpoint) -> (Vec<Value>, Option<String>) {
    let mut tools = Vec::new();
    let mut params = json!({});
    for page in 1..=TOOL_PAGES_MOST {
        let mut said = match mcp_rpc(agent, endpoint, page as u64, "tools/list", params) {
            Ok(said) => said,
            Err(why) => return (tools, Some(why)),
        };
        let Some(Value::Array(more)) = said.get_mut("tools").map(Value::take) else {
            return (tools, Some("it listed no tools".to_string()));
        };
        tools.extend(more);
        match said["nextCursor"].as_str().filter(|next| !next.is_empty()) {
            Some(next) => params = json!({ "cursor": next }),
            None => return (tools, None),
        }
    }
    let why = format!("it has more than {TOOL_PAGES_MOST} pages of tools");
    (tools, Some(why))
}

impl ToolCatalog {
    /// Discovers tools from all configured Streamable HTTP MCP endpoints and filters them
    /// strictly against `allowed_tools`, `EffectivePolicy`, and shell-tool prohibitions.
    pub fn discover(endpoints: &[GatewayMcpEndpoint], policy: Option<&EffectivePolicy>) -> Self {
        let mut catalog = Self::default();
        if endpoints.is_empty() {
            return catalog;
        }
        let agent = mcp_http_agent();
        // All at once: one server that does not answer keeps the turn no longer than itself.
        let lists: Vec<_> = std::thread::scope(|scope| {
            let asks = |ep| {
                let agent = &agent;
                std::thread::Builder::new().spawn_scoped(scope, move || listed(agent, ep))
            };
            let asked: Vec<_> = endpoints.iter().map(asks).collect();
            let answers = asked.into_iter().map(|asked| {
                asked
                    .ok()
                    .and_then(|asked| asked.join().ok())
                    .unwrap_or_else(|| (Vec::new(), Some("it could not be asked".to_string())))
            });
            answers.collect()
        });
        for ((idx, ep), (tools, missed)) in endpoints.iter().enumerate().zip(lists) {
            if let Some(why) = missed {
                catalog.missed.push((ep.id.clone(), why));
            }
            for tool in &tools {
                let Some(remote_name) = tool
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                if !ep.permits_tool(remote_name) {
                    continue;
                }
                if let Some(pol) = policy
                    && !matches!(pol.evaluate_tool(remote_name), ToolDecision::Allow)
                {
                    continue;
                }
                let route = (idx, remote_name.to_string());
                if catalog.routes.values().any(|known| *known == route) {
                    continue;
                }
                let exposed_name = catalog.free_name(&ep.id, remote_name);
                if is_forbidden_shell_tool(&exposed_name.to_ascii_lowercase()) {
                    continue;
                }
                let description = tool
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let parameters = tool
                    .get("inputSchema")
                    .cloned()
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
                catalog.routes.insert(exposed_name.clone(), route);
                catalog.openai_tools.push(json!({
                    "type": "function",
                    "function": {
                        "name": exposed_name,
                        "description": description,
                        "parameters": parameters,
                    }
                }));
            }
        }
        catalog
    }

    /// The name a tool is offered by: its own, with its server's before it where another tool
    /// has that, and a number after it where that is taken too.
    fn free_name(&self, server: &str, tool: &str) -> String {
        let own = provider_name(tool);
        if !self.routes.contains_key(&own) {
            return own;
        }
        let full = provider_name(&format!("{server}__{tool}"));
        let mut name = full.clone();
        let mut next = 2;
        while self.routes.contains_key(&name) {
            let after = format!("_{next}");
            name = full.chars().take(TOOL_NAME_MOST - after.len()).collect();
            name.push_str(&after);
            next += 1;
        }
        name
    }

    /// Executes an approved MCP tool call, enforcing shell prohibition, allowlist, and policy
    /// checks a second time at execution time (defense in depth).
    pub fn execute(
        &self,
        endpoints: &[GatewayMcpEndpoint],
        policy: Option<&EffectivePolicy>,
        call_seq: u64,
        exposed_name: &str,
        arguments: Value,
    ) -> Result<String, String> {
        let lower = exposed_name.trim().to_ascii_lowercase();
        if is_forbidden_shell_tool(&lower) {
            return Err(format!(
                "tool '{exposed_name}' is blocked: shell execution is disabled on the gateway backend"
            ));
        }
        let Some(&(ep_idx, ref remote_name)) = self.routes.get(exposed_name) else {
            return Err(format!(
                "tool '{exposed_name}' is not in the approved MCP tool catalog"
            ));
        };
        let Some(ep) = endpoints.get(ep_idx) else {
            return Err(format!(
                "MCP endpoint unavailable for tool '{exposed_name}'"
            ));
        };
        if !ep.permits_tool(remote_name) {
            return Err(format!(
                "tool '{remote_name}' is not permitted by allowed_tools policy"
            ));
        }
        if let Some(pol) = policy {
            match pol.evaluate_tool(remote_name) {
                ToolDecision::Allow => {}
                ToolDecision::Deny { reason } => return Err(format!("tool denied: {reason}")),
                ToolDecision::ApprovalRequired { reason, .. } => {
                    return Err(format!("tool requires approval: {reason}"));
                }
            }
        }
        let agent = mcp_http_agent();
        let params = json!({
            "name": remote_name,
            "arguments": if arguments.is_object() { arguments } else { json!({}) },
        });
        let result = mcp_rpc(&agent, ep, call_seq, "tools/call", params)?;
        if result
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return Err(extract_mcp_text(&result));
        }
        Ok(extract_mcp_text(&result))
    }
}

fn mcp_http_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(30)))
        .max_redirects(0)
        .http_status_as_error(false)
        .build()
        .into()
}

fn mcp_rpc(
    agent: &ureq::Agent,
    ep: &GatewayMcpEndpoint,
    id: u64,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    if !is_safe_http_url(&ep.url) {
        return Err("MCP server URL must be https:// or loopback http://".to_string());
    }
    let body = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params,
    });
    let mut req = agent
        .post(&ep.url)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/event-stream");
    if let Some(token) = ep.bearer_token.as_deref().filter(|t| !t.is_empty()) {
        req = req.header("Authorization", &format!("Bearer {token}"));
    }
    let mut resp = req
        .send_json(&body)
        .map_err(|err| format!("MCP transport error: {err}"))?;
    let status = resp.status().as_u16();
    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let raw = resp
        .body_mut()
        .with_config()
        .limit(MCP_MAX_BODY_BYTES)
        .read_to_vec()
        .map_err(|err| format!("MCP body read error: {err}"))?;
    if !(200..300).contains(&status) {
        return Err(format!("MCP HTTP status {status}"));
    }
    let envelope = if content_type.contains("text/event-stream") {
        parse_sse_jsonrpc(&raw)?
    } else {
        serde_json::from_slice::<Value>(&raw)
            .map_err(|err| format!("invalid MCP JSON response: {err}"))?
    };
    if let Some(err) = envelope.get("error") {
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("MCP error");
        return Err(msg.to_string());
    }
    envelope
        .get("result")
        .cloned()
        .ok_or_else(|| "MCP response missing result field".to_string())
}

fn parse_sse_jsonrpc(raw: &[u8]) -> Result<Value, String> {
    let reader = std::io::BufReader::new(raw);
    let mut last: Option<Value> = None;
    for line in reader.lines().map_while(Result::ok) {
        if let Some(data) = line.strip_prefix("data:") {
            let trimmed = data.trim();
            if trimmed.is_empty() || trimmed == "[DONE]" {
                continue;
            }
            if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
                last = Some(val);
            }
        }
    }
    last.ok_or_else(|| "MCP SSE stream contained no JSON-RPC payload".to_string())
}

/// A part of a tool's answer as text. One that is no text is named, not passed over.
fn shown_part(part: &Value) -> String {
    let inner = &part["resource"];
    if let Some(text) = part["text"].as_str().or_else(|| inner["text"].as_str()) {
        return text.to_owned();
    }
    let kind = part["type"].as_str().unwrap_or("part");
    let said = [&part["name"], &part["uri"], &inner["uri"]]
        .into_iter()
        .chain([&part["mimeType"], &inner["mimeType"]])
        .filter_map(Value::as_str);
    let said: Vec<&str> = std::iter::once(kind).chain(said).collect();
    let end = if kind == "resource_link" {
        ""
    } else {
        ", not shown"
    };
    format!("[{}{end}]", said.join(", "))
}

fn extract_mcp_text(result: &Value) -> String {
    if let Some(items) = result.get("content").and_then(Value::as_array) {
        let parts: Vec<String> = items.iter().map(shown_part).collect();
        if !parts.is_empty() {
            return parts.join("\n");
        }
    }
    if let Some(text) = result.as_str() {
        return text.to_string();
    }
    result.to_string()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::io::{Read as _, Write as _};

    /// A server the Host asks by itself is no part of the organization, and never gets the
    /// token that opens it.
    #[test]
    fn the_organizations_token_goes_to_the_organization_only() {
        let bundle: PolicyBundle = serde_json::from_value(json!({
            "org_id": "org", "revision": 1, "issued_at": 1, "user_id": "ada",
            "effective_classification": "internal", "signature": "none",
            "mcp_servers": [{
                "id": "crm", "name": "CRM", "transport": "streamable_http", "scope": "org",
                "policy": "approved", "url": "https://crm.example/mcp",
            }],
        }))
        .unwrap();
        let asked = |org: Option<&str>| {
            let found = GatewayMcpEndpoint::from_bundle(&bundle, org, Some("secret"));
            (found[0].url.clone(), found[0].bearer_token.clone())
        };
        let (url, token) = asked(Some("https://org.example/"));
        assert_eq!(url, "https://org.example/v1/mcp/gateway/crm");
        assert_eq!(token.as_deref(), Some("secret"));
        let direct = ("https://crm.example/mcp".to_string(), None);
        assert_eq!(asked(None), direct);
    }

    /// A server that answers one request after another with these results, and says what it
    /// was asked.
    fn server(results: Vec<Value>) -> (GatewayMcpEndpoint, std::thread::JoinHandle<Vec<String>>) {
        let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", socket.local_addr().unwrap());
        let answers = std::thread::spawn(move || {
            let mut asked = Vec::new();
            for result in results {
                let (mut stream, _) = socket.accept().unwrap();
                let mut read = std::io::BufReader::new(stream.try_clone().unwrap());
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    read.read_line(&mut line).unwrap();
                    if let Some((name, value)) = line.split_once(':')
                        && name.eq_ignore_ascii_case("content-length")
                    {
                        length = value.trim().parse().unwrap();
                    }
                    if line.trim().is_empty() {
                        break;
                    }
                }
                let mut body = vec![0; length];
                read.read_exact(&mut body).unwrap();
                asked.push(String::from_utf8(body).unwrap());
                let body = json!({"jsonrpc": "2.0", "id": 1, "result": result}).to_string();
                let head = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n";
                let length = body.len();
                write!(
                    stream,
                    "{head}Content-Length: {length}\r\nConnection: close\r\n\r\n{body}"
                )
                .unwrap();
            }
            asked
        });
        let endpoint = GatewayMcpEndpoint {
            id: "crm".into(),
            url,
            bearer_token: None,
            allowed_tools: Vec::new(),
        };
        (endpoint, answers)
    }

    #[test]
    fn every_page_is_read_and_every_name_is_one_a_provider_takes() {
        let long = "x".repeat(80);
        let (first, asked) = server(vec![
            json!({"tools": [{"name": "crm.find"}, {"name": "crm.find"}], "nextCursor": "two"}),
            json!({"tools": [{"name": "crm/find"}, {"name": long}]}),
        ]);
        // Nothing listens there any more.
        let gone = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let second = GatewayMcpEndpoint {
            id: "files".into(),
            url: format!("http://{}", gone.local_addr().unwrap()),
            ..first.clone()
        };
        drop(gone);
        let tools = Tools::found(&[first, second], None, &AtomicBool::new(false)).unwrap();
        let second_page: Value = serde_json::from_str(&asked.join().unwrap()[1]).unwrap();
        assert_eq!(second_page["params"]["cursor"], "two");
        let names: Vec<_> = tools
            .offered()
            .iter()
            .map(|t| &t["function"]["name"])
            .collect();
        assert_eq!(names, ["crm_find", "crm__crm_find", &"x".repeat(64)]);
        let (user, model) = tools.missed().unwrap();
        assert!(user.contains("from: files ("), "{user}");
        assert!(model.ends_with("from: files."), "{model}");
        // Each name leads to the tool it stands for.
        assert_eq!(tools.0.catalog.routes["crm__crm_find"].1, "crm/find");
    }

    #[test]
    fn a_stop_ends_the_wait_for_a_server_that_does_not_answer() {
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = GatewayMcpEndpoint {
            id: "silent".into(),
            url: format!("http://{}", silent.local_addr().unwrap()),
            bearer_token: None,
            allowed_tools: Vec::new(),
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let stops = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            stop.store(true, std::sync::atomic::Ordering::Release);
        });
        let found = Tools::found(&[endpoint], None, &cancel);
        assert_eq!(found.err().unwrap(), "gateway turn cancelled");
        stops.join().unwrap();
    }

    #[test]
    fn arguments_that_cannot_be_read_run_no_tool() {
        assert_eq!(arguments_of(" ").unwrap(), json!({}));
        assert_eq!(arguments_of(r#"{"id": 1}"#).unwrap(), json!({"id": 1}));
        assert!(arguments_of(r#"{"id": 1"#).unwrap_err().contains("not run"));
        assert!(arguments_of("[1]").unwrap_err().contains("not run"));
    }

    #[test]
    fn the_parts_of_an_answer_that_are_no_text_are_named() {
        let result = json!({"content": [
            {"type": "text", "text": "Two files."},
            {"type": "resource", "resource": {"uri": "file:///a", "text": "Hello."}},
            {"type": "image", "mimeType": "image/png", "data": "AAAA"}
        ]});
        assert_eq!(
            extract_mcp_text(&result),
            "Two files.\nHello.\n[image, image/png, not shown]"
        );
    }
}
