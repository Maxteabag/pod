//! The scheduler's checks for peer requests that failed before their first launch.

use std::collections::HashMap;
use std::sync::{Arc, Weak};

use clarp_kernel::requests;
use serde_json::Value;

use super::abandon_wait;
use crate::agent::GoalCaller;
use crate::edge::App;
use crate::fleet::Member;

/// A negative answer stays true while the same agent sleeps at the same revision.
/// A launch refusal writes both a notice and a turn end. A roster replacement (including
/// a new conversation with reused revisions) invalidates the old member's answer.
#[derive(Default)]
struct Checked {
    negative: HashMap<String, (Weak<Member>, u64)>,
}

impl Checked {
    async fn failure(
        &mut self,
        member: &Arc<Member>,
        message: &str,
        requester: &str,
    ) -> Option<String> {
        let id = &member.record.agent_id;
        if let Some((prior, revision)) = self.negative.get(id)
            && prior.ptr_eq(&Arc::downgrade(member))
            && member.agent.is_dormant()
            && member.agent.view().status.head_revision == *revision
        {
            return None;
        }
        match member.agent.unrun_request(message, requester).await {
            Ok((None, revision)) => {
                self.negative
                    .insert(id.clone(), (Arc::downgrade(member), revision));
                None
            }
            Ok((Some(why), _)) => Some(why),
            Err(_) => {
                self.negative.remove(id);
                None
            }
        }
    }
}

/// Owned by the scheduler. Only waits from older Hosts, which recorded no recipient,
/// need a check of each agent. Drop their answers when the wait ends.
#[derive(Default)]
pub(crate) struct PeerWaits {
    by_request: HashMap<(String, String), Checked>,
}

/// The scheduler settles a peer wait only from the recipient's own terminal evidence.
pub(crate) async fn settle_failed_waits(app: &App, prior: &mut PeerWaits) -> bool {
    let mut waits = HashMap::new();
    let directory = app.fleet.directory();
    for requester in &directory.members {
        let view = requester.agent.view();
        for plan in view.books.goals.watched() {
            let Some(goal) = &plan.goal else {
                continue;
            };
            let wake = &goal.continuation;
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
            let owner = &requester.record.agent_id;
            let key = (owner.clone(), request_id.to_owned());
            let checked = prior.by_request.remove(&key).unwrap_or_default();
            let checked = waits.entry(key).or_insert(checked);
            checked
                .negative
                .retain(|_, (member, _)| member.strong_count() != 0);
            let message_id = format!("u-{}", requests::request_client_id(request_id));
            let recipients = match goal.peer_recipient() {
                Some(id) => directory
                    .member_by_id(id)
                    .map_or(&[][..], std::slice::from_ref),
                None => &directory.members,
            };
            for recipient in recipients {
                if let Some(why) = checked.failure(recipient, &message_id, owner).await {
                    abandon_wait(app, &plan.plan_id, request_id, &why, GoalCaller::System).await;
                    break;
                }
            }
        }
    }
    prior.by_request = waits;
    !prior.by_request.is_empty()
}
