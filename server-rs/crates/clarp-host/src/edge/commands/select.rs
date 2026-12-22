use super::*;

/// `POST /repair-slot {session, reason, actor?}` (`controls::repair`).
pub(in crate::edge) async fn repair_slot(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    let Ok(Value::Object(data)) = serde_json::from_slice::<Value>(&body) else {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "bad json"));
    };
    let repaired =
        crate::controls::repair(&app, &data, (&principal).into(), turn_of(&headers)).await?;
    Ok(Json(repaired))
}

pub(in crate::edge) async fn select(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    body: axum::body::Bytes,
) -> Result<Json<SelectResponse>, ApiError> {
    let data = crate::personas::object(&body)?;
    let session = body_text(&data, "session")?;
    if session.is_empty()
        || !session
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "bad session name"));
    }
    // A client that has not displayed the new tail may focus the chat
    // without acknowledging it. Older clients keep the full read.
    let selected = match data.get("read") {
        None | Some(Value::Bool(true)) => app.fleet.select(session.to_owned()).await?,
        Some(Value::Bool(false)) => app.fleet.open(session.to_owned()).await?,
        Some(_) => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "read must be boolean",
            ));
        }
    };
    match selected {
        Some(record) => {
            // The chat this client opened, for what it records next.
            opened_by(&app, &principal, session).await;
            // The user turned to this agent: what the herald held of it is played.
            app.mouth.opened(&record.session).await;
            Ok(Json(SelectResponse {
                ok: true,
                session: record.session,
            }))
        }
        None => Err(ApiError::new(StatusCode::NOT_FOUND, "no such session")),
    }
}
