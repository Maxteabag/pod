//! The goals that wait for another agent's answer to a request, where the request never reached
//! it or never ran: the wait is settled with that, not left to its deadline.

use std::collections::HashMap;
use std::sync::{Arc, Weak};

use clarp_kernel::requests::{self, NOT_DELIVERED};
use serde_json::{Value, json};

use crate::agent::GoalCaller;
use crate::bound_privacy::{Reader, may_prompt, may_read};
use crate::edge::App;
use crate::fleet::{AgentRecord, Member};
use crate::request_tool::{act, plan_of};

/// Whether a goal with this wake takes the result it waits for: it waits, or the user paused or
/// blocked it meanwhile and the result is held for the resume.
pub(crate) fn takes_result(wake: &Value) -> bool {
    let truthy = |value: &Value| !(value.is_null() || value == &json!({}) || value == &json!(""));
    match wake["state"].as_str() {
        Some("waiting") => true,
        Some("paused" | "blocked") => {
            wake.get("paused_dependency_due_at").is_some() && !truthy(&wake["dependency_result"])
        }
        _ => false,
    }
}

/// Why a message never ran, as far as the agent that sent it may hear it: the reason where it
/// may read the agent the message was for, what kind it was where it may only write to it, and
/// nothing where it may do neither.
fn reason_for_reader<'a>(
    sender: &Reader,
    recipient: &AgentRecord,
    why: &'a str,
) -> Option<&'a str> {
    if may_read(sender, recipient) {
        Some(why)
    } else if may_prompt(sender, recipient) {
        Some(requests::unrun_kind(why))
    } else {
        None
    }
}

#[cfg(test)]
fn reason_between<'a>(
    sender: &AgentRecord,
    recipient: &AgentRecord,
    why: &'a str,
) -> Option<&'a str> {
    reason_for_reader(&Reader::agent(sender), recipient, why)
}

/// The same between two agents by their ids, as they are now: either may have been bound, or
/// have come to work for an organization, while the message waited.
pub(crate) fn reason_for<'a>(
    app: &App,
    sender: &str,
    recipient: &str,
    why: &'a str,
) -> Option<&'a str> {
    let directory = app.fleet.directory();
    let (sender, recipient) = (directory.by_id(sender)?, directory.by_id(recipient)?);
    let reader = crate::bound_privacy::reader_of_agent(app, &sender.record);
    reason_for_reader(&reader, &recipient.record, why)
}

/// The Host refused the request, or it never ran: the wait is settled truthfully, not left to
/// its deadline. Answers whether a goal was told.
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
        if wake["dependency_key"] != key.as_str() || !takes_result(wake) {
            return false;
        }
        let evidence = format!("request {request_id} {NOT_DELIVERED}: {why}");
        let data = json!({ "key": key, "outcome": "failed", "evidence": evidence });
        if act(&owner, &plan, "dependency", data, caller.clone(), None)
            .await
            .is_ok()
        {
            return true;
        }
    }
    false
}

/// The requester's goal that waits for this request is told that it never ran. Answers whether
/// it was told, by this or by the scheduler's look ([`settle_failed_waits`]).
pub(crate) async fn settle_unrun(
    app: &App,
    requester: &Member,
    request_id: &str,
    why: &str,
) -> bool {
    let key = requests::dependency_key(request_id);
    let named = || {
        let view = requester.agent.view();
        view.books.goals.naming_dependency(&key, app.clock.now_ms())
    };
    let Some(plan) = named() else {
        return false;
    };
    let plan_id = plan["plan_id"].as_str().unwrap_or_default();
    if abandon_wait(app, plan_id, request_id, why, GoalCaller::System).await {
        return true;
    }
    named().is_some_and(|plan| {
        let result = &plan["goal"]["continuation"]["dependency_result"];
        result["key"] == key.as_str() && result["outcome"] == "failed"
    })
}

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
                    let asked = &recipient.record.agent_id;
                    let why = reason_for(app, owner, asked, &why).unwrap_or(requests::NEVER_RAN);
                    abandon_wait(app, &plan.plan_id, request_id, why, GoalCaller::System).await;
                    break;
                }
            }
        }
    }
    prior.by_request = waits;
    !prior.by_request.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(name: &str) -> AgentRecord {
        AgentRecord {
            agent_id: format!("id-{name}"),
            session: name.to_string(),
            persona: name.to_uppercase(),
            backend: "codex".to_string(),
            ..AgentRecord::default()
        }
    }

    #[test]
    fn the_reason_goes_as_far_as_the_sender_may_read_the_recipient() {
        let why = "This agent's folder /work/a-name no longer exists. Recreate it";
        let sender = record("sender");
        let mut recipient = record("recipient");
        assert_eq!(reason_between(&sender, &recipient, why), Some(why));

        recipient.codex_home = "/homes/recipient".to_string();
        recipient.codex_provider = "its-own".to_string();
        let kind = Some("its folder no longer exists");
        assert_eq!(reason_between(&sender, &recipient, why), kind);
        recipient.readers.push(sender.agent_id.clone());
        assert_eq!(reason_between(&sender, &recipient, why), Some(why));

        // Between an organization's agent and another's, or the owner's own: not even the kind.
        let mut member = record("member");
        member.org_id = Some("one".to_string());
        let mut other = record("other");
        other.org_id = Some("two".to_string());
        assert_eq!(reason_between(&member, &sender, why), None);
        assert_eq!(reason_between(&sender, &member, why), None);
        assert_eq!(reason_between(&member, &other, why), None);
        other.org_id = member.org_id.clone();
        assert_eq!(reason_between(&member, &other, why), Some(why));
    }
}
