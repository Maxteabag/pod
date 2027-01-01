//! Stateless fluid voice barge-in turn arbitration (`POST /voice/barge-in-arbiter`).
//!
//! Instead of hardcoded noise wordlists or brittle mode flags, a short local speaker-duck
//! reflex hands the interrupted clip context and captured utterance to the session's or
//! Host's configured frontier model via stripped read-only `Backend::reads`. Only an empty
//! or whitespace-only utterance takes a sub-millisecond fast path.

use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::{Extension, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use clarp_backend::Reading;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::edge::{ApiError, App, Principal};
use crate::features::janitor_defaults::{self, JanitorDefaults, Tier};
use crate::fleet::AgentRecord;
use crate::once::{Unanswered, supports_read_only};

/// Maximum time the arbiter waits for a single read-only model verdict.
const ARBITER_TIMEOUT: Duration = Duration::from_secs(20);

/// Fluid turn-arbitration instructions shared across all backends.
const ARBITER_INSTRUCTIONS: &str = "\
You are the fluid turn-arbitration brain of Pod, a voice-first AI assistant.
A ~15-line deterministic audio reflex has already ducked the speaker in 20ms when the microphone detected sound.
Now you decide what to do next — with zero hardcoded mode flags.

Given:
- recent: the recent conversation, oldest first. Use it to resolve references and corrections.
- interrupted_clip_text: exact text of the clip that was playing when the microphone detected sound
- spoken_ratio: approximate fraction (0.0 to 1.0) of interrupted_clip_text the user already heard before interruption (may be null)
- spoken_so_far: approximate words already heard before interruption (when spoken_ratio is given)
- unspoken_remaining: approximate words the assistant was about to say next (when spoken_ratio is given)
- queued_clips: any additional synthesized clips already queued behind this one
- user_utterance: what the microphone captured (may be empty, noise, or speech in any language or mix of languages)
- in_active_call: whether the user is currently in an active voice call (may be null)
- locale: optional locale hint. Follow the language actually spoken, even when it differs from this hint.

Choose EXACTLY ONE action:
1. \"discard_and_pivot\": The user is asking a new question, redirecting, correcting a mistake, or stopping you. Drop unspoken_remaining AND any stale queued_clips, and hand the turn to the user's new utterance.
2. \"resume_seamlessly\": The user gave a backchannel or encouragement (\"yeah\", \"mm-hmm\", \"right, keep going\", \"ja, skjønner\", etc.) meaning they want you to continue your thought. Resume naturally from the cutoff without repeating what was already spoken.
3. \"acknowledge_aside_and_continue\": The user dropped a quick side-note/request AND explicitly wants you to keep going with your current explanation. Provide a crisp 3-8 word spoken acknowledgment in `aside_ack` (matching the user's language), then continue the interrupted clip.
4. \"ignore_noise_and_resume\": Empty transcript, cough, or unrelated background TV/radio bleed. Resume seamlessly without commenting on the noise.

Respond ONLY with valid JSON matching the schema (no markdown fences):
- \"action\": one of \"discard_and_pivot\", \"resume_seamlessly\", \"acknowledge_aside_and_continue\", \"ignore_noise_and_resume\"
- \"aside_ack\": short spoken acknowledgment (3-8 words) ONLY when action is \"acknowledge_aside_and_continue\", otherwise null
- \"reason\": one concise sentence explaining why";

/// OpenAI strict-mode JSON schema: all properties required, optional `aside_ack` nullable.
pub(crate) const ARBITER_SCHEMA: &str = r#"{"type":"object","additionalProperties":false,"required":["action","aside_ack","reason"],"properties":{"action":{"type":"string","enum":["discard_and_pivot","resume_seamlessly","acknowledge_aside_and_continue","ignore_noise_and_resume"]},"aside_ack":{"type":["string","null"]},"reason":{"type":"string"}}}"#;

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct BargeInArbiterRequest {
    #[serde(default)]
    pub session: Option<String>,
    #[serde(default)]
    pub interrupted_clip_text: String,
    #[serde(default)]
    pub spoken_ratio: Option<f32>,
    #[serde(default)]
    pub queued_clips: Option<Vec<String>>,
    #[serde(default)]
    pub user_utterance: String,
    #[serde(default)]
    pub in_active_call: Option<bool>,
    #[serde(default)]
    pub locale: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum BargeInAction {
    DiscardAndPivot,
    ResumeSeamlessly,
    AcknowledgeAsideAndContinue,
    IgnoreNoiseAndResume,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct BargeInArbiterResponse {
    pub action: BargeInAction,
    pub aside_ack: Option<String>,
    pub reason: String,
    pub elapsed_ms: u64,
    pub model: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ArbiterRuntime {
    pub backend: String,
    pub model: Option<String>,
    pub effort: Option<String>,
}

impl ArbiterRuntime {
    pub(crate) fn model_label(&self) -> String {
        match &self.model {
            Some(model) if !model.trim().is_empty() => model.clone(),
            _ => self.backend.clone(),
        }
    }
}

#[derive(Debug, Deserialize)]
struct ArbiterVerdict {
    action: BargeInAction,
    #[serde(default)]
    aside_ack: Option<String>,
    reason: String,
}

pub fn routes() -> Router<App> {
    Router::new().route("/voice/barge-in-arbiter", post(arbitrate))
}

async fn arbitrate(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<BargeInArbiterResponse>, ApiError> {
    let started = Instant::now();
    let request: BargeInArbiterRequest = serde_json::from_slice(&body)
        .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "bad json"))?;

    let session_name = request
        .session
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let member = session_name.and_then(|name| app.member(name));
    if let Some(member) = &member {
        let reader = crate::bound_privacy::reader_of(&app, Some(&principal), &headers).await?;
        if !crate::bound_privacy::may_read(&reader, &member.record) {
            return Err(crate::bound_privacy::words_refused(&member.record.persona));
        }
    }

    if request.user_utterance.trim().is_empty() {
        return Ok(Json(BargeInArbiterResponse {
            action: BargeInAction::IgnoreNoiseAndResume,
            aside_ack: None,
            reason: "Empty or whitespace-only utterance.".to_string(),
            elapsed_ms: started.elapsed().as_millis() as u64,
            model: "fast-path".to_string(),
        }));
    }

    // What is said with an agent bound to a provider of its own is shown to no other model. The
    // user's words go to the agent, which judges them itself.
    if member
        .as_ref()
        .is_some_and(|member| !super::context::permitted(member))
    {
        return Ok(Json(BargeInArbiterResponse {
            action: BargeInAction::DiscardAndPivot,
            aside_ack: None,
            reason: "This conversation is private.".to_string(),
            elapsed_ms: started.elapsed().as_millis() as u64,
            model: "fast-path".to_string(),
        }));
    }

    let defaults = janitor_defaults::read(&app, Tier::Fast);
    let session = member
        .as_ref()
        .map(|member| &member.record)
        .filter(|record| supports_read_only(&record.backend));
    let fallback = janitor_defaults::for_job(
        &app,
        janitor_defaults::Job::Reader,
        Tier::Fast,
        session.map_or("", |record| record.backend.as_str()),
        "",
        "",
    )
    .await
    .map_err(|why| ApiError::new(StatusCode::SERVICE_UNAVAILABLE, why))?;
    let runtime = resolve_arbiter_runtime(session, &defaults, &fallback)?;

    let recent = match member.as_deref() {
        Some(m) => super::context::recent(m).await,
        None => vec![],
    };
    let reading = build_reading(&request, &runtime, recent);
    let raw = super::context::read(
        &app,
        &runtime.backend,
        reading,
        ARBITER_TIMEOUT,
        super::context::scope(member.as_deref()),
    )
    .await
    .map_err(unanswered_error)?;
    let (action, aside_ack, reason) = parse_arbiter_output(&raw).map_err(|why| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            format!("invalid arbiter response: {why}"),
        )
    })?;

    Ok(Json(BargeInArbiterResponse {
        action,
        aside_ack,
        reason,
        elapsed_ms: started.elapsed().as_millis() as u64,
        model: runtime.model_label(),
    }))
}

fn unanswered_error(err: Unanswered) -> ApiError {
    let status = match &err {
        Unanswered::TimedOut | Unanswered::RoutingTimeout(_) => StatusCode::GATEWAY_TIMEOUT,
        Unanswered::NoSuchTool(_) => StatusCode::SERVICE_UNAVAILABLE,
        Unanswered::PromptNotEncodable(_) | Unanswered::PromptTooLarge(_) => {
            StatusCode::BAD_REQUEST
        }
        Unanswered::NotStarted(_) | Unanswered::Failed(_) | Unanswered::NoAnswer(_) => {
            StatusCode::BAD_GATEWAY
        }
    };
    ApiError::new(status, err.words())
}

/// Inherit the session's configured frontier model and backend when read-only capable,
/// otherwise inherit the Fast tier of `janitors/defaults` without hardcoding any weak model.
pub(crate) fn resolve_arbiter_runtime(
    session_record: Option<&AgentRecord>,
    defaults: &JanitorDefaults,
    fallback: &JanitorDefaults,
) -> Result<ArbiterRuntime, ApiError> {
    let non_empty = |value: &str| {
        let trimmed = value.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    };
    let same_default_backend = |backend: &str| {
        defaults.backend.trim().is_empty()
            || clarp_backend::canonical_id(defaults.backend.trim()) == backend
    };

    if let Some(record) = session_record
        && supports_read_only(&record.backend)
    {
        let backend = clarp_backend::canonical_id(record.backend.trim()).to_string();
        let model = non_empty(&record.model)
            .or_else(|| same_default_backend(&backend).then(|| non_empty(&defaults.model))?);
        let effort = non_empty(&record.effort)
            .or_else(|| same_default_backend(&backend).then(|| non_empty(&defaults.effort))?);
        return Ok(ArbiterRuntime {
            backend,
            model,
            effort,
        });
    }

    if supports_read_only(&fallback.backend) {
        let backend = clarp_backend::canonical_id(fallback.backend.trim()).to_string();
        return Ok(ArbiterRuntime {
            backend,
            model: non_empty(&fallback.model),
            effort: non_empty(&fallback.effort),
        });
    }

    Err(ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "no read-only arbiter backend available",
    ))
}

fn normalized_ratio(spoken_ratio: Option<f32>) -> Option<f32> {
    spoken_ratio
        .filter(|value| value.is_finite())
        .map(|value| value.clamp(0.0, 1.0))
}

/// Splits `interrupted_clip_text` at a word boundary near `spoken_ratio` so the model
/// sees `spoken_so_far` and `unspoken_remaining`.
pub(crate) fn split_interrupted_clip(
    text: &str,
    spoken_ratio: Option<f32>,
) -> (Option<String>, Option<String>) {
    let Some(ratio) = normalized_ratio(spoken_ratio) else {
        return (None, None);
    };
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.is_empty() {
        return (Some(String::new()), Some(String::new()));
    }
    let cutoff = ((words.len() as f32) * ratio).round() as usize;
    let cutoff = cutoff.min(words.len());
    (
        Some(words[..cutoff].join(" ")),
        Some(words[cutoff..].join(" ")),
    )
}

pub(crate) fn build_reading(
    request: &BargeInArbiterRequest,
    runtime: &ArbiterRuntime,
    recent: Vec<Value>,
) -> Reading {
    let ratio = normalized_ratio(request.spoken_ratio);
    let (spoken_so_far, unspoken_remaining) =
        split_interrupted_clip(&request.interrupted_clip_text, ratio);
    let queued_clips = request.queued_clips.as_deref().unwrap_or(&[]);
    let payload = json!({
        "session":request.session, "recent":recent,
        "interrupted_clip_text": request.interrupted_clip_text,
        "spoken_ratio": ratio,
        "spoken_so_far": spoken_so_far,
        "unspoken_remaining": unspoken_remaining,
        "queued_clips": queued_clips,
        "user_utterance": request.user_utterance,
        "in_active_call": request.in_active_call,
        "locale": request.locale,
    });
    let asked = format!(
        "INPUT:\n{}",
        serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string())
    );
    Reading {
        instructions: ARBITER_INSTRUCTIONS.to_string(),
        asked,
        schema: ARBITER_SCHEMA.to_string(),
        model: runtime.model.clone(),
        effort: runtime.effort.clone(),
        read_dir: None,
    }
}

pub(crate) fn parse_arbiter_output(
    raw: &str,
) -> Result<(BargeInAction, Option<String>, String), String> {
    let object = clarp_kernel::router::extract_json(raw)?;
    let verdict: ArbiterVerdict = serde_json::from_value(Value::Object(object))
        .map_err(|err| format!("verdict schema mismatch: {err}"))?;
    let reason = verdict.reason.trim().to_string();
    if reason.is_empty() {
        return Err("missing non-empty reason".to_string());
    }
    let aside_ack = match verdict.action {
        BargeInAction::AcknowledgeAsideAndContinue => verdict
            .aside_ack
            .map(|text| text.trim().to_string())
            .filter(|text| !text.is_empty()),
        _ => None,
    };
    Ok((verdict.action, aside_ack, reason))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn schema_meets_openai_strict_mode_requirements() {
        let schema: Value = serde_json::from_str(ARBITER_SCHEMA).unwrap();
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["additionalProperties"], false);
        let props = schema["properties"].as_object().unwrap();
        let required: Vec<&str> = schema["required"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap())
            .collect();
        for key in props.keys() {
            assert!(
                required.contains(&key.as_str()),
                "OpenAI strict mode requires every property in `required`: missing {key}"
            );
        }
        assert_eq!(props["aside_ack"]["type"], json!(["string", "null"]));
        assert_eq!(
            props["action"]["enum"],
            json!([
                "discard_and_pivot",
                "resume_seamlessly",
                "acknowledge_aside_and_continue",
                "ignore_noise_and_resume"
            ])
        );
    }

    #[test]
    fn parse_arbiter_output_covers_all_four_actions_and_rejects_bad_payloads() {
        let cases = [
            (
                r#"{"action":"discard_and_pivot","aside_ack":null,"reason":"User asked a direct question."}"#,
                BargeInAction::DiscardAndPivot,
                None,
                "User asked a direct question.",
            ),
            (
                "```json\n{\"action\":\"resume_seamlessly\",\"aside_ack\":\"\",\"reason\":\"Norwegian backchannel affirmation.\"}\n```",
                BargeInAction::ResumeSeamlessly,
                None,
                "Norwegian backchannel affirmation.",
            ),
            (
                r#"{"action":"acknowledge_aside_and_continue","aside_ack":"Got it, noted floating call pill.","reason":"Side request with explicit continue."}"#,
                BargeInAction::AcknowledgeAsideAndContinue,
                Some("Got it, noted floating call pill.".to_string()),
                "Side request with explicit continue.",
            ),
            (
                r#"{"action":"ignore_noise_and_resume","aside_ack":"should be stripped","reason":"Background TV outro bleed."}"#,
                BargeInAction::IgnoreNoiseAndResume,
                None,
                "Background TV outro bleed.",
            ),
        ];
        for (raw, expected_action, expected_aside, expected_reason) in cases {
            let (action, aside, reason) = parse_arbiter_output(raw).unwrap();
            assert_eq!(action, expected_action);
            assert_eq!(aside, expected_aside);
            assert_eq!(reason, expected_reason);
        }

        assert!(
            parse_arbiter_output(
                r#"{"action":"hold_as_raised_hand","aside_ack":null,"reason":"invalid"}"#
            )
            .is_err()
        );
        assert!(
            parse_arbiter_output(
                r#"{"action":"discard_and_pivot","aside_ack":null,"reason":"   "}"#
            )
            .is_err()
        );
        assert!(parse_arbiter_output("not json").is_err());
    }

    #[test]
    fn frontier_model_inheritance_prefers_session_then_host_defaults_with_no_weak_models() {
        let host_defaults = JanitorDefaults {
            backend: "codex".to_string(),
            model: "gpt-5.4".to_string(),
            effort: "medium".to_string(),
        };
        let session = AgentRecord {
            backend: "claude".to_string(),
            model: "claude-opus-4-6".to_string(),
            effort: "high".to_string(),
            ..AgentRecord::default()
        };

        let inherited =
            resolve_arbiter_runtime(Some(&session), &host_defaults, &host_defaults).unwrap();
        assert_eq!(inherited.backend, "claude");
        assert_eq!(inherited.model.as_deref(), Some("claude-opus-4-6"));
        assert_eq!(inherited.effort.as_deref(), Some("high"));
        assert_eq!(inherited.model_label(), "claude-opus-4-6");

        // Session with empty model and matching backend inherits Host janitor defaults.
        let matching_session = AgentRecord {
            backend: "codex".to_string(),
            model: String::new(),
            effort: String::new(),
            ..AgentRecord::default()
        };
        let from_defaults =
            resolve_arbiter_runtime(Some(&matching_session), &host_defaults, &host_defaults)
                .unwrap();
        assert_eq!(from_defaults.backend, "codex");
        assert_eq!(from_defaults.model.as_deref(), Some("gpt-5.4"));
        assert_eq!(from_defaults.effort.as_deref(), Some("medium"));

        // Session with empty model on a different backend keeps backend default (no cross-vendor model leak).
        let other_vendor = AgentRecord {
            backend: "agy-acp".to_string(),
            model: String::new(),
            effort: String::new(),
            ..AgentRecord::default()
        };
        let own_default =
            resolve_arbiter_runtime(Some(&other_vendor), &host_defaults, &host_defaults).unwrap();
        assert_eq!(own_default.backend, "agy-acp");
        assert_eq!(own_default.model, None);
        assert_eq!(own_default.model_label(), "agy-acp");

        // No session or non-read-only session falls back to Host janitor defaults.
        let no_session = resolve_arbiter_runtime(None, &host_defaults, &host_defaults).unwrap();
        assert_eq!(no_session.backend, "codex");
        assert_eq!(no_session.model.as_deref(), Some("gpt-5.4"));

        let grok_session = AgentRecord {
            backend: "grok".to_string(),
            model: "grok-4".to_string(),
            ..AgentRecord::default()
        };
        let from_fallback =
            resolve_arbiter_runtime(Some(&grok_session), &host_defaults, &host_defaults).unwrap();
        assert_eq!(from_fallback.backend, "codex");
        assert_eq!(from_fallback.model.as_deref(), Some("gpt-5.4"));

        // Never hardcode weak models when defaults are empty.
        let empty = JanitorDefaults::default();
        let fallback_only = JanitorDefaults {
            backend: "claude".to_string(),
            model: String::new(),
            effort: String::new(),
        };
        let bare = resolve_arbiter_runtime(None, &empty, &fallback_only).unwrap();
        assert_eq!(bare.model, None);
        for forbidden in ["haiku", "mini", "flash"] {
            assert!(
                !bare.model_label().to_ascii_lowercase().contains(forbidden),
                "arbiter must never hardcode weak model {forbidden}"
            );
        }
    }

    #[test]
    fn split_interrupted_clip_handles_ratios_and_unicode() {
        let text = "Så neste steg er å kjøre testen på byggeserveren";
        assert_eq!(split_interrupted_clip(text, None), (None, None));
        assert_eq!(split_interrupted_clip(text, Some(f32::NAN)), (None, None));
        let (spoken, remaining) = split_interrupted_clip(text, Some(0.5));
        assert_eq!(spoken.as_deref(), Some("Så neste steg er å"));
        assert_eq!(remaining.as_deref(), Some("kjøre testen på byggeserveren"));
        let (all_spoken, none_left) = split_interrupted_clip(text, Some(1.5));
        assert_eq!(all_spoken.as_deref(), Some(text));
        assert_eq!(none_left.as_deref(), Some(""));
    }
}
