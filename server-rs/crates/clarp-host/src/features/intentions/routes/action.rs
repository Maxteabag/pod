//! Triage by the user, or by an agent in its own name. Never report a follow-up as active on a
//! refused send.
use super::*;
use crate::controls;
use crate::own_device;
use axum::Extension;
use clarp_intentions::quick_chat::UNROUTED;
use clarp_kernel::control::USER;

#[derive(Deserialize)]
struct Request {
    action: String,
    target_session: Option<String>,
    note: Option<String>,
}

fn follow_up(item: &IntentionView, reask: bool, by_user: bool, note: &str) -> String {
    let prefix = match (reask, by_user) {
        (true, true) => "[From Q&A] Following up on my unanswered question",
        (true, false) => "[From Q&A] Following up on the user's unanswered question",
        (false, _) => "[From Intentions] Please continue and give a status update on",
    };
    let title = item.title.trim();
    let mut text = format!("{prefix}: \"{}\"", clip_chars(title, 400));
    if let Some(prompt) = item.prompt_entries.first().map(|p| p.text.trim())
        && !prompt.is_empty()
        && prompt != title
    {
        text.push_str("\n\nOriginal prompt: ");
        text.push_str(&clip_chars(prompt, 1200));
    }
    if !note.is_empty() {
        text.push_str("\n\n");
        text.push_str(note);
    }
    text
}

pub(super) async fn act<P: IntentionsPort>(
    State(port): State<P>,
    AxumPath(id): AxumPath<String>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let item = load_item(&port, id.trim()).await?;
    let owner = item.owner_session.trim().to_owned();
    let device = principal.device_id().map(str::to_owned);
    let actor = port.actor(principal, headers.clone(), owner).await?;
    let by_user = actor == USER;
    let request: Request = serde_json::from_slice(&body)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid JSON: {e}")))?;
    let note = request.note.as_deref().unwrap_or_default().trim();
    let said = |did: &str| {
        if note.is_empty() {
            format!("{did} by {actor}")
        } else {
            note.to_owned()
        }
    };
    let mut patch = UpsertIntentionRequest {
        actor: Some(actor.clone()),
        ..Default::default()
    };
    let mut result = json!({"ok":true});
    let (status, history) = match request.action.as_str() {
        "done" => {
            patch.force_without_evidence = Some(true);
            ("done", said("Marked done"))
        }
        "dismiss" => ("closed", said("Dismissed")),
        "resume" | "reask" => {
            let target = request
                .target_session
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(item.owner_session.trim());
            if target.is_empty() {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "Select an agent to route this item to",
                ));
            }
            let reask = request.action == "reask";
            let turn = crate::edge::turn_of(&headers)
                .filter(|_| !by_user)
                .map(str::to_owned);
            let text = follow_up(&item, reask, by_user, note);
            let sent = port.dispatch_follow_up(target.into(), text, turn, device);
            let (session, name) = sent.await?;
            result["dispatched_session"] = json!(session);
            patch.owner_session = Some(session);
            patch.owner_name = Some(name);
            if item.source_kind == UNROUTED && item.owner_session.is_empty() {
                patch.summary = Some(String::new());
            }
            (
                "active",
                if reask {
                    "Re-asked from Q&A"
                } else {
                    "Resumed from Intentions"
                }
                .to_owned(),
            )
        }
        _ => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "unknown intention action",
            ));
        }
    };
    patch.status = Some(status.into());
    patch.note = Some(history);
    // Dispatch and the intentions store cannot commit atomically. Tell the caller
    // about accepted turns even on a later disk error so it won't send twice.
    let updated = async {
        port.save_action(item.id.clone(), patch).await?;
        load_item(&port, &item.id).await
    }
    .await
    .map_err(|error| {
        let Some(session) = result["dispatched_session"].as_str() else {
            return error;
        };
        let message = format!(
            "Follow-up sent to {session}, but could not confirm the intention update: {}",
            error.message()
        );
        ApiError::custom(
            error.status(),
            &message,
            json!({"error":message,"dispatched_session":session}),
        )
    })?;
    result["intention"] = json!(updated);
    Ok(Json(result))
}

async fn load_item<P: IntentionsPort>(port: &P, id: &str) -> Result<IntentionView, ApiError> {
    if !valid_id(id) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid intention id",
        ));
    }
    port.find_intention(id.into())
        .await?
        .filter(|i| i.source == "tracked")
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "intention not found"))
}

/// The user, or an agent that may read the agent whose item it is.
pub(super) async fn actor(
    app: &App,
    principal: &Principal,
    headers: &HeaderMap,
    owner: &str,
) -> Result<String, ApiError> {
    let refusal = || ApiError::new(StatusCode::FORBIDDEN, "user action required");
    let what = "act on an intention";
    let actor = controls::owner_or_agent(app, principal, headers, what, true, refusal).await?;
    if actor != USER
        && let Some(member) = app.anyone(owner)
    {
        controls::MutationCaller::from_request(app, principal, headers)
            .await?
            .require_readable(&member.record)?;
    }
    Ok(actor)
}

pub(super) async fn dispatch(
    app: &App,
    target: String,
    text: String,
    turn: Option<String>,
    device: Option<String>,
) -> Result<(String, String), ApiError> {
    let member = app
        .member(&target)
        .filter(|m| !m.record.is_janitor && m.record.deleted_at_ms.is_none())
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "agent not found"))?;
    let r = &member.record;
    // An agent's follow-up is its own message, and never the user's word.
    let mut made = crate::coordination::made(app, turn.as_deref(), false, false, false).await?;
    made.unconfirmed = device.is_some_and(|id| own_device::unconfirmed(app, &id).is_some());
    let sent = crate::edge::send_from(
        app,
        clarp_protocol::requests::SendRequest {
            session: r.session.clone(),
            if_agent_id: Some(r.agent_id.clone()),
            text,
            origin: Some(if turn.is_some() { "agent" } else { USER }.into()),
            force_session: Some(true),
            synthesize_audio: Some(false),
            client_msg_id: Some(crate::ids::uuid()),
            ..Default::default()
        },
        &made,
    )
    .await?;
    if !sent.ok || sent.dispatch.is_empty() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "agent did not accept follow-up",
        ));
    }
    let name = if r.persona.is_empty() {
        &r.session
    } else {
        &r.persona
    };
    Ok((r.session.clone(), name.clone()))
}

pub(super) async fn save(
    app: &App,
    id: String,
    patch: UpsertIntentionRequest,
) -> Result<(), ApiError> {
    let root = super::super::root(app);
    let now = app.clock.now_ms();
    let saved = tokio::task::spawn_blocking(move || -> Result<String, ApiError> {
        let _guard = lock_store();
        let mut records = clarp_intentions::store::try_load_tracked_records(&root, now)?;
        if !records.iter().any(|r| r.id == id) {
            return Err(ApiError::new(StatusCode::NOT_FOUND, "intention not found"));
        }
        // Re-asking an already active question is also a user action: its note is kept.
        apply_upsert_record(&mut records, &id, patch, now)?;
        save_tracked_records(&root, &records)?;
        Ok(id)
    })
    .await
    .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "intention worker failed"))??;
    app.hub
        .publish(json!({"type":"intention-updated","id":saved}), now);
    Ok(())
}
