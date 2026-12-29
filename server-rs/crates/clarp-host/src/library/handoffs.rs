//! The chat card of a live browser an agent hands to its user ([`crate::browser_handoff`]).

use clarp_kernel::artifacts::browser_handoffs;
use serde_json::Value;

use super::{Done, New, Refused, Want, ask_agent};
use crate::edge::{ApiError, App};
use crate::fleet::Member;

/// The card of a live browser an agent hands to its user, under the id its desk gave it.
pub(crate) async fn publish_handoff(
    app: &App,
    member: &Member,
    artifact_id: &str,
    payload: Value,
    turn: Option<&str>,
) -> Result<(), ApiError> {
    let trace = crate::turn_identity::publishing_trace(app, turn, &member.record.agent_id).await?;
    let new = New {
        kind: browser_handoffs::KIND.to_owned(),
        status: "active".to_owned(),
        title: payload["title"].as_str().unwrap_or_default().to_owned(),
        summary: payload["reason"].as_str().unwrap_or_default().to_owned(),
        artifact_id: artifact_id.to_owned(),
        payload: Some(payload),
        source_trace_id: trace,
        ..New::default()
    };
    let want = Want::Create {
        new,
        taken_elsewhere: false,
        live_elsewhere: false,
    };
    ask_agent(member, want).await.map(|_| ())
}

/// Ends that card and tells its agent, once.
pub(crate) async fn end_handoff(
    member: &Member,
    artifact_id: &str,
    handoff_id: &str,
    end: browser_handoffs::End,
) -> Result<Result<Done, Refused>, crate::agent::Unavailable> {
    let want = Want::EndHandoff {
        artifact_id: artifact_id.to_owned(),
        handoff_id: handoff_id.to_owned(),
        end,
    };
    member.agent.artifact(want).await
}
