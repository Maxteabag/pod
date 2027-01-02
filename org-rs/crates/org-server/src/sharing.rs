//! Consent and validation shared by the Org CLI and HTTP endpoints.
mod desk;
mod draft;
mod gate;
mod proposals;
mod subscriptions;

use axum::extract::{FromRequest, Request};
use axum::http::header;
use axum::{Json, Router};
use org_core::{settings, ApiError, AppState, OrgPolicy, Principal};
use rusqlite::Connection;
use serde::de::DeserializeOwned;

pub use draft::{Draft, MAX_CONTENT};
pub use gate::{is_clean, not_clean, redact_text};

pub(crate) fn router() -> Router<AppState> {
    Router::new()
        .merge(desk::router())
        .merge(proposals::router())
        .merge(subscriptions::router())
        .layer(axum::middleware::map_response(
            |mut response: axum::response::Response| async move {
                response.headers_mut().insert(
                    header::CACHE_CONTROL,
                    header::HeaderValue::from_static("no-store"),
                );
                response
            },
        ))
}

// Deserialization failures can quote attacker-controlled keys and values.
// Return the same safe error even if the client supplied a whole transcript.
struct Input<T>(T);

impl<T: DeserializeOwned> FromRequest<AppState> for Input<T> {
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &AppState) -> Result<Self, Self::Rejection> {
        Json::<T>::from_request(req, state)
            .await
            .map(|Json(value)| Self(value))
            .map_err(|err| ApiError::new(err.status(), "invalid_request", "invalid JSON request"))
    }
}

fn member(p: Principal) -> Result<Principal, ApiError> {
    if p.is_runner || p.is_external_guest() {
        return Err(ApiError::forbidden(
            "forbidden",
            "organization member required",
        ));
    }
    Ok(p)
}

/// The scanner found something in these texts. It stays there if their author wants that.
fn author_keeps(conn: &Connection, author: &Principal, texts: &[&str]) -> Result<(), ApiError> {
    if !settings::shares_as_it_is(conn, &author.user_id)? {
        return Err(not_clean());
    }
    left_to_author(conn, texts)
}

/// Whoever decides about a text has to see all of it, and contact details are the organization's
/// to leave to its members. Neither is for its author to decide.
fn left_to_author(conn: &Connection, texts: &[&str]) -> Result<(), ApiError> {
    let refused = |why: &str| Err(ApiError::bad_request("redaction_required", why));
    let policy = OrgPolicy::stored(conn)?;
    let strict = policy.contact_details() != OrgPolicy::OWNER_DECIDES;
    for text in texts {
        if org_agents::has_hidden_characters(text) {
            return refused("remove the characters that nobody can see");
        }
        if strict && org_agents::has_contact_details(text) {
            return refused(
                "this organization takes email addresses and phone numbers out of what is shared",
            );
        }
    }
    Ok(())
}

pub fn valid_slug(name: &str) -> bool {
    name.len() <= 64
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && !name.ends_with('-')
        && !name.contains("--")
        && name
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

fn check_scope(scope: &str) -> Result<(), ApiError> {
    if matches!(scope, "org" | "personal") || scope.strip_prefix("group:").is_some_and(valid_slug) {
        Ok(())
    } else {
        Err(ApiError::bad_request(
            "invalid_scope",
            "expected personal, org or group:<slug>",
        ))
    }
}

fn belongs_to(p: &Principal, scope: &str) -> bool {
    scope == "org"
        || scope
            .strip_prefix("group:")
            .is_some_and(|slug| p.is_member_of(slug))
}
