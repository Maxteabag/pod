pub mod activity;
mod artifact_types;
pub mod artifacts;
pub mod attention;
pub mod audit;
pub mod auth;
mod by_agent;
mod connectors;
mod events;
mod gateway;
mod idp_groups;
mod live;
pub mod managed_hosts;
pub mod media;
mod members;
pub mod oidc;
mod operator_target;
mod pieces;
pub mod policy;
mod pull;
pub mod push;
pub mod routing;
pub mod scim;
pub mod sharing;
pub mod standing;
mod subscriptions;
mod usage;

use axum::extract::State;
use axum::middleware::from_fn_with_state;
use axum::routing::get;
use axum::{Json, Router};
use org_core::AppState;
use serde_json::{json, Value};

pub fn build_app(state: AppState) -> Router {
    try_build_app(state).expect("initialize Org routes")
}

pub fn try_build_app(state: AppState) -> Result<Router, org_core::ApiError> {
    activity::initialize(&state)?;
    Ok(Router::new()
        .route("/healthz", get(healthz))
        .merge(auth::router())
        .merge(connectors::router())
        .merge(oidc::router())
        .merge(scim::router())
        .merge(routing::router())
        .merge(managed_hosts::router())
        .merge(activity::router())
        .merge(policy::router())
        .merge(sharing::router())
        .merge(usage::router())
        .merge(gateway::router())
        .merge(artifacts::router())
        .merge(media::router())
        .merge(events::router())
        .merge(subscriptions::router())
        .merge(pull::router())
        .merge(artifact_types::router())
        .merge(audit::router())
        .merge(attention::router())
        .merge(live::router())
        .merge(org_mcp::router())
        .merge(org_rooms::router())
        .merge(org_calls::router())
        .merge(org_agents::router())
        .layer(from_fn_with_state(state.clone(), by_agent::ask))
        .with_state(state))
}

async fn healthz(State(state): State<AppState>) -> Json<Value> {
    let mut health = json!({
        "ok": true,
        "org_id": state.org_id,
        "org_name": state.org_name,
        "public_key": state.signing_key.public_key_b64(),
        "version": "1",
    });
    // An app asks here before anybody is signed in, and shows the text above the button that joins.
    let told = state
        .db
        .with_conn(|conn| org_calls::at_the_door(conn, &state));
    if let Ok(Some(terms)) = told {
        health["transcription"] =
            json!({"text_version": terms.text_version, "locality": terms.locality.as_str()});
    }
    Json(health)
}
