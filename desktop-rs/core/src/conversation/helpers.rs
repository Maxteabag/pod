// i18n-screen: chat

use serde_json::{Value, json};

use crate::json::Object;
use crate::protocol::{Message, describe_subagent_cell};
use super::Role;

/// Both rows carry Host times and `later`'s is after `earlier`'s.
pub(super) fn written_after(later: &Message, earlier: &Message) -> bool {
    let ms = |m: &Message| crate::time_format::epoch_ms(&m.timestamp);
    matches!((ms(later), ms(earlier)), (Some(a), Some(b)) if a > b)
}

pub(super) fn changed_roles(previous: &Message, incoming: &Message) -> Vec<Role> {
    let mut roles = Vec::new();
    let mut check = |changed: bool, role: Role| {
        if changed {
            roles.push(role);
        }
    };
    check(previous.role != incoming.role, Role::Author);
    check(previous.display_text != incoming.display_text, Role::Body);
    check(previous.timestamp != incoming.timestamp, Role::Timestamp);
    check(previous.revision != incoming.revision, Role::Revision);
    check(previous.kind != incoming.kind, Role::Kind);
    check(previous.tool_name != incoming.tool_name, Role::ToolName);
    check(previous.origin != incoming.origin, Role::Origin);
    check(previous.sender_name != incoming.sender_name, Role::SenderName);
    check(previous.sender_agent_id != incoming.sender_agent_id, Role::SenderAgentId);
    check(previous.sender_session != incoming.sender_session, Role::SenderSession);
    check(previous.reply_to_agent_id != incoming.reply_to_agent_id, Role::ReplyToAgentId);
    check(previous.reply_to_name != incoming.reply_to_name, Role::ReplyToName);
    check(previous.reply_to_session != incoming.reply_to_session, Role::ReplyToSession);
    check(previous.delivery != incoming.delivery, Role::Delivery);
    check(previous.pending != incoming.pending, Role::Pending);
    check(previous.delivery_failed != incoming.delivery_failed
        || previous.delivery_error != incoming.delivery_error
        || previous.send_state != incoming.send_state, Role::DeliveryFailed);
    check(previous.activity != incoming.activity, Role::Activity);
    check(previous.tools != incoming.tools, Role::Tools);
    check(previous.display_cells != incoming.display_cells, Role::DisplayCells);
    check(previous.activity_status != incoming.activity_status, Role::ActivityStatus);
    check(previous.automated != incoming.automated, Role::Automated);
    check(previous.category != incoming.category, Role::Category);
    check(previous.tool_details_available != incoming.tool_details_available, Role::ToolDetailsAvailable);
    // A turn's anchor arrives again as conversation once the turn ends, and a
    // row cached before the app kept edits gains them at the same revision.
    check(previous.revision == incoming.revision
        && (previous.view != incoming.view || previous.session_rows != incoming.session_rows
            || previous.edited_at_ms != incoming.edited_at_ms || previous.edit_history != incoming.edit_history
            || previous.proactive != incoming.proactive), Role::Revision);
    check(previous.activity_count != incoming.activity_count, Role::ActivityCount);
    check(previous.timestamp != incoming.timestamp, Role::DayLabel);
    roles
}

/// The cached/wire shape of a row.
pub fn message_to_json(message: &Message) -> Value {
    let mut row = json!({
        "id": message.id, "role": message.role, "text": message.text,
        "timestamp": message.timestamp, "revision": message.revision, "kind": message.kind,
        "tool_name": message.tool_name, "origin": message.origin,
        "sender_name": message.sender_name, "sender_agent_id": message.sender_agent_id,
        "sender_session": message.sender_session, "reply_to_agent_id": message.reply_to_agent_id,
        "reply_to_name": message.reply_to_name, "reply_to_session": message.reply_to_session,
        "delivery": message.delivery, "trace_id": message.trace_id, "category": message.category,
        "automated": message.automated, "activity_count": message.activity_count, "failure_kind": message.failure_kind,
        "tool_details_available": message.tool_details_available,
        "delivery_failed": message.delivery_failed, "tools": message.tools,
        "display_cells": message.display_cells, "hidden_before": message.hidden_before,
        "view": message.view, "session_rows": message.session_rows,
    });
    if let Some(object) = row.as_object_mut() {
        object.extend(outcome_to_json(message));
    }
    row
}

/// How a row's turn or send ended, only what it has: a cached chat keeps why
/// a turn failed and why a message was not delivered, and a corrected reply
/// its earlier versions. The Host sends an old row again only when it changes.
pub(crate) fn outcome_to_json(message: &Message) -> Object {
    let mut outcome = Object::new();
    if !message.phase.is_empty() {
        outcome.insert("phase".into(), Value::from(message.phase.as_str()));
    }
    if let Some(turn) = &message.turn {
        outcome.insert("turn".into(), Value::Object(turn.clone()));
    }
    if !message.read_into.is_empty() {
        outcome.insert("read_into".into(), json!({"trace_id": message.read_into, "at": message.read_into_at}));
    }
    if let Some(error) = &message.turn_error {
        outcome.insert("error".into(), error.to_json());
    }
    if !message.delivery_error.is_empty() {
        outcome.insert("delivery_error".into(), Value::from(message.delivery_error.as_str()));
    }
    if message.delivery_failed && message.sent_for_agent {
        outcome.insert("sent_for_agent".into(), Value::Bool(true));
    }
    if !message.proactive.is_empty() {
        outcome.insert("proactive".into(), Value::from(message.proactive.as_str()));
    }
    crate::message_edit::write(message, &mut outcome);
    outcome
}

/// Display cells as the transcript sees them: sub-agent cells gain a derived
/// `_subagent` summary on the way out, so caches keep the Host's shape.
pub fn presented_display_cells(message: &Message) -> Vec<Value> {
    message
        .display_cells
        .iter()
        .map(|cell| {
            let Some(object) = cell.as_object() else { return cell.clone() };
            let summary = describe_subagent_cell(object);
            if summary.is_empty() {
                return cell.clone();
            }
            let mut object = object.clone();
            object.insert("_subagent".into(), Value::Object(summary));
            Value::Object(object)
        })
        .collect()
}

