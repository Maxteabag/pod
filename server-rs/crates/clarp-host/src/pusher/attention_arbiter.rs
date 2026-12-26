//! Stateless frontier-model attention arbiter for candidate push notifications.
//!
//! Evaluates each candidate alert with compact live context (user desk presence,
//! last-read age, active voice call state, local time of day, recent push volume,
//! event kind, agent identity, and what the agent wrote) using a read-only frontier
//! model call (`Backend::reads`) and returns one of three decisions, each of which
//! this Host carries out:
//!
//! - `RING_URGENT`: production outage or critical blocker — pushes immediately as
//!   time-sensitive with sound, even if it arrived as a normal `reply` on a
//!   `needs`-only agent.
//! - `PUSH_NOW`: worth telling the owner, finished work they asked to hear of
//!   included — pushes immediately.
//! - `SILENT`: the phone is not told. Nothing keeps the alert for later, except a question the
//!   owner has not answered: the arbiter is asked about it again (`super::reminders::hold`).
//!
//! Deterministic safety physics always take absolute precedence:
//! 1. Lockdown Mode suppresses 100% of pushes before the arbiter ever runs.
//! 2. Explicit approval gates (`response_type == "approval"` or `time_sensitive`)
//!    are never silently dropped by the arbiter or by an arbiter failure.
//! 3. Frontier models only: flash, flash-lite, mini, nano, and haiku tiers are
//!    never selected.

use std::collections::VecDeque;
use std::path::Path;
use std::time::Duration;

use clarp_backend::{Reading, agy_acp};
use clarp_kernel::notify_events::Event;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::Works;
use crate::features::package_control::{JanitorDefaults, read_janitor_defaults_from};
use crate::router::is_non_frontier_model;

/// Host fleet-setting key that toggles the attention arbiter (`"on"` by default).
pub const SETTING_KEY: &str = "notify.attention_arbiter";
/// Environment variable override (`off`/`false`/`0` disables; `on`/`true`/`1` enables).
pub const ENV_ENABLE: &str = "CLARP_ATTENTION_ARBITER";
/// Optional environment override for the arbiter call timeout in milliseconds.
pub const ENV_TIMEOUT_MS: &str = "CLARP_ATTENTION_ARBITER_TIMEOUT_MS";
/// Optional environment override for [`RECHECK_AFTER`] in milliseconds.
pub const ENV_RECHECK_MS: &str = "CLARP_ATTENTION_RECHECK_MS";
/// How long a question that was kept off the phone waits before the arbiter is asked again.
const RECHECK_AFTER: Duration = Duration::from_secs(3 * 60);
/// The longest it waits, once the arbiter has kept it off the phone many times.
const RECHECK_MOST: Duration = Duration::from_secs(24 * 60 * 60);

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);
const RECENT_WINDOW_MS: i64 = 10 * 60 * 1_000;
const MAX_HISTORY_ENTRIES: usize = 256;
/// The longest message the model is given, so that one enormous reply cannot use up the time
/// the answer has. Where it cuts, the text says so.
const MAX_MESSAGE_CHARS: usize = 20_000;

/// Strict JSON schema enforced across OpenAI/Codex, Claude, and AGY backends.
pub const SCHEMA: &str = r#"{"type":"object","additionalProperties":false,"required":["decision","reasoning"],"properties":{"decision":{"type":"string","enum":["RING_URGENT","PUSH_NOW","SILENT"]},"reasoning":{"type":"string"}}}"#;

const INSTRUCTIONS: &str = include_str!("attention-arbiter-prompt.txt");

/// Attention decision for a candidate push notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Decision {
    RingUrgent,
    PushNow,
    Silent,
}

impl Decision {
    /// Whether this decision dispatches a push notification to the user's phone.
    pub const fn pushes(self) -> bool {
        matches!(self, Self::RingUrgent | Self::PushNow)
    }

    /// Whether this decision elevates the push to time-sensitive with sound.
    pub const fn is_urgent(self) -> bool {
        matches!(self, Self::RingUrgent)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RingUrgent => "RING_URGENT",
            Self::PushNow => "PUSH_NOW",
            Self::Silent => "SILENT",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "RING_URGENT" => Some(Self::RingUrgent),
            "PUSH_NOW" => Some(Self::PushNow),
            "SILENT" => Some(Self::Silent),
            _ => None,
        }
    }
}

/// Provenance of a [`Verdict`], used for diagnostics and testing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VerdictSource {
    /// Lockdown Mode suppressed unconditionally before the arbiter ran.
    Lockdown,
    /// Frontier model evaluated the candidate cleanly.
    FrontierModel,
    /// Deterministic safety gate prevented silently dropping an explicit approval.
    SafetyGate,
    /// Frontier model was unavailable, timed out, or returned invalid output.
    FailSafe,
    /// Arbiter was explicitly disabled via Host setting or environment.
    Disabled,
}

/// Complete arbiter decision for a candidate push.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    pub decision: Decision,
    pub reasoning: String,
    pub source: VerdictSource,
    /// What the model chose, where the Host did otherwise ([`apply_safety_physics`]).
    pub overruled: Option<Decision>,
}

/// Compact live context evaluated by the Attention Arbiter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Candidate {
    pub event_kind: String,
    pub agent_name: String,
    pub agent_id: String,
    pub session: String,
    pub message: String,
    pub desk_active: bool,
    pub last_read_age_secs: Option<i64>,
    pub active_voice_call: bool,
    pub local_time_hhmm: String,
    pub recent_pushes_10m: usize,
    pub recent_agent_pushes_10m: usize,
    pub is_janitor: bool,
    pub static_alert_on: bool,
    pub is_explicit_approval_gate: bool,
    pub decision_age_secs: Option<i64>,
    /// The owner typed the message this answers in the desktop app.
    pub asked_from_desktop: bool,
    /// It is a question the arbiter is asked about again if it stays silent now.
    pub asked_again_if_silent: bool,
    /// How often the arbiter has kept this question off the phone already.
    pub earlier_silences: u32,
}

/// Sliding 10-minute window of dispatched pushes for storm awareness.
#[derive(Debug, Default)]
pub struct PushHistory {
    entries: VecDeque<(i64, String)>,
}

impl PushHistory {
    fn prune(&mut self, now_ms: i64) {
        let cutoff = now_ms.saturating_sub(RECENT_WINDOW_MS);
        while self.entries.front().is_some_and(|(at, _)| *at < cutoff) {
            self.entries.pop_front();
        }
    }

    /// Returns `(total_pushes_in_last_10m, pushes_for_agent_in_last_10m)`.
    pub fn counts(&mut self, agent_key: &str, now_ms: i64) -> (usize, usize) {
        self.prune(now_ms);
        let total = self.entries.len();
        let agent = self
            .entries
            .iter()
            .filter(|(_, key)| key == agent_key)
            .count();
        (total, agent)
    }

    /// Records a dispatched push at `now_ms`.
    pub fn record(&mut self, agent_key: &str, now_ms: i64) {
        self.prune(now_ms);
        if self.entries.len() >= MAX_HISTORY_ENTRIES {
            self.entries.pop_front();
        }
        self.entries.push_back((now_ms, agent_key.to_string()));
    }
}

/// Whether the Attention Arbiter is enabled (default-on).
pub fn is_enabled(directory: &crate::fleet::Directory) -> bool {
    if let Ok(raw) = std::env::var(ENV_ENABLE)
        && let Some(parsed) = parse_toggle(&raw)
    {
        return parsed;
    }
    if let Some(raw) = directory.setting(SETTING_KEY)
        && let Some(parsed) = parse_toggle(raw)
    {
        return parsed;
    }
    true
}

fn parse_toggle(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "on" | "yes" | "enabled" => Some(true),
        "0" | "false" | "off" | "no" | "disabled" => Some(false),
        _ => None,
    }
}

fn timeout() -> Duration {
    std::env::var(ENV_TIMEOUT_MS)
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .filter(|ms| *ms >= 250)
        .map(Duration::from_millis)
        .unwrap_or(DEFAULT_TIMEOUT)
}

/// How long a question waits for the arbiter to be asked again, once it has been kept off the
/// phone `silences` times: three minutes, then twice as long each time.
pub(super) fn recheck_after(silences: u32) -> Duration {
    let first = std::env::var(ENV_RECHECK_MS)
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .filter(|ms| *ms > 0)
        .map_or(RECHECK_AFTER, Duration::from_millis);
    first
        .saturating_mul(1 << silences.saturating_sub(1).min(16))
        .min(RECHECK_MOST)
}

/// One verdict as the Host's log has it: the facts the model was given and what it answered.
/// The message itself is named (`about`), never repeated.
pub fn verdict_record(about: &str, candidate: &Candidate, verdict: &Verdict) -> Value {
    let mut record = json!({
        "about": about,
        "event": candidate.event_kind,
        "agent": candidate.session,
        "decision": verdict.decision,
        "source": verdict.source,
        "reasoning": verdict.reasoning,
        "approval": candidate.is_explicit_approval_gate,
        "switch_on": candidate.static_alert_on,
        "desk_active": candidate.desk_active,
        "asked_from_desktop": candidate.asked_from_desktop,
        "active_voice_call": candidate.active_voice_call,
        "last_read_age_secs": candidate.last_read_age_secs,
        "recent_pushes_10m": candidate.recent_pushes_10m,
        "recent_agent_pushes_10m": candidate.recent_agent_pushes_10m,
    });
    if let Some(chosen) = verdict.overruled {
        record["model_decision"] = json!(chosen);
    }
    if let Some(age) = candidate.decision_age_secs {
        record["decision_age_secs"] = json!(age);
        record["earlier_silences"] = json!(candidate.earlier_silences);
        record["asked_again"] =
            json!(candidate.asked_again_if_silent && !verdict.decision.pushes());
    }
    record
}

fn supported_read_backend(name: &str) -> Option<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }
    let canonical = clarp_backend::canonical_id(trimmed);
    if !matches!(canonical, "codex" | "claude" | agy_acp::ID) {
        return None;
    }
    clarp_backend::by_id(canonical).map(|_| canonical.to_string())
}

/// Resolved frontier runtime `(backend, model, effort)` for a read-only arbiter call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontierRuntime {
    pub backend: String,
    pub model: Option<String>,
    pub effort: Option<String>,
}

/// Resolves the Host's frontier model runtime from `janitors/defaults`, falling back
/// to the agent's own frontier backend/model and then the Host's available read-only
/// frontier backend. Never selects flash, flash-lite, mini, nano, or haiku.
pub fn resolve_frontier_runtime(
    data_dir: &Path,
    agent_backend: Option<&str>,
    agent_model: Option<&str>,
) -> Option<FrontierRuntime> {
    let defaults = read_janitor_defaults_from(data_dir);
    choose_runtime(&defaults, agent_backend, agent_model)
}

fn choose_runtime(
    defaults: &JanitorDefaults,
    agent_backend: Option<&str>,
    agent_model: Option<&str>,
) -> Option<FrontierRuntime> {
    let named = |text: &str| {
        let text = text.trim();
        (!text.is_empty()).then(|| text.to_string())
    };
    let frontier = |model: &str| named(model).filter(|model| !is_non_frontier_model(model));

    // A model goes only to the tool it was chosen for: another tool refuses its name, and every
    // push would then be decided by the fallback.
    if let Some(backend) = supported_read_backend(&defaults.backend) {
        return Some(FrontierRuntime {
            backend,
            model: frontier(&defaults.model),
            effort: named(&defaults.effort),
        });
    }
    if let Some(backend) = agent_backend.and_then(supported_read_backend) {
        return Some(FrontierRuntime {
            backend,
            model: agent_model.and_then(frontier),
            effort: None,
        });
    }
    let backend = [
        ("CLARP_CODEX_PROGRAM", "codex"),
        ("CLARP_CLAUDE_PROGRAM", "claude"),
        ("CLARP_AGY_PROGRAM", agy_acp::ID),
    ]
    .into_iter()
    .find_map(|(env, id)| std::env::var_os(env).and_then(|_| supported_read_backend(id)))
    .or_else(|| {
        ["codex", "claude", agy_acp::ID]
            .into_iter()
            .find_map(supported_read_backend)
    })?;
    Some(FrontierRuntime {
        backend,
        model: None,
        effort: None,
    })
}

/// Formats `now_ms` as local `HH:MM` in the Host's system timezone.
pub fn local_time_hhmm(now_ms: i64) -> String {
    let Ok(ts) = jiff::Timestamp::from_millisecond(now_ms) else {
        return "00:00".to_string();
    };
    let zoned = ts.to_zoned(jiff::tz::TimeZone::system());
    format!("{:02}:{:02}", zoned.hour(), zoned.minute())
}

/// The message as the model is given it: whole, or of an enormous one the beginning and the
/// end, with how much is missing said between them.
pub fn message_for_model(text: &str) -> String {
    let count = text.chars().count();
    if count <= MAX_MESSAGE_CHARS {
        return text.to_string();
    }
    let half = MAX_MESSAGE_CHARS / 2;
    let left_out = count - 2 * half;
    let head: String = text.chars().take(half).collect();
    let tail: String = text.chars().skip(count - half).collect();
    format!("{head}\n[... {left_out} characters left out here ...]\n{tail}")
}

/// Parses a strict JSON verdict returned by OpenAI/Codex, Claude, or AGY.
pub fn parse_verdict(raw: &str) -> Result<Verdict, String> {
    let cleaned = raw.trim();
    if cleaned.is_empty() {
        return Err("empty arbiter response".to_string());
    }
    let object = if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(cleaned) {
        map
    } else {
        clarp_kernel::router::extract_json(cleaned)
            .map_err(|why| format!("arbiter response was not valid JSON: {why}"))?
    };
    let raw_decision = object
        .get("decision")
        .and_then(Value::as_str)
        .ok_or_else(|| "arbiter JSON missing string field 'decision'".to_string())?;
    let decision = Decision::parse(raw_decision)
        .ok_or_else(|| format!("unknown arbiter decision: {raw_decision}"))?;
    let reasoning = object
        .get("reasoning")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    Ok(Verdict {
        decision,
        reasoning,
        source: VerdictSource::FrontierModel,
        overruled: None,
    })
}

/// Enforces deterministic safety physics on top of a frontier verdict:
/// explicit approval gates are never silently dropped.
pub fn apply_safety_physics(candidate: &Candidate, mut verdict: Verdict) -> Verdict {
    if candidate.is_explicit_approval_gate && !verdict.decision.pushes() {
        verdict.overruled = Some(verdict.decision);
        verdict.decision = Decision::PushNow;
        verdict.source = VerdictSource::SafetyGate;
        if verdict.reasoning.is_empty() {
            verdict.reasoning = "explicit approval gate preserved by safety physics".to_string();
        }
    }
    verdict
}

/// Fail-safe fallback when the frontier arbiter errors, times out, or is unavailable:
/// - Explicit approval gates and non-janitor `needs_you` always push safely.
/// - Routine janitor/account storms are rate-limited (`SILENT`).
/// - Normal events fall back to static alert settings and desk presence.
pub fn fail_safe(candidate: &Candidate, reason: &str) -> Verdict {
    if candidate.is_explicit_approval_gate {
        return Verdict {
            decision: Decision::PushNow,
            reasoning: format!("safety gate preserved on arbiter fallback: {reason}"),
            source: VerdictSource::SafetyGate,
            overruled: None,
        };
    }
    if candidate.is_janitor || candidate.event_kind == Event::Account.id() {
        let decision = if candidate.recent_agent_pushes_10m >= 1
            || candidate.recent_pushes_10m >= 4
            || !candidate.static_alert_on
            || candidate.desk_active
        {
            Decision::Silent
        } else {
            Decision::PushNow
        };
        return Verdict {
            decision,
            reasoning: format!("janitor/account storm rate-limit fallback: {reason}"),
            source: VerdictSource::FailSafe,
            overruled: None,
        };
    }
    if candidate.event_kind == Event::NeedsYou.id() {
        return Verdict {
            decision: Decision::PushNow,
            reasoning: format!("needs_you preserved on arbiter fallback: {reason}"),
            source: VerdictSource::FailSafe,
            overruled: None,
        };
    }
    let decision = if candidate.desk_active || !candidate.static_alert_on {
        Decision::Silent
    } else {
        Decision::PushNow
    };
    Verdict {
        decision,
        reasoning: format!("static fallback on arbiter error: {reason}"),
        source: VerdictSource::FailSafe,
        overruled: None,
    }
}

/// Evaluates a candidate with a caller-supplied model invoker, enforcing Lockdown Mode
/// absolute precedence before the invoker ever runs, plus deterministic safety physics
/// and fail-safe recovery.
pub fn evaluate_guarded<F>(
    lockdown_active: bool,
    enabled: bool,
    candidate: &Candidate,
    invoke: F,
) -> Verdict
where
    F: FnOnce(&Reading) -> Result<String, String>,
{
    if lockdown_active {
        return Verdict {
            decision: Decision::Silent,
            reasoning: "Lockdown Mode active — unconditionally suppressed".to_string(),
            source: VerdictSource::Lockdown,
            overruled: None,
        };
    }
    if !enabled {
        let decision = if candidate.is_explicit_approval_gate {
            Decision::PushNow
        } else if candidate.desk_active && candidate.event_kind != Event::NeedsYou.id() {
            Decision::Silent
        } else if candidate.static_alert_on {
            Decision::PushNow
        } else {
            Decision::Silent
        };
        return Verdict {
            decision,
            reasoning: "attention arbiter disabled".to_string(),
            source: VerdictSource::Disabled,
            overruled: None,
        };
    }
    let asked = serde_json::to_string_pretty(&json!({ "candidate": candidate }))
        .unwrap_or_else(|_| "{}".to_string());
    let reading = Reading {
        instructions: INSTRUCTIONS.to_string(),
        asked,
        schema: SCHEMA.to_string(),
        model: None,
        effort: None,
        read_dir: None,
    };
    match invoke(&reading).and_then(|raw| parse_verdict(&raw)) {
        Ok(verdict) => apply_safety_physics(candidate, verdict),
        Err(why) => fail_safe(candidate, &why),
    }
}

/// Evaluates a live candidate push on the pusher thread using the Host's configured
/// frontier model via stripped read-only `Backend::reads`.
pub(super) fn evaluate(
    works: &Works,
    directory: &crate::fleet::Directory,
    candidate: &Candidate,
    agent_backend: Option<&str>,
    agent_model: Option<&str>,
) -> Verdict {
    let now = works.clock.now_ms();
    let lockdown_active = works.lockdown.is_active(now);
    let enabled = is_enabled(directory);
    evaluate_guarded(lockdown_active, enabled, candidate, |base_reading| {
        let Some(runtime) = resolve_frontier_runtime(&works.data_dir, agent_backend, agent_model)
        else {
            return Err("no frontier read-only backend available".to_string());
        };
        let reading = Reading {
            model: runtime.model,
            effort: runtime.effort,
            ..base_reading.clone()
        };
        works
            .runtime
            .block_on(crate::once::read(
                &works.shim,
                &runtime.backend,
                &reading,
                timeout(),
            ))
            .map_err(|why| why.words())
    })
}

/// Applies a `RING_URGENT` elevation to an outgoing APNs/FCM alert payload.
/// Bound agents retain their neutral privacy-safe banner text untouched.
pub(super) fn elevate_urgent_payload(payload: &mut Value) {
    if let Some(aps) = payload.get_mut("aps").and_then(Value::as_object_mut) {
        aps.insert("interruption-level".into(), json!("time-sensitive"));
        aps.insert("sound".into(), json!("default"));
        aps.insert("relevance-score".into(), json!(1.0));
    }
    payload["needs_response"] = json!(true);
    payload["attention_decision"] = json!(Decision::RingUrgent.as_str());
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;
