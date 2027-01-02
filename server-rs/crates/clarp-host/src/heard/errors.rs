//! Structured, actionable error classification for `POST /transcribe`.
//!
//! Preserves the legacy HTTP status codes and `error` strings expected by existing clients
//! while adding `error_code`, `detail`, and `hint` fields whenever a failure has a clear,
//! user-remediable cause (no engine configured, missing API key, missing `ffmpeg`, or
//! upstream provider rejection).

use axum::http::StatusCode;
use clarp_kernel::heard::{self, Failure};
use clarp_speech::listen::Deaf;
use serde_json::json;

use super::Told;
use super::routes::refuse;

/// Why transcription is disabled (`503 server transcription disabled`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DisabledReason {
    /// Neither a local Whisper worker nor any cloud STT provider key is configured.
    NoEnginesConfigured,
    /// Cloud STT exists, but the caller explicitly requested local transcription without a local worker.
    LocalEngineUnavailable,
}

pub(super) enum AttemptError {
    LanguageSet,
    Disabled(DisabledReason),
    Failed {
        kind: Failure,
        detail: Option<String>,
    },
}

impl AttemptError {
    pub(super) fn problem(&self) -> &'static str {
        if let Self::Failed {
            kind: Failure::Failed,
            detail: Some(detail),
        } = self
            && let Some(class) = classify_failure_detail(detail, "transcription failed")
        {
            if class.error_code == "provider_quota_exceeded"
                && class.status != StatusCode::PAYMENT_REQUIRED
            {
                return "provider_rate_limited";
            }
            return class.error_code;
        }
        "transcription_failed"
    }

    pub(super) fn word(&self) -> &'static str {
        match self {
            Self::LanguageSet => Failure::Failed.client_words().1,
            Self::Disabled(_) => heard::DISABLED,
            Self::Failed { kind, .. } => kind.client_words().1,
        }
    }

    pub(super) fn health_word(&self) -> &'static str {
        match self {
            Self::Failed {
                kind: Failure::Busy,
                ..
            } => "busy",
            other => other.word(),
        }
    }

    pub(super) fn told(self) -> Told {
        match self {
            Self::LanguageSet => refuse(
                StatusCode::INTERNAL_SERVER_ERROR,
                Failure::Failed.client_words().1,
            ),
            Self::Disabled(reason) => disabled_response(reason),
            Self::Failed {
                kind: Failure::Failed,
                detail,
            } => failed_response(detail.as_deref()),
            Self::Failed { kind, .. } => {
                let (code, word) = kind.client_words();
                let status =
                    StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
                refuse(status, word)
            }
        }
    }
}

pub(super) fn engine_failure(kind: Failure, detail: impl std::fmt::Display) -> AttemptError {
    let text = detail.to_string();
    eprintln!("clarp-host: {}: {text}", kind.client_words().1);
    AttemptError::Failed {
        kind,
        detail: (!text.is_empty()).then_some(text),
    }
}

pub(super) fn deaf(error: Deaf, model: &str) -> AttemptError {
    match error {
        Deaf::Loading => engine_failure(Failure::Loading, model),
        Deaf::Busy => engine_failure(Failure::Busy, model),
        Deaf::Failed(why) => engine_failure(Failure::Failed, why),
    }
}

pub(super) fn disabled_response(reason: DisabledReason) -> Told {
    let (error_code, detail, hint) = match reason {
        DisabledReason::NoEnginesConfigured => (
            "transcription_unconfigured",
            "Speech to text is not set up on this computer.",
            "Choose a transcription engine in Settings, Speech and voice.",
        ),
        DisabledReason::LocalEngineUnavailable => (
            "local_transcription_disabled",
            "Speech to text on this computer is not installed.",
            "Install a model or choose another engine in Settings, Speech and voice.",
        ),
    };
    (
        StatusCode::SERVICE_UNAVAILABLE,
        json!({
            "error": heard::DISABLED,
            "error_code": error_code,
            "detail": detail,
            "hint": hint,
        }),
    )
}

struct ClassifiedFailure {
    status: StatusCode,
    error: &'static str,
    error_code: &'static str,
    detail: String,
    hint: &'static str,
}

pub(super) fn failed_response(detail: Option<&str>) -> Told {
    let word = Failure::Failed.client_words().1;
    let Some(raw) = detail else {
        return refuse(StatusCode::INTERNAL_SERVER_ERROR, word);
    };
    if let Some(classified) = classify_failure_detail(raw, word) {
        return (
            classified.status,
            json!({
                "error": classified.error,
                "error_code": classified.error_code,
                "detail": classified.detail,
                "hint": classified.hint,
            }),
        );
    }
    refuse(StatusCode::INTERNAL_SERVER_ERROR, word)
}

/// Maps safe, user-remediable STT runtime/configuration errors into structured client fields.
/// Non-retryable upstream billing/auth errors (402, 401, 403) preserve their 4xx status so
/// clients stop retrying immediately and surface an actionable message without leaking raw
/// upstream payloads or credentials.
/// Returns `None` for generic internal worker errors so raw stderr details stay private.
fn classify_failure_detail(raw: &str, default_error: &'static str) -> Option<ClassifiedFailure> {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("api key is not configured")
        || lower.contains("credentials are not configured")
        || lower.contains("project is not configured")
    {
        let user_detail = missing_credential_detail(&lower);
        return Some(ClassifiedFailure {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            error: default_error,
            error_code: "missing_api_key",
            detail: user_detail,
            hint: "Add the key or choose another engine in Settings, Speech and voice.",
        });
    }
    if lower.contains("ffmpeg is not installed") || lower.contains("ffmpeg is required") {
        return Some(ClassifiedFailure {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            error: default_error,
            error_code: "missing_ffmpeg",
            detail: "This engine needs ffmpeg, which is not installed on this computer.".to_owned(),
            hint: "Install ffmpeg on the computer, or choose another engine in Settings, Speech and voice.",
        });
    }
    // ElevenLabs can answer for an account without credits with 401 and `quota_exceeded`.
    if lower.contains("http 402")
        || lower.contains("payment required")
        || lower.contains("credits are depleted")
        || (lower.contains("http 401") && lower.contains("quota_exceeded"))
    {
        return Some(ClassifiedFailure {
            status: StatusCode::PAYMENT_REQUIRED,
            error: "The transcription provider is out of credits. Top up, or choose another engine.",
            error_code: "provider_quota_exceeded",
            detail: "The transcription provider is out of credits.".to_owned(),
            hint: "Top up the provider account, or choose another engine in Settings, Speech and voice.",
        });
    }
    if lower.contains("http 401") {
        return Some(ClassifiedFailure {
            status: StatusCode::UNAUTHORIZED,
            error: "The transcription provider did not accept the key.",
            error_code: "provider_auth_failed",
            detail: "The transcription provider did not accept the key.".to_owned(),
            hint: "Check the key in Settings, Speech and voice.",
        });
    }
    if lower.contains("http 403") {
        return Some(ClassifiedFailure {
            status: StatusCode::FORBIDDEN,
            error: "The transcription provider denied access with this key.",
            error_code: "provider_auth_failed",
            detail: "The transcription provider denied access with this key.".to_owned(),
            hint: "Check the key and what the account may use in Settings, Speech and voice.",
        });
    }
    if lower.contains("http 429") {
        return Some(ClassifiedFailure {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            error: default_error,
            error_code: "provider_quota_exceeded",
            detail: "The transcription provider is getting too many requests right now.".to_owned(),
            hint: "Try again shortly, or choose another engine in Settings, Speech and voice.",
        });
    }
    if lower.contains("http 5") {
        return Some(ClassifiedFailure {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            error: default_error,
            error_code: "provider_unavailable",
            detail: "The transcription provider has a temporary problem.".to_owned(),
            hint: "Try again shortly, or choose another engine in Settings, Speech and voice.",
        });
    }
    if raw.starts_with("unknown transcription engine:") {
        return Some(ClassifiedFailure {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            error: default_error,
            error_code: "unknown_engine",
            detail: "The chosen transcription engine is not available on this computer.".to_owned(),
            hint: "Choose another engine in Settings, Speech and voice.",
        });
    }
    None
}

fn missing_credential_detail(lower: &str) -> String {
    if lower.contains("openrouter") {
        "The OpenRouter key is missing.".to_owned()
    } else if lower.contains("deepgram") {
        "The Deepgram key is missing.".to_owned()
    } else if lower.contains("elevenlabs") {
        "The ElevenLabs key is missing.".to_owned()
    } else if lower.contains("cartesia") {
        "The Cartesia key is missing.".to_owned()
    } else if lower.contains("gemini") {
        "The Gemini key is missing.".to_owned()
    } else if lower.contains("google") {
        "The Google Cloud sign-in for transcription is missing.".to_owned()
    } else {
        "The key or sign-in for the transcription provider is missing.".to_owned()
    }
}

/// What a client is told where a clip could not be transcribed and no copy of it was kept.
/// `error` is often a fixed word that apps compare, so only whole sentences are added to.
pub(super) fn without_copy(mut body: serde_json::Value) -> serde_json::Value {
    for field in ["error", "detail"] {
        let sentence = body[field].as_str().filter(|said| said.ends_with('.'));
        let added = sentence.map(|said| {
            format!("{said} The computer couldn’t save the audio. Keep the original and retry.")
        });
        if let Some(added) = added {
            body[field] = json!(added);
        }
    }
    body["clip_retained"] = json!(false);
    body
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_without_a_copy_keeps_its_reason_and_its_fixed_words() {
        let unsaved = " The computer couldn’t save the audio. Keep the original and retry.";
        let (_, told) = failed_response(Some("HTTP 503 from the provider"));
        let body = without_copy(told.clone());
        assert_eq!(body["error"], told["error"]);
        assert_eq!(body["error_code"], "provider_unavailable");
        assert_eq!(
            body["detail"],
            told["detail"].as_str().unwrap().to_owned() + unsaved
        );
        assert_eq!(body["clip_retained"], false);

        let (_, told) = failed_response(Some("HTTP 401 from the provider"));
        let body = without_copy(told.clone());
        assert_eq!(
            body["error"],
            told["error"].as_str().unwrap().to_owned() + unsaved
        );

        let mut told = heard::language_set::refusal("one", &["en", "nb"], &[]);
        let body = without_copy(told.clone());
        told["clip_retained"] = json!(false);
        assert_eq!(body, told);
    }

    #[test]
    fn disabled_errors_preserve_503_and_surface_actionable_guidance() {
        let (status, body) = AttemptError::Disabled(DisabledReason::NoEnginesConfigured).told();
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["error"], heard::DISABLED);
        assert_eq!(body["error_code"], "transcription_unconfigured");
        assert!(
            body["hint"]
                .as_str()
                .unwrap()
                .contains("Settings, Speech and voice")
        );

        let (status, body) = AttemptError::Disabled(DisabledReason::LocalEngineUnavailable).told();
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["error"], heard::DISABLED);
        assert_eq!(body["error_code"], "local_transcription_disabled");
    }

    #[test]
    fn missing_api_key_and_ffmpeg_surface_structured_500_while_generic_stays_minimal() {
        let (status, body) =
            engine_failure(Failure::Failed, "deepgram API key is not configured").told();
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(body["error"], "transcription failed");
        assert_eq!(body["error_code"], "missing_api_key");
        assert!(body["detail"].as_str().unwrap().contains("Deepgram key"));

        let (status, body) = engine_failure(Failure::Failed, "ffmpeg is not installed").told();
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(body["error"], "transcription failed");
        assert_eq!(body["error_code"], "missing_ffmpeg");
        assert!(body["hint"].as_str().unwrap().contains("Install ffmpeg"));

        let (status, body) =
            engine_failure(Failure::Failed, "ElevenLabs HTTP 401: invalid_api_key").told();
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(
            body["error"],
            "The transcription provider did not accept the key."
        );
        assert_eq!(body["error_code"], "provider_auth_failed");
        assert!(!body.to_string().contains("invalid_api_key"));

        let (status, body) = engine_failure(
            Failure::Failed,
            "Gemini Transcribe HTTP 403: permission denied for secret-project-id",
        )
        .told();
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(
            body["error"],
            "The transcription provider denied access with this key."
        );
        assert_eq!(body["error_code"], "provider_auth_failed");
        assert!(!body.to_string().contains("secret-project-id"));

        // Generic internal failures keep minimal body without leaking worker stderr.
        let (status, body) = engine_failure(Failure::Failed, "test refusal").told();
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(body, json!({ "error": "transcription failed" }));
    }

    #[test]
    fn gemini_transcribe_http_402_returns_non_retryable_402_with_clean_message() {
        let raw = r#"Gemini Transcribe HTTP 402: {"error":{"code":402,"message":"Your prepayment credits are depleted","status":"FAILED_PRECONDITION"}}"#;
        let (status, body) = engine_failure(Failure::Failed, raw).told();
        assert_eq!(status, StatusCode::PAYMENT_REQUIRED);
        assert!(!status.is_server_error());
        assert_eq!(
            body["error"],
            "The transcription provider is out of credits. Top up, or choose another engine."
        );
        assert_eq!(body["error_code"], "provider_quota_exceeded");
        assert!(!body.to_string().contains("HTTP"));
        assert!(!body.to_string().contains("FAILED_PRECONDITION"));
    }

    #[test]
    fn an_account_without_credits_is_told_as_that_where_the_provider_answers_401() {
        let raw = r#"ElevenLabs HTTP 401: {"detail":{"status":"quota_exceeded","message":"This request exceeds your quota of 10000."}}"#;
        let error = engine_failure(Failure::Failed, raw);
        assert_eq!(error.problem(), "provider_quota_exceeded");
        let (status, body) = error.told();
        assert_eq!(status, StatusCode::PAYMENT_REQUIRED);
        assert_eq!(body["error_code"], "provider_quota_exceeded");
        assert!(!body.to_string().contains("10000"));
    }

    #[test]
    fn loading_and_busy_keep_exact_legacy_wire_bodies() {
        let (status, body) = deaf(Deaf::Loading, "faster-whisper:small.en").told();
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body, json!({ "error": "transcription model loading" }));

        let (status, body) = deaf(Deaf::Busy, "faster-whisper:small.en").told();
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(body, json!({ "error": "whisper busy" }));
    }
}
