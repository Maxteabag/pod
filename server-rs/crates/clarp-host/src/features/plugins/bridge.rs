//! Existing Janitor inspectors, backed only by the installed function.
use super::*;
use axum::response::{IntoResponse, Response};

pub(crate) enum Action {
    Runs(i64),
    Enabled(Value),
    Configure(Value),
}

pub(crate) fn installed(row: &Value) -> bool {
    row["function_id"].is_string()
        && matches!(
            row["template_id"].as_str(),
            Some("plugin" | "plugin-dashboard" | "plugin-dashboard-web")
        )
}

pub(crate) fn catalogue(list: &mut Value) {
    if !list["janitors"]
        .as_array()
        .is_some_and(|rows| rows.iter().any(|row| row["function_id"].is_string()))
    {
        return;
    }
    for (template, web, dashboard) in [
        ("plugin", true, false),
        ("plugin-dashboard", false, true),
        ("plugin-dashboard-web", true, true),
    ] {
        if !list["janitors"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row["template_id"] == template))
        {
            continue;
        }
        let providers: Vec<_> = crate::proactive::PROVIDERS
            .into_iter()
            .filter(|id| options::supports(id, web, dashboard))
            .collect();
        if let Some(templates) = list["templates"].as_array_mut() {
            templates.push(json!({
                "id":template,"name":if dashboard{"Installed dashboard reviewer"}else{"Installed reviewer"},"creatable":false,
                "description":"The schedule and excluded chats stay as set in the installed function.",
                "allowed_effects":[],"options":[],"supported_providers":providers,
                "default_trigger_id":"plugin-interval","supported_trigger_ids":["plugin-interval"]
            }));
        }
    }
    if let Some(triggers) = list["triggers"].as_array_mut() {
        triggers.push(
            json!({"trigger_id":"plugin-interval","version":1,"kind":"interval",
            "name":"On its own schedule","defaults":{}}),
        );
    }
}

pub(crate) async fn respond(
    app: &App,
    row: Value,
    who: Option<Extension<Principal>>,
    headers: http::HeaderMap,
    action: Action,
) -> Response {
    let Some(Extension(who)) = who else {
        return ApiError::new(StatusCode::FORBIDDEN, "personal_access_required").into_response();
    };
    if let Err(why) = personal(app, &who, &headers).await {
        return why.into_response();
    }
    apply(app, row, action).await.into_response()
}

async fn apply(app: &App, row: Value, action: Action) -> Reply {
    let id = row["function_id"].as_str().ok_or_else(missing)?.to_owned();
    let session = row["session"].as_str().ok_or_else(missing)?.to_owned();
    let (verb, body) = match action {
        Action::Runs(limit) => {
            return access(app, move |_, db| {
                let s = load(db, &id)?;
                if s.digest.is_empty() || s.contact != session {
                    return Err(missing());
                }
                let mut seen = BTreeMap::new();
                let runs = s
                    .runs
                    .iter()
                    .take(limit as usize)
                    .map(|log| {
                        let at = log["timestamp_ms"].as_i64().unwrap_or_default();
                        let ordinal = seen.entry(at).or_insert(0);
                        *ordinal += 1;
                        let outcome = log["outcome"].as_str().unwrap_or_default();
                        let success = matches!(outcome, "reviewed" | "idle");
                        json!({"run_id":format!("{session}-{at}-{ordinal}"),"session":session,
                            "agent_id":row["agent_id"],"created_at":at,"finished_at":at,
                            "status":if success{"completed"}else{"failed"},"outcome":outcome,
                            "error":(!success).then_some(outcome),"results":[]})
                    })
                    .collect::<Vec<_>>();
                Ok(Json(json!({"runs":runs})))
            })
            .await;
        }
        Action::Enabled(body) => {
            let on = body["enabled"]
                .as_bool()
                .ok_or_else(|| bad("enabled must be true or false"))?;
            (
                if on { "enable" } else { "disable" },
                json!({"revision":body["expected_revision"]}),
            )
        }
        Action::Configure(body) => ("configure", settings_patch(&row, body)?),
    };
    if verb == "configure" {
        let _ = modify(app, id, None, body).await?;
    } else {
        let _ = change_inner(app, Some(id), verb.into(), body).await?;
    }
    let updated = contacts::listed(app)
        .await
        .map_err(|_| missing())?
        .into_iter()
        .find(|v| v["session"] == session)
        .ok_or_else(missing)?;
    Ok(Json(
        json!({"janitor":clarp_janitors::normalize_scope(updated)}),
    ))
}

fn settings_patch(row: &Value, mut body: Value) -> Result<Value> {
    if body["expected_revision"] != row["revision"] {
        return Err(conflict());
    }
    let mut patch = json!({"revision":row["revision"]});
    // Phones echo trigger metadata. next_run_at is an observation, never an instruction.
    let mut original = row["attachments"].clone();
    for attachments in std::iter::once(&mut original).chain(body.get_mut("attachments")) {
        if let Some(first) = attachments.get_mut(0).and_then(Value::as_object_mut) {
            first.remove("next_run_at");
        }
    }
    for (key, value) in body.as_object().ok_or_else(|| bad("invalid_patch"))? {
        match key.as_str() {
            "expected_revision" => {}
            "template_id" if value == &row["template_id"] => {}
            "scope" if value == &json!({"agent_ids":[],"exclude_agent_ids":[]}) => {}
            "attachments" if value == &original => {}
            "options" if value == &json!({}) => {}
            "model" | "effort" | "backend" => {
                // Preserve inheritance when the editor echoes a resolved default.
                if value != &row[key] || body.get("backend").is_some_and(|b| b != &row["backend"]) {
                    patch[key] = value.clone();
                }
            }
            _ => {
                return Err(bad(
                    "Only the model, provider and effort can be changed here.",
                ));
            }
        }
    }
    Ok(patch)
}
