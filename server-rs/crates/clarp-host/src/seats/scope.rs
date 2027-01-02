//! Read-scope filtering for `GET /hotseat/desk` work entries.

use std::sync::Arc;

use serde_json::Value;

use crate::bound_privacy::Reader;
use crate::edge::{App, Principal};
use crate::fleet::Member;

/// Resolves the effective reader for `GET /hotseat/desk`.
/// Direct owner requests (local administrator or confirmed user-paired full device, when not
/// driven by an agent) stay `Reader::Owner`. App-controlled and unconfirmed-device requests
/// narrow to the driving agent or `Reader::Unknown`.
pub(crate) fn desk_reader(app: &App, principal: &Principal, reader: &Reader) -> Reader {
    if *reader != Reader::Owner {
        return reader.clone();
    }
    if let Some(driver) = crate::client_control::driving_reader(app) {
        return driver;
    }
    if !principal.owner_connection(app) {
        return Reader::Unknown;
    }
    Reader::Owner
}

/// Filters `stopped_work` and `recent_work` on a served desk response to match `reader`'s
/// read scope. Direct owner callers receive the full desk unchanged.
pub(crate) async fn filter_desk(app: &App, reader: &Reader, desk: &mut Value) {
    if *reader == Reader::Owner {
        return;
    }
    let directory = app.fleet.directory();
    // On a Host with organization agents, an unattributed reader cannot be distinguished from
    // an organization's agent: omit all work entries rather than guess a side.
    if *reader == Reader::Unknown && !crate::bound_privacy::local_script(app) {
        clear_work_rows(desk);
        return;
    }
    if let Some(stopped) = desk.get_mut("stopped_work").and_then(Value::as_array_mut) {
        stopped.retain(|row| {
            row["kind"].as_str() == Some("clarp")
                && row["id"]
                    .as_str()
                    .map(clarp_kernel::python::strip)
                    .filter(|id| !id.is_empty())
                    .and_then(|id| directory.anyone(id))
                    .is_some_and(|member| {
                        member.record.deleted_at_ms.is_none()
                            && crate::bound_privacy::may_read(reader, &member.record)
                    })
        });
    }
    let has_recent = desk
        .get("recent_work")
        .and_then(Value::as_array)
        .is_some_and(|rows| !rows.is_empty());
    if !has_recent {
        return;
    }
    let mut readable = Vec::new();
    let mut unreadable = Vec::new();
    for member in directory.members.iter().chain(&directory.janitors) {
        if member.record.deleted_at_ms.is_none()
            && crate::bound_privacy::may_read(reader, &member.record)
        {
            readable.push(member.clone());
        } else {
            unreadable.push(member.clone());
        }
    }
    unreadable.extend(directory.hidden.iter().cloned());
    let app_for_lookup = app.clone();
    let allowed = tokio::task::spawn_blocking(move || {
        let collect = |agents: &[Arc<Member>]| {
            let mut ids = crate::session_history::native_sessions(&app_for_lookup, agents);
            for member in agents {
                ids.insert(member.record.session.clone());
                ids.insert(member.record.agent_id.clone());
            }
            ids.remove("");
            ids
        };
        let mut allowed = collect(&readable);
        if !allowed.is_empty() {
            for blocked in collect(&unreadable) {
                allowed.remove(&blocked);
            }
        }
        allowed
    })
    .await
    .unwrap_or_default();
    if let Some(recent) = desk.get_mut("recent_work").and_then(Value::as_array_mut) {
        recent.retain(|row| {
            row["id"]
                .as_str()
                .map(clarp_kernel::python::strip)
                .filter(|id| !id.is_empty())
                .is_some_and(|id| allowed.contains(id))
        });
    }
}

fn clear_work_rows(desk: &mut Value) {
    if let Some(stopped) = desk.get_mut("stopped_work").and_then(Value::as_array_mut) {
        stopped.clear();
    }
    if let Some(recent) = desk.get_mut("recent_work").and_then(Value::as_array_mut) {
        recent.clear();
    }
}
