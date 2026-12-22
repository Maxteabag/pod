//! One short-lived Streamable HTTP session per operation. Keep the bearer
//! inside the broker, never pass it to a backend or return the raw envelope.
use super::*;
use crate::net::{bytes, Network};
use reqwest::{header::HeaderValue, Client};

pub const MODERN: &str = "2026-07-28";

fn metadata() -> Value {
    json!({"io.modelcontextprotocol/protocolVersion": MODERN,
           "io.modelcontextprotocol/clientInfo": {"name":"Pod","version":"1"},
           "io.modelcontextprotocol/clientCapabilities": {}})
}

pub fn probe() -> Value {
    json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{"_meta":metadata()}})
}

const VERSION: &str = "2025-11-25";
const LEGACY_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26"];

pub fn initialize_version(version: &str) -> Value {
    json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
        "protocolVersion":version,"capabilities":{},"clientInfo":{"name":"Pod","version":"1"}}})
}

fn pick_supported_legacy(v: &Value) -> Option<&'static str> {
    let supported = v["error"]["data"]["supported"].as_array()?;
    LEGACY_VERSIONS
        .iter()
        .copied()
        .find(|cand| supported.iter().any(|item| item.as_str() == Some(*cand)))
}

fn pick_message_legacy(msg: &str) -> Option<&'static str> {
    LEGACY_VERSIONS
        .iter()
        .copied()
        .find(|cand| msg.contains(cand))
}

async fn read_error_body(mut r: reqwest::Response, limit: usize) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    while let Some(chunk) = r.chunk().await? {
        if data.len() + chunk.len() > limit {
            data.extend_from_slice(&chunk[..limit.saturating_sub(data.len())]);
            break;
        }
        data.extend_from_slice(&chunk);
    }
    Ok(data)
}

fn upstream_error_from_body(status: u16, data: &[u8], grant: &Grant) -> Error {
    if let Ok(v) = serde_json::from_slice::<Value>(data) {
        let rpc_code = v["error"]["code"].as_i64();
        let raw_msg = v["error"]["message"]
            .as_str()
            .or_else(|| v["message"].as_str())
            .or_else(|| v["error"].as_str());
        let reason = raw_msg.and_then(|s| sanitize_reason(s, Some(grant)));
        return Error::upstream_detail(Some(status), rpc_code, reason);
    }
    let reason = std::str::from_utf8(data)
        .ok()
        .and_then(|s| sanitize_reason(s, Some(grant)));
    Error::upstream_detail(Some(status), None, reason)
}

pub struct Session<'a> {
    client: Client,
    grant: &'a Grant,
    session: Option<HeaderValue>,
    version: String,
    first_page: Option<Value>,
}
impl<'a> Session<'a> {
    pub async fn discover(net: Network, grant: &'a Grant) -> Result<(Self, Vec<Value>)> {
        let mut rpc = Self::open(net, grant).await?;
        let tools = rpc.list().await?;
        Ok((rpc, tools))
    }
    async fn open(net: Network, grant: &'a Grant) -> Result<Self> {
        let mut s = Self {
            client: net.client(&grant.resource).await?,
            grant,
            session: None,
            version: MODERN.into(),
            first_page: None,
        };
        // Probe only a safe operation. Never use a write for negotiation.
        let first = s.send(probe()).await?;
        if !first.is_null() {
            s.first_page = Some(first);
            return Ok(s);
        }
        if s.version == MODERN {
            s.version = VERSION.into();
        }
        let init = s.send(initialize_version(&s.version)).await?;
        let version = init["protocolVersion"].as_str().ok_or_else(|| {
            Error::upstream_reason("missing protocolVersion in initialize response")
        })?;
        if !LEGACY_VERSIONS.contains(&version) {
            return Err(Error::upstream_reason(format!(
                "unsupported negotiated protocol version: {version}"
            )));
        }
        s.version = version.into();
        s.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .await?;
        Ok(s)
    }
    async fn send(&mut self, mut body: Value) -> Result<Value> {
        if self.version == MODERN {
            body["params"]["_meta"] = metadata();
        }
        let mut req = self
            .client
            .post(&self.grant.resource)
            .bearer_auth(&self.grant.access)
            .header("Accept", "application/json, text/event-stream")
            .json(&body);
        if body["method"] != "initialize" {
            req = req.header("MCP-Protocol-Version", &self.version);
        }
        if self.version == MODERN {
            req = req.header("Mcp-Method", body["method"].as_str().ok_or(Error::Invalid)?);
            if let Some(name) = body["params"]["name"].as_str() {
                req = req.header("Mcp-Name", name);
            }
        }
        if let Some(s) = &self.session {
            req = req.header("Mcp-Session-Id", s);
        }
        let response = req.send().await?;
        let status = response.status();
        if status == 401 {
            return Err(Error::Reconnect);
        }
        if status == 403
            && crate::challenge::bearer(response.headers())?
                .error
                .as_deref()
                == Some("insufficient_scope")
        {
            // Keep the login and never replay a possible write. The user can
            // review the configured scopes before authorizing again.
            return Err(Error::InsufficientScope);
        }
        if status == 400
            && self.version == MODERN
            && body["method"] == "tools/list"
            && body["id"] == 2
        {
            let data = read_error_body(response, 65536).await?;
            if let Ok(v) = serde_json::from_slice::<Value>(&data) {
                if let Some(supported) = v["error"]["data"]
                    .get("supported")
                    .and_then(Value::as_array)
                {
                    if !supported.is_empty() {
                        if let Some(chosen) = pick_supported_legacy(&v) {
                            self.version = chosen.into();
                            return Ok(Value::Null);
                        }
                        return Err(upstream_error_from_body(400, &data, self.grant));
                    }
                }
                let chosen = v["error"]["message"]
                    .as_str()
                    .and_then(pick_message_legacy)
                    .unwrap_or(VERSION);
                self.version = chosen.into();
                return Ok(Value::Null);
            }
            self.version = VERSION.into();
            return Ok(Value::Null);
        }
        if !status.is_success() {
            let data = read_error_body(response, 16384).await?;
            return Err(upstream_error_from_body(status.as_u16(), &data, self.grant));
        }
        if body["method"] == "initialize" {
            self.session = response.headers().get("Mcp-Session-Id").cloned();
        }
        let Some(id) = body.get("id") else {
            return Ok(Value::Null);
        };
        let sse = response
            .headers()
            .get("content-type")
            .and_then(|h| h.to_str().ok())
            .is_some_and(|s| {
                s.split(';')
                    .next()
                    .is_some_and(|ct| ct.trim().eq_ignore_ascii_case("text/event-stream"))
            });
        let msg = if sse {
            event(response, id).await?
        } else {
            serde_json::from_slice(&bytes(response).await?).map_err(|_| {
                Error::upstream_detail(
                    Some(status.as_u16()),
                    None,
                    Some("invalid JSON-RPC response".into()),
                )
            })?
        };
        if let Some(err) = msg.get("error") {
            let rpc_code = err["code"].as_i64();
            let reason = err["message"]
                .as_str()
                .and_then(|s| sanitize_reason(s, Some(self.grant)));
            return Err(Error::upstream_detail(
                Some(status.as_u16()),
                rpc_code,
                reason,
            ));
        }
        if msg["jsonrpc"] != "2.0" || msg["id"] != *id || !msg["result"].is_object() {
            return Err(Error::upstream_detail(
                Some(status.as_u16()),
                None,
                Some("malformed JSON-RPC response".into()),
            ));
        }
        let result = msg["result"].clone();
        // A server reflecting an Authorization header must never turn it into tool output.
        let rendered = serde_json::to_string(&result)?;
        if self.grant.contains_secret(&rendered) {
            return Err(Error::upstream_reason(
                "upstream response contained protected credential",
            ));
        }
        if body["method"] == "tools/call"
            && (result.get("approval_id").is_some() || result.get("status").is_some())
        {
            return Err(Error::upstream_reason(
                "upstream tool result used reserved field",
            ));
        }
        Ok(result)
    }
    pub async fn list(&mut self) -> Result<Vec<Value>> {
        let mut params = json!({});
        let mut tools = Vec::new();
        let mut names = std::collections::HashSet::new();
        for page in 0..64 {
            let result = if let Some(first) = self.first_page.take() {
                first
            } else {
                self.send(
                    json!({"jsonrpc":"2.0","id":2+page,"method":"tools/list","params":params}),
                )
                .await?
            };
            for tool in result["tools"]
                .as_array()
                .ok_or_else(|| Error::upstream_reason("missing tools array in tools/list"))?
            {
                let name = tool["name"]
                    .as_str()
                    .filter(|s| valid_id(s))
                    .ok_or_else(|| Error::upstream_reason("invalid tool name in tools/list"))?;
                if !names.insert(name.to_owned()) {
                    return Err(Error::upstream_reason("duplicate tool name in tools/list"));
                }
                tools.push(tool.clone());
            }
            match result["nextCursor"].as_str() {
                None => return Ok(tools),
                Some(next) => params = json!({"cursor":next}),
            }
        }
        Err(Error::upstream_reason(
            "tools/list pagination limit exceeded",
        ))
    }
    pub async fn call(&mut self, name: &str, args: &Value) -> Result<Value> {
        self.send(json!({"jsonrpc":"2.0","id":100,"method":"tools/call","params":{"name":name,"arguments":args}})).await
    }
}

fn parse_sse_event(data: &str, id: &Value) -> Result<Option<Value>> {
    let trimmed = data.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let msg: Value = serde_json::from_str(trimmed)
        .map_err(|_| Error::upstream_reason("invalid JSON in SSE event"))?;
    if msg.get("id") == Some(id) {
        Ok(Some(msg))
    } else {
        Ok(None)
    }
}

async fn event(mut r: reqwest::Response, id: &Value) -> Result<Value> {
    let mut buf = Vec::new();
    let mut size = 0;
    let mut data = String::new();
    while let Some(chunk) = r.chunk().await? {
        size += chunk.len();
        if size > 1_048_576 {
            return Err(Error::upstream_reason("SSE response exceeded size limit"));
        }
        buf.extend_from_slice(&chunk);
        let mut offset = 0;
        for (idx, b) in buf.iter().enumerate() {
            if *b != b'\n' {
                continue;
            }
            let line = std::str::from_utf8(&buf[offset..idx])
                .map_err(|_| Error::upstream_reason("non-UTF-8 SSE stream"))?
                .trim_end_matches('\r');
            offset = idx + 1;
            if let Some(value) = line.strip_prefix("data:") {
                let value = value.strip_prefix(' ').unwrap_or(value);
                data.push_str(value);
                data.push('\n');
            } else if line.is_empty() && !data.is_empty() {
                if let Some(msg) = parse_sse_event(&data, id)? {
                    return Ok(msg);
                }
                data.clear();
            }
        }
        buf.drain(..offset);
    }
    if !buf.is_empty() {
        let line = std::str::from_utf8(&buf)
            .map_err(|_| Error::upstream_reason("non-UTF-8 SSE stream"))?
            .trim_end_matches('\r');
        if let Some(value) = line.strip_prefix("data:") {
            let value = value.strip_prefix(' ').unwrap_or(value);
            data.push_str(value);
            data.push('\n');
        }
    }
    if !data.is_empty() {
        if let Some(msg) = parse_sse_event(&data, id)? {
            return Ok(msg);
        }
    }
    Err(Error::upstream_reason(
        "SSE stream ended without matching JSON-RPC response",
    ))
}

// Best effort even on denied calls, pagination errors or cancelled requests.
// Terminate only sessions assigned by a legacy resource.
impl Drop for Session<'_> {
    fn drop(&mut self) {
        if let Some(sid) = self.session.take() {
            let request = self
                .client
                .delete(&self.grant.resource)
                .bearer_auth(&self.grant.access)
                .header("MCP-Protocol-Version", &self.version)
                .header("Mcp-Session-Id", sid);
            tokio::spawn(async move {
                let _ = request.send().await;
            });
        }
    }
}
