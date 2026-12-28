//! Native Rust `gateway` streaming lane: OpenAI-compatible SSE client with Prompt Shield,
//! Egress DLP auto-rerouting, and Streamable HTTP MCP tool execution.
//!
//! Zero external CLI subprocesses and zero raw bash/shell execution.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use clarp_actor::ShimOrder;
use clarp_org::{
    EffectivePolicy, InboundRoomMessage, PolicyBundle, apply_prompt_shield, scrub_egress,
};
use clarp_ports::clock::Clock;
use clarp_spool::{Entry, Record, ShimEvent, SpoolWriter};
use serde_json::{Value, json};

use crate::config::EffectiveGateway;
use crate::launcher::Told;

use super::gateway_answer::{self as answer, Round};
pub use super::gateway_mcp::GatewayMcpEndpoint;
use super::gateway_mcp::{Tools, arguments_of};
use super::gateway_wait as wait;

/// How many rounds of tool calls a gateway turn has: a stop for a model that goes in circles,
/// far above what ordinary work takes. After the last of them the model still gets a round to
/// answer in, without tools.
const DEFAULT_MAX_TOOL_ROUNDS: usize = 100;
/// What the model is told in that round.
const TOOL_ROUNDS_USED: &str = "The tool rounds of this turn are used up, and no more tools can be \
    called in it. Answer now from the results above: say what was done, what was found, and what \
    is left to do.";

/// Input specification for a native gateway turn.
#[derive(Debug, Clone)]
pub struct GatewayTurnRequest {
    pub base_url: String,
    pub api_key: String,
    pub user_id: String,
    pub session: String,
    pub profile: String,
    pub effort: Option<String>,
    pub profiles: Vec<clarp_org::ModelProfile>,
    pub dlp_fallback_profile: Option<String>,
    pub system_prompt: Option<String>,
    pub prompt: String,
    pub mcp_servers: Vec<GatewayMcpEndpoint>,
    pub org_policy: Option<EffectivePolicy>,
    pub max_tool_rounds: usize,
}

/// Non-secret summary returned when a native gateway turn finishes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayTurnOutcome {
    pub final_reply: String,
    pub effective_profile: String,
    pub dlp_rerouted: bool,
    pub dlp_rerouted_to: Option<String>,
    pub dlp_categories: Vec<String>,
    pub tool_calls_executed: usize,
    pub tokens_in: u64,
    pub tokens_out: u64,
}

/// Tracks active routing profile and non-secret DLP reroute state across a turn's rounds.
struct DlpTracker<'a> {
    active_profile: String,
    fallback_profile: Option<&'a str>,
    rerouted: bool,
    rerouted_to: Option<String>,
    categories: Vec<String>,
    notice_emitted: bool,
}

impl<'a> DlpTracker<'a> {
    fn new(profile: &str, fallback_profile: Option<&'a str>) -> Self {
        let trimmed = profile.trim();
        Self {
            active_profile: if trimmed.is_empty() {
                "default".to_string()
            } else {
                trimmed.to_string()
            },
            fallback_profile: fallback_profile.map(str::trim).filter(|s| !s.is_empty()),
            rerouted: false,
            rerouted_to: None,
            categories: Vec::new(),
            notice_emitted: false,
        }
    }

    fn note_trigger(&mut self, categories: &[String], emit: &mut impl FnMut(&Value)) {
        for cat in categories {
            if !self.categories.contains(cat) {
                self.categories.push(cat.clone());
            }
        }
        if let Some(fallback) = self.fallback_profile {
            if self.active_profile != fallback {
                self.active_profile = fallback.to_string();
            }
            self.rerouted = true;
            self.rerouted_to = Some(fallback.to_string());
            if !self.notice_emitted {
                self.notice_emitted = true;
                emit(&json!({"type": "model", "model": fallback}));
                emit(&json!({
                    "type": "notice",
                    "code": "dlp_rerouted",
                    "text": format!(
                        "Sensitive content detected; automatically routed request to private profile '{fallback}'."
                    ),
                }));
            }
        }
    }

    fn shield_and_scrub(
        &mut self,
        session: &str,
        sender: &str,
        trust_tier: &str,
        text: &str,
        seq: u64,
        emit: &mut impl FnMut(&Value),
    ) -> String {
        let inbound = InboundRoomMessage {
            id: format!("gw-{session}-{seq}"),
            room_id: session.to_string(),
            seq,
            from_user_id: sender.to_string(),
            from_display_name: sender.to_string(),
            from_agent: None,
            trust_tier: trust_tier.to_string(),
            body: text.to_string(),
        };
        let shielded = apply_prompt_shield(&inbound);
        let candidate = if shielded.injection_detected
            || shielded.trust_tier == clarp_org::TrustTier::ExternalPeer
        {
            shielded.framed_prompt
        } else {
            text.to_string()
        };
        let dlp = scrub_egress(&candidate);
        if dlp.redactions_count > 0 {
            self.note_trigger(&dlp.redacted_categories, emit);
        }
        dlp.scrubbed
    }

    fn scrub_messages(&mut self, messages: &mut [Value], emit: &mut impl FnMut(&Value)) {
        for msg in messages.iter_mut() {
            if let Some(content) = msg
                .get("content")
                .and_then(Value::as_str)
                .map(str::to_owned)
            {
                let dlp = scrub_egress(&content);
                if dlp.redactions_count > 0 {
                    msg["content"] = Value::String(dlp.scrubbed);
                    self.note_trigger(&dlp.redacted_categories, emit);
                }
            }
        }
    }
}

/// Runs a complete native gateway turn (Prompt Shield + Egress DLP + DLP auto-rerouting +
/// OpenAI-compatible SSE streaming + Streamable HTTP MCP tool loop), invoking `emit` with
/// structured JSON event lines matching [`clarp_backend::gateway::GatewayInterpreter`].
pub fn run_gateway_turn(
    req: &GatewayTurnRequest,
    cancel: &AtomicBool,
    mut emit: impl FnMut(&Value),
) -> Result<GatewayTurnOutcome, String> {
    let base = req.base_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err("gateway base_url is not configured".to_string());
    }
    let local = ["http://127.0.0.1:", "http://localhost:", "http://[::1]:"];
    if !base.starts_with("https://") && !local.iter().any(|p| base.starts_with(p)) {
        return Err("gateway base_url must be https:// or a loopback http:// address".to_string());
    }

    let mut dlp = DlpTracker::new(&req.profile, req.dlp_fallback_profile.as_deref());
    let mut messages: Vec<Value> = Vec::new();
    let mut system_parts: Vec<String> = Vec::new();
    if let Some(sys) = req.system_prompt.as_deref().map(str::trim)
        && !sys.is_empty()
    {
        system_parts.push(sys.to_string());
    }
    if let Some(pol) = req.org_policy.as_ref() {
        let mandatory = pol.mandatory_instructions();
        if !mandatory.is_empty() {
            system_parts.push(mandatory);
        }
    }
    if !system_parts.is_empty() {
        messages.push(json!({"role": "system", "content": system_parts.join("\n\n")}));
    }

    emit(&json!({"type": "session", "id": format!("gw-{}", req.session)}));
    emit(&json!({"type": "model", "model": dlp.active_profile}));

    // Run Prompt Shield + Egress DLP on the inbound user prompt before the first upstream request.
    let shielded_user = dlp.shield_and_scrub(
        &req.session,
        &req.user_id,
        "internal",
        &req.prompt,
        0,
        &mut emit,
    );
    messages.push(json!({"role": "user", "content": shielded_user}));

    let tools = Tools::found(&req.mcp_servers, req.org_policy.as_ref(), cancel)?;
    if let Some((user, model)) = tools.missed() {
        let text = scrub_egress(&user).scrubbed;
        emit(&json!({"type": "notice", "code": "mcp_unavailable", "text": text}));
        let before_prompt = messages.len() - 1;
        messages.insert(before_prompt, json!({"role": "system", "content": model}));
    }
    let agent = gateway_http_agent();
    let max_rounds = req.max_tool_rounds.max(1);
    let mut tool_calls_executed = 0usize;
    let mut total_in = 0u64;
    let mut total_out = 0u64;
    let mut final_reply = String::new();
    let mut rpc_seq = 10u64;

    for round in 0..=max_rounds {
        let answer_only = round == max_rounds;
        if answer_only {
            let text = format!(
                "The turn used its {max_rounds} rounds of tool calls; the answer is made from what they found."
            );
            emit(&json!({"type": "notice", "code": "tool_rounds_used", "text": text}));
            messages.push(json!({"role": "user", "content": TOOL_ROUNDS_USED}));
        }
        if cancel.load(Ordering::Acquire) {
            return Err("gateway turn cancelled".to_string());
        }
        emit(&json!({"type": "activity", "activity": "thinking"}));
        dlp.scrub_messages(&mut messages, &mut emit);

        let result = stream_completion_round(
            &agent,
            base,
            req,
            &dlp.active_profile,
            &messages,
            (tools.offered(), answer_only),
            cancel,
            &mut emit,
        )?;
        total_in = total_in.saturating_add(result.tokens_in);
        total_out = total_out.saturating_add(result.tokens_out);

        if result.tool_calls.is_empty() {
            if let Some(text) = result.cut_short() {
                emit(&json!({"type": "notice", "code": "answer_cut_short", "text": text}));
            }
            final_reply = result.content;
            break;
        }

        if answer_only {
            return Err(format!(
                "gateway turn exceeded max tool rounds ({max_rounds})"
            ));
        }
        let assistant_calls: Vec<Value> = result
            .tool_calls
            .iter()
            .map(|tc| {
                json!({
                    "id": tc.id,
                    "type": "function",
                    "function": { "name": tc.name, "arguments": tc.arguments },
                })
            })
            .collect();
        messages.push(json!({
            "role": "assistant",
            "content": if result.content.is_empty() { Value::Null } else { json!(result.content) },
            "tool_calls": assistant_calls,
        }));

        for tc in result.tool_calls {
            if cancel.load(Ordering::Acquire) {
                return Err("gateway turn cancelled".to_string());
            }
            let arguments = arguments_of(&tc.arguments);
            emit(&json!({
                "type": "tool_start",
                "id": tc.id,
                "name": tc.name,
                "input": arguments.as_ref().map_or_else(|_| json!(tc.arguments), Value::clone),
            }));
            rpc_seq += 1;
            let done = match arguments {
                Ok(arguments) => tools.call(cancel, rpc_seq, &tc.name, arguments)?,
                Err(why) => Err(why),
            };
            let (raw_output, is_err) = match done {
                Ok(out) => {
                    tool_calls_executed += 1;
                    (out, false)
                }
                Err(err) => (err, true),
            };
            let safe_spool_out = scrub_egress(&raw_output).scrubbed;
            emit(&json!({
                "type": "tool_done",
                "id": tc.id,
                "output": safe_spool_out,
                "error": is_err,
            }));

            // Feed tool results back through Prompt Shield (untrusted external_peer framing)
            // and Egress DLP before the next upstream turn.
            let shielded_tool = dlp.shield_and_scrub(
                &req.session,
                &format!("mcp:{}", tc.name),
                "external_peer",
                &raw_output,
                rpc_seq,
                &mut emit,
            );
            messages.push(json!({
                "role": "tool",
                "tool_call_id": tc.id,
                "content": shielded_tool,
            }));
        }
    }

    if total_in > 0 || total_out > 0 {
        emit(&json!({ "type": "usage", "tokens_in": total_in, "tokens_out": total_out }));
    }
    emit(&json!({"type": "answered"}));

    Ok(GatewayTurnOutcome {
        final_reply,
        effective_profile: dlp.active_profile,
        dlp_rerouted: dlp.rerouted,
        dlp_rerouted_to: dlp.rerouted_to,
        dlp_categories: dlp.categories,
        tool_calls_executed,
        tokens_in: total_in,
        tokens_out: total_out,
    })
}

fn gateway_http_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(120)))
        .max_redirects(0)
        .http_status_as_error(false)
        .build()
        .into()
}

#[allow(clippy::too_many_arguments)]
fn stream_completion_round(
    agent: &ureq::Agent,
    base_url: &str,
    req: &GatewayTurnRequest,
    profile: &str,
    messages: &[Value],
    (tools, answer_only): (&[Value], bool),
    cancel: &AtomicBool,
    emit: &mut impl FnMut(&Value),
) -> Result<Round, String> {
    let base_url = base_url.strip_suffix("/v1").unwrap_or(base_url);
    let url = format!("{base_url}/v1/chat/completions");
    let mut payload = json!({
        "model": profile,
        "stream": true,
        "stream_options": { "include_usage": true },
        "messages": messages,
    });
    // A tool result can change the destination between rounds. The current
    // destination, not the original selection, decides the supported payload.
    if req
        .profiles
        .iter()
        .any(|p| p.id == profile && p.supports_effort)
    {
        let effort = req
            .effort
            .as_deref()
            .filter(|effort| clarp_backend::gateway::EFFORTS.contains(effort))
            .unwrap_or("medium");
        payload["reasoning_effort"] = json!(effort);
    }
    if !tools.is_empty() {
        // The tools stay named in the round without them: the calls above refer to them.
        payload["tools"] = Value::Array(tools.to_vec());
        if answer_only {
            payload["tool_choice"] = json!("none");
        }
    }
    let mut http_req = agent
        .post(&url)
        .header("Content-Type", "application/json")
        .header("Accept", "text/event-stream")
        .header("X-Pod-User", &req.user_id)
        .header("X-Pod-Profile", profile)
        .header("X-Pod-Session", &req.session);
    if !req.api_key.trim().is_empty() {
        http_req = http_req.header("Authorization", &format!("Bearer {}", req.api_key.trim()));
    }
    let response = wait::unless_stopped(cancel, move || http_req.send_json(&payload))?
        .map_err(|err| format!("gateway transport error: {err}"))?;
    let status = response.status().as_u16();
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let one_text =
        !content_type.contains("text/event-stream") && content_type.contains("application/json");
    let body = response.into_body().into_reader();
    if !(200..300).contains(&status) {
        let (said, _) = wait::text(body, 4096, cancel)?;
        return Err(format!(
            "gateway upstream HTTP {status}: {}",
            scrub_egress(said.trim()).scrubbed
        ));
    }
    if one_text {
        let (said, broken) = wait::text(body, 4 * 1024 * 1024, cancel)?;
        if let Some(why) = broken {
            return Err(why);
        }
        let said: Value =
            serde_json::from_str(&said).map_err(|err| format!("gateway invalid JSON: {err}"))?;
        return answer::whole(&said, messages.len(), emit);
    }
    answer::streamed(&wait::Lines::of(body)?, messages.len(), cancel, emit)
}

/// Executes a `ShimOrder` for an agent running on the native Rust `"gateway"` backend,
/// writing structured records to `order.spool` and notifying the agent actor via `notify`.
pub(crate) fn run_spool_turn(
    order: &ShimOrder,
    effective: &EffectiveGateway,
    bundle: Option<&PolicyBundle>,
    org_url: Option<&str>,
    clock: &Arc<dyn Clock + Send + Sync>,
    cancel: &AtomicBool,
    notify: &dyn Fn(Told),
) {
    let Some(payload) = std::fs::read(&order.stdin_file)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .filter(|value| value["prompt"].is_string())
    else {
        notify(Told::Failed("invalid model request".into()));
        return;
    };
    let prompt = payload
        .get("prompt")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let session = payload
        .get("session")
        .and_then(Value::as_str)
        .unwrap_or("gateway")
        .to_string();
    let requested_model = payload
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    let requested_model = match effective.selection(clarp_backend::gateway::ID, requested_model) {
        Ok("") => "default",
        Ok(model) => model,
        Err(code) => {
            notify(Told::Failed(code.into()));
            return;
        }
    };
    let identity = payload
        .get("identity")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let user_id = bundle
        .map(|b| b.user_id.clone())
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| "local-user".to_string());
    let org_policy = bundle.map(EffectivePolicy::from_bundle);
    let mcp_servers = bundle
        .map(|b| GatewayMcpEndpoint::from_bundle(b, org_url, Some(&effective.api_key)))
        .unwrap_or_default();

    let req = GatewayTurnRequest {
        base_url: effective.base_url.clone(),
        api_key: effective.api_key.clone(),
        user_id,
        session: session.clone(),
        profile: requested_model.to_owned(),
        profiles: effective.profiles.clone(),
        effort: payload
            .get("effort")
            .and_then(Value::as_str)
            .map(str::to_owned),
        dlp_fallback_profile: effective.dlp_fallback_profile.clone(),
        system_prompt: identity,
        prompt,
        mcp_servers,
        org_policy,
        max_tool_rounds: DEFAULT_MAX_TOOL_ROUNDS,
    };

    let Ok(mut writer) = open_spool(&order.spool) else {
        notify(Told::Failed(
            "could not open gateway turn spool".to_string(),
        ));
        return;
    };
    let now = || clock.now_ms();
    let _ = writer.append(&Record {
        t: now(),
        entry: Entry::Shim(ShimEvent::Session {
            id: format!("gw-{session}"),
        }),
    });
    let _ = writer.append(&Record {
        t: now(),
        entry: Entry::Shim(ShimEvent::Spawned {
            pid: std::process::id(),
        }),
    });
    notify(Told::SpoolChanged);

    let outcome = run_gateway_turn(&req, cancel, |event| {
        // Store the actual profile's restriction alongside the model event.
        // The selected profile on the agent can differ after DLP rerouting.
        let line = if effective.host_mode == crate::config::HostMode::Managed
            && event["type"] == "model"
        {
            let mut annotated = event.clone();
            let profile = event["model"].as_str().unwrap_or_default();
            annotated["managed_speech"] = json!(crate::voice::organization::permits_profile(
                effective, profile
            ));
            annotated.to_string()
        } else {
            event.to_string()
        };
        let _ = writer.append(&Record {
            t: now(),
            entry: Entry::Out(line),
        });
        notify(Told::SpoolChanged);
    });

    let exit_code = match outcome {
        Ok(_) => Some(0),
        Err(reason) => {
            let _ = writer.append(&Record {
                t: now(),
                entry: Entry::Out(json!({"type": "error", "reason": reason}).to_string()),
            });
            Some(1)
        }
    };
    let _ = writer.append(&Record {
        t: now(),
        entry: Entry::Shim(ShimEvent::Exited {
            code: exit_code,
            signal: if cancel.load(Ordering::Acquire) {
                Some(15)
            } else {
                None
            },
        }),
    });
    notify(Told::SpoolChanged);
    notify(Told::Gone);
}

fn open_spool(path: &Path) -> std::io::Result<SpoolWriter> {
    SpoolWriter::open(path)
}
