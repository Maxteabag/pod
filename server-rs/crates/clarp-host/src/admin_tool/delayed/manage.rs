//! The owner can inspect every pending delivery. A turn sees its own timers
//! only. A preview identifies the message without exposing a caller token or peer address.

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
        Ok(Some(caller)) => Some(caller.record.agent_id.clone()),
        Ok(None) if owner_token => None,
        _ => return ToolAnswer::said(4, "A verified agent turn or owner is required"),
    };
    if let Some(key) = cancel {
        return remove(app, caller.as_deref(), key).await;
    }
    match list(app, caller.as_deref(), None).await {
        Ok(rows) => crate::admin_tool::shown(&rows),
        Err(why) => ToolAnswer::said(1, why),
    }
}

fn allowed(caller: Option<&str>, pending: &Pending) -> bool {
    caller.is_none_or(|id| pending.turn.as_ref().is_some_and(|(own, _)| own == id))
}

pub(super) async fn remove(app: &App, caller: Option<&str>, key: &str) -> ToolAnswer {
    if caller.is_none() && key.starts_with("clarp-prompt-") {
        return super::legacy::cancel(app, key).await;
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
        .filter(|p| allowed(caller, p))
    else {
        return ToolAnswer::said(4, "Scheduled prompt not found");
    };
    if sending.as_deref() == Some(key) {
        return ToolAnswer::said(4, "Delivery has begun. Cancellation was not confirmed.");
    }
    if app.fleet.keep(KIND, key.to_owned(), None).await.is_err() {
        return ToolAnswer::said(1, "Could not remove scheduled prompt");
    }
    pending.changed(app);
    app.schedules.prompt_wake.notify_one();
    crate::admin_tool::shown(&json!({"removed":key}))
}

pub(super) async fn list(
    app: &App,
    caller: Option<&str>,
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
        if allowed(caller, &pending) {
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
                "from":from,"origin":pending.options.get("--origin"),"legacy":false,"remote":pending.target.is_none(),"to":pending.recipient(), "preview":pending.preview(),
                "status":status, "reason":pending.failure.as_deref().or(pending.retry_reason.as_deref())}));
        }
    }
    drop(sending);
    let warning = if caller.is_none() {
        super::legacy::append(&mut prompts).await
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
