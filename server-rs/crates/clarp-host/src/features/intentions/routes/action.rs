//! User triage. Never report a follow-up as active on a refused send.
use super::*;
use crate::edge::Principal;
use axum::{Extension, http::HeaderMap};
use clarp_intentions::model::StatusHistoryEntry;
use clarp_intentions::quick_chat::UNROUTED;

#[derive(Deserialize)]
struct Request {
    action: String,
    target_session: Option<String>,
    note: Option<String>,
}

fn follow_up(item: &IntentionView, reask: bool, note: &str) -> String {
    let prefix = if reask {
        "[From Q&A] Following up on my unanswered question"
    } else {
        "[From Intentions] Please continue and give a status update on"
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
    if principal.is_agent_request(&headers) {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "user action required"));
    }
    let item = load_item(&port, id.trim()).await?;
    let request: Request = serde_json::from_slice(&body)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid JSON: {e}")))?;
    let note = request.note.as_deref().unwrap_or_default().trim();
    let mut patch = UpsertIntentionRequest {
        actor: Some("user".into()),
        ..Default::default()
    };
    let mut result = json!({"ok":true});
    let (status, history) = match request.action.as_str() {
        "done" => {
            patch.force_without_evidence = Some(true);
            (
                "done",
                if note.is_empty() {
                    "Marked done by user"
                } else {
                    note
                },
            )
        }
        "dismiss" => (
            "closed",
            if note.is_empty() {
                "Dismissed by user"
            } else {
                note
            },
        ),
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
            let (session, name) = port
                .dispatch_follow_up(target.into(), follow_up(&item, reask, note))
                .await?;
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
                },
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
    patch.note = Some(history.into());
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

pub(super) async fn dispatch(
    app: &App,
    target: String,
    text: String,
) -> Result<(String, String), ApiError> {
    let member = app
        .member(&target)
        .filter(|m| !m.record.is_janitor && m.record.deleted_at_ms.is_none())
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "agent not found"))?;
    let r = &member.record;
    let sent = crate::edge::send_message(
        app,
        clarp_protocol::requests::SendRequest {
            session: r.session.clone(),
            if_agent_id: Some(r.agent_id.clone()),
            text,
            origin: Some("user".into()),
            force_session: Some(true),
            synthesize_audio: Some(false),
            client_msg_id: Some(crate::ids::uuid()),
            ..Default::default()
        },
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
        let index = records
            .iter()
            .position(|r| r.id == id)
            .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "intention not found"))?;
        let count = records[index].status_history.len();
        let note = patch.note.clone().unwrap_or_default();
        apply_upsert_record(&mut records, &id, patch, now)?;
        let record = &mut records[index];
        // Re-asking an already active question is also a user action.
        if record.status_history.len() == count {
            record.status_history.push(StatusHistoryEntry {
                status: record.status.clone(),
                actor: "user".into(),
                at_ms: now,
                note,
            });
        }
        save_tracked_records(&root, &records)?;
        Ok(id)
    })
    .await
    .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "intention worker failed"))??;
    app.hub
        .publish(json!({"type":"intention-updated","id":saved}), now);
    Ok(())
}
