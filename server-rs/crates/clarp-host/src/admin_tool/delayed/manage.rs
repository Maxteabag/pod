//! Personal turns see personal reminders in scope. An organization turn
//! can still manage just its own. Neither list includes a token or peer address.
use crate::bound_privacy::{Reader, may_read};

use super::{App, KIND, Pending, ToolAnswer, ToolCall};
use serde_json::{Value, json};

pub(crate) async fn control(
    app: &App,
    call: &ToolCall,
    owner_token: bool,
    cancel: Option<&str>,
) -> ToolAnswer {
    let token = call
        .env
        .get(crate::turn_identity::TURN_ENV)
        .map(String::as_str);
    let caller = match crate::turn_identity::presented(app, token).await {
        Ok(Some(caller)) => crate::bound_privacy::reader_of_agent(app, &caller.record),
        Ok(None) if owner_token => Reader::Owner,
        _ => return ToolAnswer::said(4, "A verified agent turn or owner is required"),
    };
    if let Some(key) = cancel {
        return remove(app, &caller, key).await;
    }
    match list(app, &caller, None).await {
        Ok(rows) => crate::admin_tool::shown(&rows),
        Err(why) => ToolAnswer::said(1, why),
    }
}

fn allowed(app: &App, by: &Reader, pending: &Pending) -> bool {
    if *by == Reader::Owner
        || pending
            .turn
            .as_ref()
            .is_some_and(|(id, _)| Some(id.as_str()) == by.agent_id())
    {
        return true;
    }
    if !crate::controls::personal(app, by) {
        return false;
    }
    let directory = app.fleet.directory();
    // The origin can be a sender named by the terminal. A recorded
    // agent ID must still refer to a readable personal agent.
    let visible = |id: &str| {
        directory
            .by_id(id)
            .is_some_and(|m| m.record.org_id.is_none() && may_read(by, &m.record))
    };
    pending.origin_id().is_none_or(visible) && pending.target.as_deref().is_none_or(visible)
}

pub(super) fn legacy_allowed(app: &App, by: &Reader, row: &Value) -> bool {
    if *by == Reader::Owner {
        return true;
    }
    let visible = |name: &str| {
        app.anyone(name)
            .is_none_or(|m| m.record.org_id.is_none() && may_read(by, &m.record))
    };
    crate::controls::personal(app, by)
        && row["from"].as_str().is_none_or(visible)
        && (row["remote"] == true || row["to"].as_str().is_none_or(visible))
}

pub(super) async fn remove(app: &App, caller: &Reader, key: &str) -> ToolAnswer {
    if crate::controls::personal(app, caller) && key.starts_with("clarp-prompt-") {
        return super::legacy::cancel(app, caller, key).await;
    }
    if !key
        .strip_prefix("clarp-admin-")
        .is_some_and(|suffix| suffix.len() == 32 && suffix.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return ToolAnswer::said(4, "Scheduled prompt not found");
    }
    // Recheck ownership inside the same gate used to claim a delivery.
    let sending = app.schedules.prompt_claim.lock().await;
    let stored = match app.fleet.kept(KIND, key.to_owned()).await {
        Ok(found) => found,
        Err(_) => return ToolAnswer::said(1, "Could not read scheduled prompts"),
    };
    let Some(pending) = stored
        .as_deref()
        .and_then(|bytes| serde_json::from_slice::<Pending>(bytes).ok())
        .filter(|p| allowed(app, caller, p))
    else {
        return ToolAnswer::said(4, "Scheduled prompt not found");
    };
    if sending.as_deref() == Some(key) {
        return ToolAnswer::said(4, "Delivery has begun. Cancellation was not confirmed.");
    }
    if app.fleet.keep(KIND, key.to_owned(), None).await.is_err() {
        return ToolAnswer::said(1, "Could not remove scheduled prompt");
    }
    drop(sending);
    crate::admin_tool::activity::item(
        app,
        caller,
        "prompt cancel",
        pending.origin_id().or(pending.target.as_deref()),
        Some(key),
    )
    .await;
    pending.changed(app);
    app.schedules.prompt_wake.notify_one();
    crate::admin_tool::shown(&json!({"removed":key}))
}

pub(super) async fn list(
    app: &App,
    caller: &Reader,
    profile: Option<&str>,
) -> Result<Value, &'static str> {
    let rows = match app.fleet.kept_all(KIND).await {
        Ok(rows) => rows,
        Err(_) => return Err("Could not read scheduled prompts"),
    };
    let mut prompts = Vec::new();
    let sending = app.schedules.prompt_claim.lock().await;
    for (key, bytes) in rows {
        let Ok(pending) = serde_json::from_slice::<Pending>(&bytes) else {
            continue;
        };
        if allowed(app, caller, &pending) {
            // Apply the profile filter to stable IDs on new records. A
            // deleted sender's words never follow a recycled session.
            let profile_id = pending.origin_id().or(pending.target.as_deref());
            if let Some(session) = profile
                && !profile_id.is_some_and(|id| {
                    crate::coordination::session_of(app, id).as_deref() == Some(session)
                })
            {
                continue;
            }
            let status = if pending.failure.is_some() {
                "failed"
            } else if sending.as_ref() == Some(&key) {
                "sending"
            } else {
                "pending"
            };
            let from = pending
                .origin_id()
                .and_then(|id| crate::coordination::session_of(app, id));
            prompts.push(json!({"id":key, "due_ms":pending.due_ms,
                "from":from,"sender_verified":pending.turn.is_some(),"origin":pending.options.get("--origin"),"legacy":false,"remote":pending.target.is_none(),"to":pending.recipient(), "preview":pending.preview(),
                "status":status, "reason":pending.failure.as_deref().or(pending.retry_reason.as_deref())}));
        }
    }
    drop(sending);
    let warning = if crate::controls::personal(app, caller) {
        super::legacy::append(app, caller, &mut prompts).await
    } else {
        None
    };
    if let Some(session) = profile {
        prompts.retain(|row| {
            row["legacy"] == false
                || row["from"].as_str().map_or_else(
                    || row["remote"] == false && row["to"] == session,
                    |sender| sender == session,
                )
        });
    }
    prompts.sort_by_key(|row| row["due_ms"].as_i64());
    Ok(json!({"prompts":prompts, "warning":warning}))
}
