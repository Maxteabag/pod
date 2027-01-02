//! The rooms of an organization: group rooms, and direct messages between two people. Who may
//! enter one is decided in `org_core::rooms`, for every route in here.
mod dms;
mod events;
mod files;
mod mentions;
mod messages;
mod news;
mod prefs;
mod reading;
mod rooms;
mod search;
mod seats;

pub use dms::{is_shown, tell_of_copy, tell_of_new_device, telling_of_agents, wants_news};
pub use events::artifact_changed;
pub use messages::{last_said, RoomMessage};
pub use news::{news, Meant, News};
pub use rooms::{all, listed};

use axum::extract::{Path, State};
use axum::routing::get;
use axum::{Json, Router};
use org_core::people::BIO_CHARS;
use org_core::{devices, ApiError, AppState};
use serde_json::{json, Value};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/peers/{id}/card", get(get_peer_card))
        .merge(rooms::router())
        .merge(messages::router())
        .merge(events::router())
        .merge(dms::router())
        .merge(prefs::router())
        .merge(reading::router())
        .merge(seats::router())
        .merge(search::router())
}

async fn get_peer_card(
    State(state): State<AppState>,
    Path(peer_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    if peer_id != "self" && peer_id != "local" && peer_id != state.org_id {
        return Err(ApiError::not_found("peer_not_found", "peer card not found"));
    }

    let mut capabilities = vec![
        "rooms",
        "sse",
        "open_room_protocol_v1",
        "mcp_gateway",
        "artifacts",
        "artifact_revisions",
        "artifact_refs",
        "artifact_copies",
        "client_artifact_id",
        "media",
        "media_uploads",
        "org_events",
        "event_subscriptions",
        "pull",
        "signed_bundles",
        "member_profiles",
        "member_hosts",
        "attention",
        "stolen_devices",
        "direct_messages",
        "agent_working",
        "room_max_hops",
        "room_scope",
        "room_tags",
        "room_notify",
        "seat_requests",
        "seat_moves",
        "acts_by_agent",
        "admin_by_agent",
        "self_by_agent",
        "device_asks",
        "call_recordings",
    ];
    // What the owner of the organization may have closed.
    if state.db.with_conn(devices::are_let_in_by_members)? {
        capabilities.push("device_codes");
    }
    // What the operator has to set up first.
    if let Some(way) = &state.push {
        capabilities.extend(["org_push", "sealed_push"]);
        if !way.by_token() {
            capabilities.push("android_push");
        }
    }
    if let Some(calls) = &state.calls {
        capabilities.push("calls");
        if calls.recorder.is_some() {
            capabilities.push("call_transcripts");
        }
    }
    Ok(Json(json!({
        "org_id": state.org_id,
        "org_name": state.org_name,
        "peer_id": peer_id,
        "public_key": state.signing_key.public_key_b64(),
        "protocol_version": "1",
        "capabilities": capabilities,
        "limits": {"media_bytes": state.max_file_bytes, "bio_chars": BIO_CHARS},
    })))
}

#[cfg(test)]
mod tests;
