//! Stateless frontier-model attention arbiter for candidate push notifications.
//!
//! Evaluates each candidate alert with compact live context (user desk presence,
//! last-read age, active voice call state, local time of day, recent push volume,
//! event kind, agent identity, and message preview) using a read-only frontier
//! model call (`Backend::reads`) and returns one of four decisions:
//!
//! - `RING_URGENT`: production outage or critical blocker — pushes immediately as
//!   time-sensitive with sound, even if it arrived as a normal `reply` on a
//!   `needs`-only agent.
//! - `PUSH_NOW`: genuine human action needed right now — pushes immediately.
//! - `AMBIENT_DIGEST`: routine completions, overnight housekeeping, or repeated
//!   janitor alert storms — zero push.
//! - `SILENT`: transient auto-recovered error or chat read seconds ago — zero push.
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

use clarp_backend::Reading;
use clarp_kernel::notify_events::Event;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::Works;

/// Host fleet-setting key that toggles the attention arbiter (`"on"` by default).
pub const SETTING_KEY: &str = "notify.attention_arbiter";
/// Environment variable override (`off`/`false`/`0` disables; `on`/`true`/`1` enables).
pub const ENV_ENABLE: &str = "CLARP_ATTENTION_ARBITER";
/// Optional environment override for the arbiter call timeout in milliseconds.
pub const ENV_TIMEOUT_MS: &str = "CLARP_ATTENTION_ARBITER_TIMEOUT_MS";

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);
const RECENT_WINDOW_MS: i64 = 10 * 60 * 1_000;
const MAX_HISTORY_ENTRIES: usize = 256;
const MAX_PREVIEW_CHARS: usize = 600;

/// Strict JSON schema enforced across OpenAI/Codex, Claude, and AGY backends.
pub const SCHEMA: &str = r#"{"type":"object","additionalProperties":false,"required":["decision","banner_title","banner_body","reasoning"],"properties":{"decision":{"type":"string","enum":["RING_URGENT","PUSH_NOW","AMBIENT_DIGEST","SILENT"]},"banner_title":{"type":["string","null"]},"banner_body":{"type":["string","null"]},"reasoning":{"type":"string"}}}"#;

const INSTRUCTIONS: &str = "\
You are Pod's Attention Arbiter. Protect the user's flow state while ensuring they never miss \
a live production outage, critical blocker, explicit approval gate, or time-sensitive human \
judgment.

Decision rules:
- RING_URGENT: live production outage, failed rollback, critical blocker, or imminent deadline \
  requiring immediate human intervention (even if event_kind is 'reply' on a needs-only agent).
- PUSH_NOW: genuine human action or explicit approval needed right now.
- AMBIENT_DIGEST: routine sub-agent/janitor completions, overnight housekeeping (00:00-07:00), \
  stale low-priority reminders, or repeated janitor/account alert storms -> zero push.
- SILENT: transient auto-recovered error, chat just read seconds ago (small last_read_age_secs), \
  or non-urgent message while the user is actively at their desk or on a voice call -> zero push.

Return ONLY one JSON object matching the required schema.";

/// Four-way attention decision for a candidate push notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Decision {
    RingUrgent,
    PushNow,
    AmbientDigest,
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
            Self::AmbientDigest => "AMBIENT_DIGEST",
            Self::Silent => "SILENT",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "RING_URGENT" => Some(Self::RingUrgent),
            "PUSH_NOW" => Some(Self::PushNow),
            "AMBIENT_DIGEST" => Some(Self::AmbientDigest),
            "SILENT" => Some(Self::Silent),
            _ => None,
        }
    }
}

/// Provenance of a [`Verdict`], used for diagnostics and testing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
    pub banner_title: Option<String>,
    pub banner_body: Option<String>,
    pub reasoning: String,
    pub source: VerdictSource,
}

/// Compact live context evaluated by the Attention Arbiter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Candidate {
    pub event_kind: String,
    pub agent_name: String,
    pub agent_id: String,
    pub session: String,
    pub message_preview: String,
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

/// Returns `true` if a model name belongs to a downgraded non-frontier tier
/// (flash, flash-lite, mini, nano, haiku) that the arbiter must never use.
pub fn is_non_frontier_model(model: &str) -> bool {
    let lower = model.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|token| matches!(token, "flash" | "mini" | "haiku" | "nano" | "lite"))
}

fn supported_read_backend(name: &str) -> Option<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }
    let canonical = clarp_backend::canonical_id(trimmed);
    if !matches!(canonical, "codex" | "claude" | "agy") {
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
    let defaults = crate::features::package_control::read_janitor_defaults_from(data_dir);
    let backend = supported_read_backend(&defaults.backend)
        .or_else(|| agent_backend.and_then(supported_read_backend))
        .or_else(|| {
            [
                ("CLARP_CODEX_PROGRAM", "codex"),
                ("CLARP_CLAUDE_PROGRAM", "claude"),
                ("CLARP_AGY_PROGRAM", "agy"),
            ]
            .into_iter()
            .find_map(|(env, id)| std::env::var_os(env).and_then(|_| supported_read_backend(id)))
        })
        .or_else(|| {
            ["codex", "claude", "agy"]
                .into_iter()
                .find_map(supported_read_backend)
        })?;

    let frontier_model = |candidate: Option<&str>| -> Option<String> {
        let trimmed = candidate?.trim();
        if trimmed.is_empty() || is_non_frontier_model(trimmed) {
            return None;
        }
        Some(trimmed.to_string())
    };
    let model = frontier_model(Some(&defaults.model)).or_else(|| frontier_model(agent_model));
    let effort = (!defaults.effort.trim().is_empty()).then(|| defaults.effort.trim().to_string());
    Some(FrontierRuntime {
        backend,
        model,
        effort,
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

/// Clips a preview string safely at a UTF-8 character boundary.
pub fn clip_preview(text: &str) -> String {
    text.chars().take(MAX_PREVIEW_CHARS).collect()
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
    let clean_opt = |key: &str, max: usize| -> Option<String> {
        let text = object.get(key)?.as_str()?.trim();
        if text.is_empty() {
            return None;
        }
        Some(text.chars().take(max).collect())
    };
    let reasoning = object
        .get("reasoning")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    Ok(Verdict {
        decision,
        banner_title: clean_opt("banner_title", 60),
        banner_body: clean_opt("banner_body", 140),
        reasoning,
        source: VerdictSource::FrontierModel,
    })
}

/// Enforces deterministic safety physics on top of a frontier verdict:
/// explicit approval gates are never silently dropped.
pub fn apply_safety_physics(candidate: &Candidate, mut verdict: Verdict) -> Verdict {
    if candidate.is_explicit_approval_gate && !verdict.decision.pushes() {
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
/// - Routine janitor/account storms are rate-limited (`AMBIENT_DIGEST`).
/// - Normal events fall back to static alert settings and desk presence.
pub fn fail_safe(candidate: &Candidate, reason: &str) -> Verdict {
    if candidate.is_explicit_approval_gate {
        return Verdict {
            decision: Decision::PushNow,
            banner_title: None,
            banner_body: None,
            reasoning: format!("safety gate preserved on arbiter fallback: {reason}"),
            source: VerdictSource::SafetyGate,
        };
    }
    if candidate.is_janitor || candidate.event_kind == Event::Account.id() {
        let decision = if candidate.recent_agent_pushes_10m >= 1
            || candidate.recent_pushes_10m >= 4
            || !candidate.static_alert_on
            || candidate.desk_active
        {
            Decision::AmbientDigest
        } else {
            Decision::PushNow
        };
        return Verdict {
            decision,
            banner_title: None,
            banner_body: None,
            reasoning: format!("janitor/account storm rate-limit fallback: {reason}"),
            source: VerdictSource::FailSafe,
        };
    }
    if candidate.event_kind == Event::NeedsYou.id() {
        return Verdict {
            decision: Decision::PushNow,
            banner_title: None,
            banner_body: None,
            reasoning: format!("needs_you preserved on arbiter fallback: {reason}"),
            source: VerdictSource::FailSafe,
        };
    }
    let decision = if candidate.desk_active || !candidate.static_alert_on {
        Decision::Silent
    } else {
        Decision::PushNow
    };
    Verdict {
        decision,
        banner_title: None,
        banner_body: None,
        reasoning: format!("static fallback on arbiter error: {reason}"),
        source: VerdictSource::FailSafe,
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
            banner_title: None,
            banner_body: None,
            reasoning: "Lockdown Mode active — unconditionally suppressed".to_string(),
            source: VerdictSource::Lockdown,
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
            banner_title: None,
            banner_body: None,
            reasoning: "attention arbiter disabled".to_string(),
            source: VerdictSource::Disabled,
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
        web: false,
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
mod tests {
    use super::*;

    fn sample_candidate() -> Candidate {
        Candidate {
            event_kind: "reply".to_string(),
            agent_name: "Infra Monitor".to_string(),
            agent_id: "agent-infra".to_string(),
            session: "infra-monitor".to_string(),
            message_preview: "URGENT: Production Pod Host crashed after deploy; rollback failed."
                .to_string(),
            desk_active: false,
            last_read_age_secs: Some(600),
            active_voice_call: false,
            local_time_hhmm: "16:10".to_string(),
            recent_pushes_10m: 0,
            recent_agent_pushes_10m: 0,
            is_janitor: false,
            static_alert_on: false,
            is_explicit_approval_gate: false,
            decision_age_secs: None,
        }
    }

    #[test]
    fn parses_all_four_outcomes_across_openai_claude_and_agy_formats() {
        // OpenAI / Codex strict JSON output
        let openai = r#"{"decision":"RING_URGENT","banner_title":"Prod Outage","banner_body":"Host crashed; rollback failed.","reasoning":"Live outage requires immediate attention."}"#;
        let v1 = parse_verdict(openai).unwrap();
        assert_eq!(v1.decision, Decision::RingUrgent);
        assert!(v1.decision.pushes() && v1.decision.is_urgent());
        assert_eq!(v1.banner_title.as_deref(), Some("Prod Outage"));

        // Claude fenced markdown JSON output
        let claude = "```json\n{\"decision\": \"PUSH_NOW\", \"banner_title\": null, \"banner_body\": null, \"reasoning\": \"Approval gate blocks email.\"}\n```";
        let v2 = parse_verdict(claude).unwrap();
        assert_eq!(v2.decision, Decision::PushNow);
        assert!(v2.decision.pushes() && !v2.decision.is_urgent());
        assert_eq!(v2.banner_title, None);

        // AGY output with trailing metadata
        let agy = "Here is the decision:\n{\"decision\":\"AMBIENT_DIGEST\",\"banner_title\":null,\"banner_body\":null,\"reasoning\":\"Repeated janitor storm.\"}\nInteraction ID: abc-123";
        let v3 = parse_verdict(agy).unwrap();
        assert_eq!(v3.decision, Decision::AmbientDigest);
        assert!(!v3.decision.pushes());

        // Silent outcome (case-insensitive normalization)
        let silent = r#"{"decision":"silent","banner_title":"","banner_body":null,"reasoning":"Chat read 4s ago."}"#;
        let v4 = parse_verdict(silent).unwrap();
        assert_eq!(v4.decision, Decision::Silent);
        assert!(!v4.decision.pushes());
        assert_eq!(v4.banner_title, None);

        // Rejects unknown decision values and non-JSON
        assert!(parse_verdict(r#"{"decision":"MAYBE","reasoning":"?"}"#).is_err());
        assert!(parse_verdict("not json at all").is_err());
    }

    #[test]
    fn lockdown_mode_has_absolute_precedence_and_never_invokes_arbiter() {
        let mut candidate = sample_candidate();
        candidate.is_explicit_approval_gate = true;
        candidate.event_kind = "needs_you".to_string();
        candidate.static_alert_on = true;

        let mut invoked = false;
        let verdict = evaluate_guarded(true, true, &candidate, |_| {
            invoked = true;
            Ok(r#"{"decision":"RING_URGENT","banner_title":null,"banner_body":null,"reasoning":"urgent"}"#.to_string())
        });
        assert!(!invoked, "arbiter must never run while Lockdown is active");
        assert_eq!(verdict.decision, Decision::Silent);
        assert_eq!(verdict.source, VerdictSource::Lockdown);
    }

    #[test]
    fn explicit_approval_gate_cannot_be_silently_dropped_by_model_or_error() {
        let mut candidate = sample_candidate();
        candidate.event_kind = "needs_you".to_string();
        candidate.is_explicit_approval_gate = true;
        candidate.static_alert_on = true;

        // Even if model outputs SILENT, deterministic safety physics preserves PUSH_NOW.
        let v_model = evaluate_guarded(false, true, &candidate, |_| {
            Ok(r#"{"decision":"SILENT","banner_title":null,"banner_body":null,"reasoning":"quiet"}"#.to_string())
        });
        assert_eq!(v_model.decision, Decision::PushNow);
        assert_eq!(v_model.source, VerdictSource::SafetyGate);

        // Even if model times out / errors, explicit approval gate still pushes safely.
        let v_err = evaluate_guarded(false, true, &candidate, |_| Err("timeout".to_string()));
        assert_eq!(v_err.decision, Decision::PushNow);
        assert_eq!(v_err.source, VerdictSource::SafetyGate);
    }

    #[test]
    fn fail_safe_rate_limits_janitor_storms_while_preserving_needs_you() {
        // Repeated Hotseat / janitor alert storm -> AMBIENT_DIGEST on arbiter error.
        let mut storm = sample_candidate();
        storm.event_kind = "account".to_string();
        storm.is_janitor = true;
        storm.static_alert_on = true;
        storm.recent_agent_pushes_10m = 1;
        let v_storm = evaluate_guarded(false, true, &storm, |_| Err("backend down".to_string()));
        assert_eq!(v_storm.decision, Decision::AmbientDigest);
        assert_eq!(v_storm.source, VerdictSource::FailSafe);

        // Explicit non-janitor needs_you -> PUSH_NOW on arbiter error.
        let mut needs = sample_candidate();
        needs.event_kind = "needs_you".to_string();
        needs.is_janitor = false;
        needs.static_alert_on = true;
        let v_needs = evaluate_guarded(false, true, &needs, |_| Err("timeout".to_string()));
        assert_eq!(v_needs.decision, Decision::PushNow);
        assert_eq!(v_needs.source, VerdictSource::FailSafe);

        // Needs-only reply (static_alert_on=false) stays SILENT on arbiter error,
        // but escalates to RING_URGENT when the frontier model catches an outage.
        let outage = sample_candidate();
        let v_fallback = evaluate_guarded(false, true, &outage, |_| Err("timeout".to_string()));
        assert_eq!(v_fallback.decision, Decision::Silent);
        let v_caught = evaluate_guarded(false, true, &outage, |_| {
            Ok(r#"{"decision":"RING_URGENT","banner_title":"Prod Crash","banner_body":"Rollback failed","reasoning":"Live outage"}"#.to_string())
        });
        assert_eq!(v_caught.decision, Decision::RingUrgent);
        assert_eq!(v_caught.source, VerdictSource::FrontierModel);
    }

    #[test]
    fn frontier_guard_rejects_flash_mini_haiku_nano_and_lite_models() {
        assert!(is_non_frontier_model("gemini-3.8-flash"));
        assert!(is_non_frontier_model("gemini-2.5-flash-lite"));
        assert!(is_non_frontier_model("gpt-4o-mini"));
        assert!(is_non_frontier_model("claude-3-5-haiku"));
        assert!(is_non_frontier_model("gpt-5-nano"));
        assert!(!is_non_frontier_model("gemini-4-neon"));
        assert!(!is_non_frontier_model("claude-opus-4-6"));
        assert!(!is_non_frontier_model("gpt-5.4"));
        assert!(!is_non_frontier_model(""));
    }

    #[test]
    fn push_history_tracks_10_minute_sliding_window() {
        let mut history = PushHistory::default();
        history.record("hotseat", 1_000);
        history.record("hotseat", 60_000);
        history.record("other", 120_000);
        assert_eq!(history.counts("hotseat", 180_000), (3, 2));
        // After 10 minutes past the first entry, it expires cleanly.
        assert_eq!(history.counts("hotseat", 601_001), (2, 1));
    }

    #[test]
    fn ring_urgent_elevation_sets_time_sensitive_and_sound() {
        let mut payload = json!({
            "aps": {
                "alert": { "title": "Infra Monitor", "body": "Host crashed" },
                "interruption-level": "active",
                "relevance-score": 0.5
            },
            "needs_response": false
        });
        elevate_urgent_payload(&mut payload);
        assert_eq!(payload["aps"]["interruption-level"], "time-sensitive");
        assert_eq!(payload["aps"]["sound"], "default");
        assert_eq!(payload["aps"]["relevance-score"], 1.0);
        assert_eq!(payload["needs_response"], true);
        assert_eq!(payload["attention_decision"], "RING_URGENT");
    }
}
