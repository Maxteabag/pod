//! The goals that wait for another agent's answer to a request, where the request never reached
//! it or never ran: the wait is settled with that, not left to its deadline.

use clarp_kernel::requests::{self, NOT_DELIVERED};
use serde_json::{Value, json};

use crate::agent::GoalCaller;
use crate::edge::App;
use crate::request_tool::{act, plan_of};

/// The Host refused the request: the wait is settled truthfully, not left to its deadline.
/// Answers whether a goal was told.
pub(crate) async fn abandon_wait(
    app: &App,
    plan_id: &str,
    request_id: &str,
    why: &str,
    caller: GoalCaller,
) -> bool {
    let key = requests::dependency_key(request_id);
    for _ in 0..3 {
        let Some((owner, plan)) = plan_of(app, plan_id) else {
            return false;
        };
        let wake = &plan["goal"]["continuation"];
        if plan["status"] != "active"
            || wake["state"] != "waiting"
            || wake["dependency_key"] != key.as_str()
        {
            return false;
        }
        let evidence = format!("request {request_id} {NOT_DELIVERED}: {why}");
        let data = json!({ "key": key, "outcome": "failed", "evidence": evidence });
        if act(&owner, &plan, "dependency", data, caller.clone())
            .await
            .is_ok()
        {
            return true;
        }
    }
    false
}

/// The scheduler settles a peer wait only from the recipient's own terminal evidence.
pub(crate) async fn settle_failed_waits(app: &App) -> bool {
    let mut waits = false;
    let directory = app.fleet.directory();
    for requester in &directory.members {
        let view = requester.agent.view();
        for plan in view.books.goals.watched() {
            let Some(wake) = plan.goal.as_ref().map(|goal| &goal.continuation) else {
                continue;
            };
            let Some(request_id) = wake
                .get("dependency_key")
                .and_then(Value::as_str)
                .and_then(|key| key.strip_prefix("peer:"))
                .filter(|id| requests::is_request_id(id))
            else {
                continue;
            };
            if wake.get("state").and_then(Value::as_str) != Some("waiting") {
                continue;
            }
            waits = true;
            let message_id = format!("u-{}", requests::request_client_id(request_id));
            for recipient in &directory.members {
                if let Ok(Some(why)) = recipient
                    .agent
                    .unrun_request(&message_id, &requester.record.agent_id)
                    .await
                {
                    abandon_wait(app, &plan.plan_id, request_id, &why, GoalCaller::System).await;
                    break;
                }
            }
        }
    }
    waits
}
