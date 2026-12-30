//! HTTP route handlers and session-changed event helpers for session history.

use axum::extract::Extension;
use axum::http::HeaderMap;

use super::later::{self, Switch};
use super::*;
use crate::controls::MutationCaller;
use crate::edge::Principal;

// ---- agent lookup, busy check, events -------------------------------------------------------

fn rotation_source(member: &Member) -> RotationSource {
    RotationSource {
        conversation_id: member.record.conversation_id.clone(),
        head_revision: member.agent.view().status.head_revision,
    }
}

fn rotation_refused(why: RotateRefused) -> Response {
    match why {
        RotateRefused::Busy => busy_response(),
        RotateRefused::SourceChanged => conflict_response("source_changed"),
    }
}

fn busy_response() -> Response {
    (
        StatusCode::CONFLICT,
        Json(json!({ "ok": false, "error": "agent is busy" })),
    )
        .into_response()
}

fn not_found_response(message: &str) -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "ok": false, "error": message })),
    )
        .into_response()
}

pub(super) fn bad_request_response(message: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "ok": false, "error": message })),
    )
        .into_response()
}

fn conflict_response(message: &str) -> Response {
    (
        StatusCode::CONFLICT,
        Json(json!({ "ok": false, "error": message })),
    )
        .into_response()
}

fn resolve_agent(app: &App, session: &str) -> Result<Arc<Member>, Box<Response>> {
    let directory = app.fleet.directory();
    if let Some(member) = directory.named(session) {
        if member.record.is_janitor || member.record.is_oracle_internal {
            return Err(Box::new(conflict_response(
                "this agent does not support session history",
            )));
        }
        return Ok(member.clone());
    }
    if directory.janitor(session).is_some() || directory.oracle_internal_named(session).is_some() {
        return Err(Box::new(conflict_response(
            "this agent does not support session history",
        )));
    }
    Err(Box::new(not_found_response("no such agent")))
}

pub(super) fn is_agent_busy(member: &Member) -> bool {
    if !crate::agent_transit::running_of(&member.record.agent_id).is_null() {
        return true;
    }
    let view = member.agent.view();
    let status = &view.status;
    status.live.is_some() || status.queue_depth > 0 || !status.waiting.is_empty()
}

fn publish_session_changed(
    app: &App,
    record: &AgentRecord,
    conversation_id: &str,
    head_revision: u64,
    now_ms: i64,
) {
    if record.is_oracle_internal {
        return;
    }
    app.hub.publish(
        json!({
            "type": "transcript-updated",
            "agent_id": record.agent_id,
            "session": record.session,
            "head_revision": head_revision,
            "conversation_id": conversation_id,
        }),
        now_ms,
    );
    app.hub.publish(
        json!({
            "type": "agent-status",
            "agent_id": record.agent_id,
            "session": record.session,
            "conversation_id": conversation_id,
            "head_revision": head_revision,
        }),
        now_ms,
    );
    app.hub
        .publish(wire::roster("session-changed", &record.session), now_ms);
    app.hub.availability_moved(&record.agent_id);
}

async fn persist_conversation_id(
    app: &App,
    agent_id: &str,
    conversation_id: &str,
    branch_from: Option<branches::Source>,
) {
    match app
        .fleet
        .amend_any(
            agent_id.to_string(),
            Amend::ConversationId(conversation_id.to_string(), branch_from),
        )
        .await
    {
        Ok(Ok(_)) => {}
        Ok(Err(why)) => app
            .fleet
            .unkept("session-history", &format!("amend refused: {why:?}")),
        Err(why) => app.fleet.unkept("session-history", &why.0),
    }
}

/// Clients that opened a history picker can bind the switch to the chat
/// they saw. Check after taking the rotation lock, before reading or writing
/// any archive. Older clients retain the original request shape.
pub(super) fn check_switch(app: &App, member: &Member, body: &Bytes) -> Result<(), Box<Response>> {
    if body.is_empty() || body.iter().all(u8::is_ascii_whitespace) {
        return Ok(());
    }
    let value: Value =
        serde_json::from_slice(body).map_err(|_| Box::new(bad_request_response("bad json")))?;
    let Some(object) = value.as_object() else {
        return Err(Box::new(bad_request_response(
            "request body must be a JSON object",
        )));
    };
    if !object.contains_key("expected_agent_id") && !object.contains_key("expected_conversation_id")
    {
        return Ok(());
    }
    let record = &member.record;
    if object.get("expected_agent_id").and_then(Value::as_str) != Some(&record.agent_id)
        || object
            .get("expected_conversation_id")
            .and_then(Value::as_str)
            != Some(&record.conversation_id)
        || !app
            .fleet
            .directory()
            .by_session(&record.session)
            .is_some_and(|current| {
                current.record.agent_id == record.agent_id
                    && current.record.conversation_id == record.conversation_id
            })
    {
        return Err(Box::new(conflict_response("source_changed")));
    }
    Ok(())
}

fn parse_new_session_mode(body: &Bytes) -> Result<NewSessionMode, Box<Response>> {
    if body.is_empty() || body.iter().all(u8::is_ascii_whitespace) {
        return Ok(NewSessionMode::Fresh);
    }
    let value: Value = match serde_json::from_slice(body) {
        Ok(value) => value,
        Err(_) => return Err(Box::new(bad_request_response("bad json"))),
    };
    let Some(obj) = value.as_object() else {
        return Err(Box::new(bad_request_response(
            "request body must be a JSON object",
        )));
    };
    match obj.get("mode") {
        None | Some(Value::Null) => Ok(NewSessionMode::Fresh),
        Some(Value::String(mode)) => match mode.trim() {
            "" | "fresh" => Ok(NewSessionMode::Fresh),
            "compacted" => Ok(NewSessionMode::Compacted),
            _ => Err(Box::new(bad_request_response(
                "invalid mode; expected 'fresh' or 'compacted'",
            ))),
        },
        Some(_) => Err(Box::new(bad_request_response("mode must be a string"))),
    }
}

// ---- HTTP handlers --------------------------------------------------------------------------

/// `GET /agents/{session}/sessions`
async fn list_sessions(State(app): State<App>, AxumPath(session): AxumPath<String>) -> Response {
    let member = match resolve_agent(&app, &session) {
        Ok(member) => member,
        Err(resp) => return *resp,
    };
    let record = &member.record;
    let view = member.agent.view();
    let line = match active::line(member.clone()).await {
        Ok(line) => line,
        Err(err) => return err.into_response(),
    };
    let started_at_ms = line.started_at_ms.unwrap_or(record.created_at_ms);
    let active = ActiveSessionSummary {
        conversation_id: record.conversation_id.clone(),
        backend: record.backend.clone(),
        model: record.model.clone(),
        backend_session: view.status.backend_session.clone(),
        message_count: line.message_count,
        started_at_ms,
        updated_at_ms: line.updated_at_ms.unwrap_or(started_at_ms),
        preview: line.preview(),
    };
    let dir = history_dir(&app, &record.agent_id);
    let sessions = match load_index(&dir) {
        Ok(sessions) => sessions,
        Err(why) => {
            return ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, why).into_response();
        }
    };
    Json(json!({
        "session": record.session,
        "agent_id": record.agent_id,
        "active": active,
        "sessions": sessions,
    }))
    .into_response()
}

/// `GET /agents/{session}/sessions/{history_id}`
async fn get_session(
    State(app): State<App>,
    AxumPath((session, history_id)): AxumPath<(String, String)>,
) -> Response {
    let member = match resolve_agent(&app, &session) {
        Ok(member) => member,
        Err(resp) => return *resp,
    };
    if !valid_history_id(&history_id) {
        return not_found_response("session history entry not found");
    }
    let dir = history_dir(&app, &member.record.agent_id);
    let snapshot = match load_snapshot(&dir, &history_id) {
        Ok(Some(snapshot)) => snapshot,
        Ok(None) => return not_found_response("session history entry not found"),
        Err(why) => {
            return ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, why).into_response();
        }
    };
    Json(json!({
        "session": member.record.session,
        "agent_id": member.record.agent_id,
        "entry": snapshot.entry,
        "messages": snapshot.messages,
    }))
    .into_response()
}

/// The agent whose saved chats a request changes: any for the user, one it may read for an agent.
async fn changed_by(
    app: &App,
    session: &str,
    principal: &Principal,
    headers: &HeaderMap,
    route: &str,
) -> Result<Arc<Member>, Box<Response>> {
    let member = resolve_agent(app, session)?;
    MutationCaller::changing(app, principal, headers, session, route)
        .await
        .map_err(|refused| Box::new(refused.into_response()))?;
    Ok(member)
}

/// `POST /agents/{session}/sessions/new`: a fresh chat, or one that begins with a summary of
/// this one (`mode`). With `"when": "turn_end"` it is done when the turn that runs has ended
/// ([`later`]).
async fn new_session(
    State(app): State<App>,
    AxumPath(session): AxumPath<String>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let route = "POST /agents/{session}/sessions/new";
    let member = match changed_by(&app, &session, &principal, &headers, route).await {
        Ok(member) => member,
        Err(resp) => return *resp,
    };
    if let Err(resp) = parse_new_session_mode(&body) {
        return *resp;
    }
    if let Some(answer) = later::kept(&app, &member, &body, &Switch::New) {
        return answer;
    }
    begin_new(&app, &member, &body).await
}

pub(super) async fn begin_new(app: &App, member: &Arc<Member>, body: &Bytes) -> Response {
    let mode = match parse_new_session_mode(body) {
        Ok(mode) => mode,
        Err(resp) => return *resp,
    };
    if let Err(why) = member.agent.require_here() {
        return ApiError::from(why).into_response();
    }
    let Some(_flight) = InFlightGuard::try_acquire(&member.record.agent_id) else {
        return busy_response();
    };
    if is_agent_busy(member) {
        return busy_response();
    }
    let lock = agent_lock(&member.record.agent_id);
    let _guard = lock.lock().await;
    if let Err(response) = check_switch(app, member, body) {
        return *response;
    }
    if is_agent_busy(member) {
        return busy_response();
    }

    let source = rotation_source(member);
    let messages = match extract_messages(&member.agent).await {
        Ok(messages) => messages,
        Err(err) => return err.into_response(),
    };
    let now_ms = app.clock.now_ms();
    let compacted_summary = if mode == NewSessionMode::Compacted && !messages.is_empty() {
        match produce_compacted_summary(app, member, &messages).await {
            Ok(summary) => Some(summary),
            Err(err) => return err.into_response(),
        }
    } else {
        None
    };

    // A whole turn can start and finish during summarization.
    if is_agent_busy(member) || member.agent.view().status.head_revision != source.head_revision {
        return conflict_response("Conversation changed while preparing the new session.");
    }

    let dir = history_dir(app, &member.record.agent_id);
    let backend_session = member.agent.view().status.backend_session.clone();
    let archived_snapshot = if !messages.is_empty() {
        let entry = build_entry(
            &member.record,
            backend_session,
            &messages,
            mode.as_str(),
            compacted_summary.clone(),
            now_ms,
        );
        let snapshot = SessionSnapshot {
            entry,
            messages,
            branch_from: member.record.branch_from.clone(),
        };
        if let Err(why) = write_snapshot(&dir, &snapshot) {
            return ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, why).into_response();
        }
        Some(snapshot)
    } else {
        None
    };

    let new_conversation_id = crate::ids::uuid();
    let seed = match (&mode, &compacted_summary) {
        (NewSessionMode::Compacted, Some(summary)) => SessionSeed::Compacted {
            opening: build_compacted_opening(summary),
            notice: Some(build_compacted_notice_row(summary, now_ms)),
        },
        _ => SessionSeed::Fresh,
    };

    let rotated = match member
        .agent
        .rotate_session(source, new_conversation_id.clone(), seed)
        .await
    {
        Ok(Ok(rotated)) => rotated,
        Ok(Err(why)) => {
            if let Some(snapshot) = &archived_snapshot {
                cleanup_file(&snapshot_path(&dir, &snapshot.entry.history_id));
            }
            return rotation_refused(why);
        }
        Err(why) => {
            if let Some(snapshot) = &archived_snapshot {
                cleanup_file(&snapshot_path(&dir, &snapshot.entry.history_id));
            }
            return ApiError::from(why).into_response();
        }
    };

    let archived_entry = if let Some(snapshot) = archived_snapshot {
        let mut entries = match load_index(&dir) {
            Ok(entries) => entries,
            Err(why) => {
                eprintln!("clarp-host: session history index load failed: {why}");
                Vec::new()
            }
        };
        entries.push(snapshot.entry.clone());
        if let Err(why) = write_index(&dir, entries) {
            eprintln!("clarp-host: session history index write failed: {why}");
        }
        Some(snapshot.entry)
    } else {
        None
    };

    persist_conversation_id(app, &member.record.agent_id, &rotated.conversation_id, None).await;
    publish_session_changed(
        app,
        &member.record,
        &rotated.conversation_id,
        rotated.head_revision,
        app.clock.now_ms(),
    );

    Json(json!({
        "ok": true,
        "mode": mode.as_str(),
        "conversation_id": rotated.conversation_id,
        "archived_session": archived_entry,
        "compacted_summary": compacted_summary,
    }))
    .into_response()
}

/// `POST /agents/{session}/sessions/{history_id}/restore`: a saved chat goes on, and the one that
/// was open is saved. With `"when": "turn_end"` as [`new_session`] has it.
async fn restore_session(
    State(app): State<App>,
    AxumPath((session, history_id)): AxumPath<(String, String)>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let route = "POST /agents/{session}/sessions/{history_id}/restore";
    let member = match changed_by(&app, &session, &principal, &headers, route).await {
        Ok(member) => member,
        Err(resp) => return *resp,
    };
    let saved = history_dir(&app, &member.record.agent_id);
    if !valid_history_id(&history_id) || !snapshot_path(&saved, &history_id).is_file() {
        return not_found_response("session history entry not found");
    }
    let switch = Switch::Restore(history_id.clone());
    if let Some(answer) = later::kept(&app, &member, &body, &switch) {
        return answer;
    }
    begin_restored(&app, &member, &history_id, &body).await
}

pub(super) async fn begin_restored(
    app: &App,
    member: &Arc<Member>,
    history_id: &str,
    body: &Bytes,
) -> Response {
    if let Err(why) = member.agent.require_here() {
        return ApiError::from(why).into_response();
    }
    let Some(_flight) = InFlightGuard::try_acquire(&member.record.agent_id) else {
        return busy_response();
    };
    if is_agent_busy(member) {
        return busy_response();
    }
    let lock = agent_lock(&member.record.agent_id);
    let _guard = lock.lock().await;
    if let Err(response) = check_switch(app, member, body) {
        return *response;
    }
    if is_agent_busy(member) {
        return busy_response();
    }

    let dir = history_dir(app, &member.record.agent_id);
    let target = match load_snapshot(&dir, history_id) {
        Ok(Some(snapshot)) => snapshot,
        Ok(None) => return not_found_response("session history entry not found"),
        Err(why) => {
            return ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, why).into_response();
        }
    };

    let source = rotation_source(member);
    let current_messages = match extract_messages(&member.agent).await {
        Ok(messages) => messages,
        Err(err) => return err.into_response(),
    };
    let now_ms = app.clock.now_ms();
    let current_backend_session = member.agent.view().status.backend_session.clone();
    let archived_current_snapshot = if !current_messages.is_empty() {
        let entry = build_entry(
            &member.record,
            current_backend_session,
            &current_messages,
            "switched",
            None,
            now_ms,
        );
        let snapshot = SessionSnapshot {
            entry,
            messages: current_messages,
            branch_from: member.record.branch_from.clone(),
        };
        if let Err(why) = write_snapshot(&dir, &snapshot) {
            return ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, why).into_response();
        }
        Some(snapshot)
    } else {
        None
    };

    let restored_rows: Vec<ImportedRow> = target
        .messages
        .iter()
        .map(session_message_to_imported_row)
        .collect();
    let can_resume_native = target.entry.backend == member.record.backend
        && target
            .entry
            .backend_session
            .as_deref()
            .is_some_and(clarp_kernel::native_session_name);
    let (restored_backend_session, restored_opening) = if can_resume_native {
        (target.entry.backend_session.clone(), None)
    } else {
        (
            None,
            build_restored_opening(&target.messages, target.entry.compacted_summary.as_deref()),
        )
    };

    let new_conversation_id = crate::ids::uuid();
    let seed = SessionSeed::Restored {
        rows: restored_rows,
        backend_session: restored_backend_session,
        opening: restored_opening,
    };

    let rotated = match member
        .agent
        .rotate_session(source, new_conversation_id.clone(), seed)
        .await
    {
        Ok(Ok(rotated)) => rotated,
        Ok(Err(why)) => {
            if let Some(snapshot) = &archived_current_snapshot {
                cleanup_file(&snapshot_path(&dir, &snapshot.entry.history_id));
            }
            return rotation_refused(why);
        }
        Err(why) => {
            if let Some(snapshot) = &archived_current_snapshot {
                cleanup_file(&snapshot_path(&dir, &snapshot.entry.history_id));
            }
            return ApiError::from(why).into_response();
        }
    };

    let mut entries = match load_index(&dir) {
        Ok(entries) => entries,
        Err(why) => {
            eprintln!("clarp-host: session history index load failed: {why}");
            Vec::new()
        }
    };
    entries.retain(|entry| entry.history_id != history_id);
    let archived_current = archived_current_snapshot.map(|snapshot| {
        entries.push(snapshot.entry.clone());
        snapshot.entry
    });
    if let Err(why) = write_index(&dir, entries) {
        eprintln!("clarp-host: session history index write failed: {why}");
    }
    cleanup_file(&snapshot_path(&dir, history_id));

    persist_conversation_id(
        app,
        &member.record.agent_id,
        &rotated.conversation_id,
        target.branch_from,
    )
    .await;
    publish_session_changed(
        app,
        &member.record,
        &rotated.conversation_id,
        rotated.head_revision,
        app.clock.now_ms(),
    );

    Json(json!({
        "ok": true,
        "conversation_id": rotated.conversation_id,
        "restored": target.entry,
        "archived_current": archived_current,
    }))
    .into_response()
}

/// `DELETE /agents/{session}/sessions/{history_id}`
async fn delete_session(
    State(app): State<App>,
    AxumPath((session, history_id)): AxumPath<(String, String)>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
) -> Response {
    let route = "DELETE /agents/{session}/sessions/{history_id}";
    let member = match changed_by(&app, &session, &principal, &headers, route).await {
        Ok(member) => member,
        Err(resp) => return *resp,
    };
    if !valid_history_id(&history_id) {
        return not_found_response("session history entry not found");
    }
    let lock = agent_lock(&member.record.agent_id);
    let _guard = lock.lock().await;
    let dir = history_dir(&app, &member.record.agent_id);
    let mut entries = match load_index(&dir) {
        Ok(entries) => entries,
        Err(why) => {
            return ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, why).into_response();
        }
    };
    let before = entries.len();
    entries.retain(|entry| entry.history_id != history_id);
    let existed_file = snapshot_path(&dir, &history_id).is_file();
    if entries.len() == before && !existed_file {
        return not_found_response("session history entry not found");
    }
    if let Err(why) = write_index(&dir, entries) {
        return ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, why).into_response();
    }
    cleanup_file(&snapshot_path(&dir, &history_id));
    Json(json!({
        "ok": true,
        "history_id": history_id,
    }))
    .into_response()
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/agents/{session}/branch", post(branches::create))
        .route("/agents/{session}/sessions", get(list_sessions))
        .route("/agents/{session}/sessions/new", post(new_session))
        .route(
            "/agents/{session}/sessions/{history_id}",
            get(get_session).delete(delete_session),
        )
        .route(
            "/agents/{session}/sessions/{history_id}/restore",
            post(restore_session),
        )
}
