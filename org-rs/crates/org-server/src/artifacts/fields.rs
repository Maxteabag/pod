//! What somebody may say an artifact is.
use axum::extract::{FromRequest, Request};
use axum::http::StatusCode;
use axum::Json;
use org_core::artifacts::TRANSCRIPT;
use org_core::people::{agent_name, is_hidden};
use org_core::{ApiError, Principal};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use serde_json::Value;

const KIND_CHARS: usize = 64;
const LABEL_CHARS: usize = 40;
/// The largest payload, in bytes of JSON.
const MAX_PAYLOAD_BYTES: usize = 1024 * 1024;
/// The most that a list says of an artifact beside its payload, in bytes.
const MAX_SAID_BYTES: usize = 1024 * 1024;

/// The body of a request. What is not JSON of the right form is refused as everything else is.
pub(crate) struct Body<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for Body<T> {
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, ApiError> {
        match Json::from_request(request, state).await {
            Ok(Json(body)) => Ok(Self(body)),
            Err(refused) => {
                let code = match refused.status() {
                    StatusCode::PAYLOAD_TOO_LARGE => "payload_too_large",
                    _ => "invalid_json",
                };
                Err(ApiError::new(refused.status(), code, refused.body_text()))
            }
        }
    }
}

/// Tells `null` from a field that is not there.
pub(super) fn present<'de, T, D>(deserializer: D) -> Result<Option<T>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    T::deserialize(deserializer).map(Some)
}

pub(super) fn invalid_kind(message: &str) -> ApiError {
    ApiError::bad_request("invalid_artifact_kind", message)
}

pub(super) fn kind(given: Option<String>) -> Result<Option<String>, ApiError> {
    let Some(kind) = given.map(|kind| kind.trim().to_string()) else {
        return Ok(None);
    };
    let fits = (1..=KIND_CHARS).contains(&kind.chars().count());
    if !fits || kind.contains(is_hidden) || kind == TRANSCRIPT {
        return Err(invalid_kind(
            "artifact_kind has 1 to 64 characters, and call_transcript is for the server alone",
        ));
    }
    Ok(Some(kind))
}

/// What its writer calls this version. An empty one is none.
pub(super) fn label(given: Option<String>) -> Result<Option<String>, ApiError> {
    let label = given.map(|label| label.trim().to_string());
    let label = label.filter(|label| !label.is_empty());
    let fits = |label: &String| label.chars().count() <= LABEL_CHARS && !label.contains(is_hidden);
    if !label.as_ref().is_none_or(fits) {
        return Err(ApiError::bad_request(
            "invalid_version_label",
            "a version_label has at most 40 visible characters",
        ));
    }
    Ok(label)
}

/// The agent that wrote it, by what its Host says, or else the headers of the request.
/// `by_source` is what a Host from before says of an artifact that it makes: a name that nobody
/// looked at, so it only counts if it is one.
pub(super) fn agent(
    who: &Principal,
    given: Option<String>,
    by_source: Option<&str>,
) -> Result<Option<String>, ApiError> {
    match given {
        Some(_) if who.is_person() => Err(ApiError::bad_request(
            "agent_name_not_allowed",
            "a person writes as themselves; only a Host says which of its agents wrote something",
        )),
        Some(name) => agent_name(&name).map(Some),
        None if who.by.is_some() => Ok(who.by.as_ref().map(|by| by.name.clone())),
        None if who.is_person() => Ok(None),
        None => Ok(by_source.and_then(|name| agent_name(name).ok())),
    }
}

/// Everything that its maker holds of it and the server does not read. `null` is none.
pub(super) fn payload(given: Option<Value>) -> Result<Value, ApiError> {
    let payload = given.unwrap_or(Value::Null);
    if !payload.is_object() && !payload.is_null() {
        return Err(ApiError::bad_request(
            "invalid_payload",
            "a payload is a JSON object, or null",
        ));
    }
    if !fits(&payload) {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "payload_too_large",
            format!("a payload has at most {MAX_PAYLOAD_BYTES} bytes as JSON"),
        ));
    }
    Ok(payload)
}

/// Whether a list is to leave out the payloads, for all that they may hold.
pub(crate) fn is_lean(payload: Option<&str>) -> Result<bool, ApiError> {
    match payload.unwrap_or_default() {
        "" => Ok(false),
        "none" => Ok(true),
        _ => Err(ApiError::bad_request(
            "invalid_payload",
            "payload is none, or left out",
        )),
    }
}

/// Title, summary, content type and agent are in every list, and so cannot be as long as a text.
pub(super) fn check_said(said: [&str; 4]) -> Result<(), ApiError> {
    if said.map(str::len).iter().sum::<usize>() > MAX_SAID_BYTES {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "payload_too_large",
            format!("title and summary have at most {MAX_SAID_BYTES} bytes together"),
        ));
    }
    Ok(())
}

/// Whether a payload is not too large. Two that are not can be, put together.
pub(super) fn fits(payload: &Value) -> bool {
    payload.to_string().len() <= MAX_PAYLOAD_BYTES
}

/// A payload as it is stored.
pub(super) fn stored(payload: &Value) -> Option<String> {
    (!payload.is_null()).then(|| payload.to_string())
}
