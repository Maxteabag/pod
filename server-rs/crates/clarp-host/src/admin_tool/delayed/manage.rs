//! The owner can inspect every pending delivery. A turn sees its own timers
//! only. A preview identifies the message without exposing a caller token or peer address.

use super::{App, KIND, Pending, ToolAnswer, ToolCall};
use serde_json::json;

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
    let allowed = |p: &Pending| {
        caller
            .as_ref()
            .is_none_or(|id| p.turn.as_ref().is_some_and(|(own, _)| own == id))
    };
    if let Some(key) = cancel {
        if caller.is_none() && key.starts_with("clarp-prompt-") {
            return super::legacy::cancel(app, key).await;
        }
        if !key.strip_prefix("clarp-admin-").is_some_and(|suffix| {
            suffix.len() == 32 && suffix.bytes().all(|b| b.is_ascii_hexdigit())
        }) {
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
            .filter(allowed)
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
        return crate::admin_tool::shown(&json!({"removed":key}));
    }
    let rows = match app.fleet.kept_all(KIND).await {
        Ok(rows) => rows,
        Err(_) => return ToolAnswer::said(1, "Could not read scheduled prompts"),
    };
    let mut prompts = Vec::new();
    let sending = app.schedules.prompt_claim.lock().await;
    for (key, bytes) in rows {
        let Ok(pending) = serde_json::from_slice::<Pending>(&bytes) else {
            continue;
        };
        if allowed(&pending) {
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
                "from":from,"legacy":false,"remote":pending.target.is_none(),"to":pending.recipient(), "preview":pending.preview(),
                "status":status, "reason":pending.failure}));
        }
    }
    drop(sending);
    let warning = if caller.is_none() {
        super::legacy::append(&mut prompts).await
    } else {
        None
    };
    prompts.sort_by_key(|row| row["due_ms"].as_i64());
    crate::admin_tool::shown(&json!({"prompts":prompts, "warning":warning}))
}
