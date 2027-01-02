//! Artifact creation, form submission, take-back, and mutation HTTP handlers.

use super::super::*;

pub(in crate::library) async fn create_artifact(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Response, ApiError> {
    let validate_only = render_spec::validate_only(query.as_deref());
    let capable = render_spec::capable(&app, &headers);
    // The turn that publishes it, by the token its Host gave it (`X-Clarp-Turn`).
    let writer = Writer::of(&principal, &headers);
    let (status, answer) = posted(&app, &body, validate_only, capable, writer).await?;
    Ok((status, Json(answer)).into_response())
}

/// What `POST /artifacts` answers for this body: the status and the body of the answer.
/// `writer`: who the request comes from. The token of its turn also names the turn a new artifact
/// was published in ([`crate::turn_identity::publishing_trace`]).
pub(crate) async fn posted(
    app: &App,
    body: &[u8],
    validate_only: bool,
    capable: render_spec::Access,
    writer: Writer<'_>,
) -> Result<(StatusCode, Value), ApiError> {
    posted_with_library(app, body, validate_only, capable, writer, None).await
}

pub(crate) async fn posted_with_library(
    app: &App,
    body: &[u8],
    validate_only: bool,
    capable: render_spec::Access,
    writer: Writer<'_>,
    library: Option<&str>,
) -> Result<(StatusCode, Value), ApiError> {
    // A render spec is read as the Python Host reads it: the rules see what that reader
    // sees (a key twice, a number's spelling).
    if let Some(J::Object(data)) = render_spec::body(body)
        && render_spec::is_spec(&data)
    {
        return render_spec::publish(app, &data, validate_only, capable, writer, library).await;
    }
    let mut data = object(body)?;
    if let Some(library) = library {
        data.insert("library_id".into(), json!(library));
    }
    let artifact = made(app, &data, validate_only, capable, writer).await?;
    if validate_only && artifact["valid"] == true {
        return Ok((StatusCode::OK, artifact));
    }
    Ok((StatusCode::CREATED, json!({ "artifact": artifact })))
}

/// Makes an artifact from what a request says. Answers the artifact as it is shown.
pub(crate) async fn create(
    app: &App,
    data: &Map<String, Value>,
    writer: Writer<'_>,
) -> Result<Value, ApiError> {
    made(app, data, false, render_spec::Access::default(), writer).await
}

/// Makes an artifact, or only checks a render spec when `validate_only` says so; the row as
/// this client is shown it.
pub(in crate::library) async fn made(
    app: &App,
    data: &Map<String, Value>,
    validate_only: bool,
    capable: render_spec::Access,
    writer: Writer<'_>,
) -> Result<Value, ApiError> {
    if let J::Object(fields) = J::of(&Value::Object(data.clone()))
        && render_spec::is_spec(&fields)
    {
        let (_, answer) =
            render_spec::publish(app, &fields, validate_only, capable, writer, None).await?;
        return Ok(answer.get("artifact").cloned().unwrap_or(answer));
    }
    let mut kind = said(data, "type", "");
    if matches!(
        kind.trim().to_ascii_lowercase().as_str(),
        "native_ui" | "fleeting"
    ) {
        kind = clarp_artifacts::native_ui::KIND.to_owned();
    }
    if matches!(
        kind.trim().to_lowercase().as_str(),
        "decision"
            | "question"
            | "plan"
            | "widget"
            | clarp_kernel::artifacts::browser_handoffs::KIND
    ) {
        return Err(refused(StatusCode::CONFLICT, "reserved artifact type"));
    }
    let mut new = New {
        kind,
        title: said(data, "title", ""),
        summary: said(data, "summary", ""),
        version_label: data.get("version_label").cloned(),
        status: said(data, "status", "ready"),
        reference_id: said(data, "reference_id", ""),
        payload: data.get("payload").cloned(),
        artifact_id: said(data, "artifact_id", ""),
        expected_version: data.get("expected_version").cloned(),
        validate_only,
        library_id: None,
        source_trace_id: String::new(),
        from_outside: None,
    };
    let session = said(data, "session", "");
    let Some(member) = app.member(session.trim()) else {
        return Err(conflict(artifacts::create_of_nobody(&new)));
    };
    if new.kind == clarp_artifacts::native_ui::KIND {
        native_ui::check_maker(app, &member.record, writer.turn, writer.tools).await?;
        new.payload = Some(native_ui::resolve(app, new.payload.take()).await?);
    }
    new.source_trace_id =
        crate::turn_identity::publishing_trace(app, writer.turn, &member.record.agent_id).await?;
    // What its maker leaves out of a recording or a film is read off the published file.
    if let Some(Value::Object(payload)) = &mut new.payload {
        let kind = new.kind.trim().to_lowercase();
        versions::measured(app, &member, &kind, payload).await;
    }
    let id = new.artifact_id.trim();
    if !id.is_empty() {
        libraries::load_owners(app, &crate::bound_privacy::Reader::Owner, "").await?;
    }
    let claim = claims::reserve(app, id, &member.record.agent_id)?;
    let fleet = Fleet::of(app);
    let elsewhere = |has: &dyn Fn(&ArtifactBook) -> bool| {
        !id.is_empty()
            && fleet.0.iter().any(|(other, view)| {
                other.record.agent_id != member.record.agent_id && has(&view.books.artifacts)
            })
    };
    let (taken_elsewhere, live_elsewhere) = (
        elsewhere(&|book| book.any(id).is_some()),
        elsewhere(&|book| book.get(id).is_some()),
    );
    let requested = match data.get("library_id") {
        None | Some(Value::Null) => None,
        Some(Value::String(id)) => Some(id.clone()),
        Some(_) => {
            return Err(refused(
                StatusCode::BAD_REQUEST,
                "library_id must be a string",
            ));
        }
    };
    let (library_id, library_guard) =
        libraries::assignment(app, requested, &member.record.agent_id, !new.validate_only).await?;
    new.library_id = library_id;
    if new.kind == clarp_artifacts::native_ui::KIND && new.validate_only {
        return native_ui::preview(app, &member, new, taken_elsewhere);
    }
    let want = Want::Create {
        new,
        by: writer.author(app).await?,
        taken_elsewhere,
        live_elsewhere,
    };
    let made = claims::publish(member, want, claim, library_guard)
        .await?
        .map_err(conflict)?
        .artifact;
    Ok(shown(app, made, "", capable).await)
}

/// `POST /artifacts/<id>` and what a user does with an artifact: `/archive`, `/discard`,
/// `/pin`, `/restore`, and sharing it with an organization (`/share-to-org`, `/org-sync`).
pub(in crate::library) async fn post_artifact(
    State(app): State<App>,
    validate_only: bool,
    Path(rest): Path<String>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    let path = rest.trim_matches('/');
    if let Some((id, operation @ ("library" | "libraries"))) =
        artifact_routes::artifact_rest_param(&rest).and_then(|path| path.split_once('/'))
    {
        return libraries::edit_placement(
            &app,
            id,
            &body,
            &principal,
            &headers,
            operation == "library",
        )
        .await
        .map(Json);
    }
    if let Some(id) = path.strip_suffix("/links") {
        return crate::share_links::share_artifact(&app, id, &principal, &headers, &body)
            .await
            .map(Json);
    }
    if principal == Principal::Tools {
        if path.ends_with("/submit") {
            eprintln!("clarp-host: agent token submitted form /artifacts/{path}");
        }
        let id = path.split('/').next().unwrap_or_default();
        if let Some(member) = Fleet::of(&app).holder(id, true) {
            let reader = crate::bound_privacy::reader_of(&app, Some(&principal), &headers).await?;
            if !crate::bound_privacy::may_read(&reader, &member.record) {
                return Err(crate::bound_privacy::words_refused(&member.record.persona));
            }
        }
    }
    if let Some((id, op @ ("share-to-org" | "org-sync"))) = path.split_once('/') {
        events::full(&principal)?;
        let reader = crate::bound_privacy::reader_of(&app, Some(&principal), &headers).await?;
        let asker = crate::org::who::Asker::of(&app, Some(&principal), reader, &headers);
        let asked = if body.is_empty() {
            Map::new()
        } else {
            object(&body)?
        };
        let done = match op {
            "org-sync" => crate::org::artifacts::change(&app, &asker, id, &asked).await,
            _ => crate::org::artifacts::share(&app, &asker, id, &asked).await,
        };
        return Ok(Json(done?));
    }
    if let Some((id, "restore")) = path.split_once('/') {
        return versions::restore(&app, id, &body, &principal, &headers)
            .await
            .map(Json);
    }
    if let Some((id, op @ ("promote-type" | "refresh" | "action"))) = path.split_once('/') {
        return native_ui::operation(&app, id, op, &body, &principal, &headers, validate_only)
            .await
            .map(Json);
    }
    if let Some(id) = path.strip_suffix("/events") {
        events::full(&principal)?;
        let data = clarp_kernel::artifacts::form_events::posted(&body)
            .map_err(|why| refused(StatusCode::CONFLICT, why))?;
        return Ok(Json(events::append(&app, id, &data).await?));
    }
    if let Some(id) = path.strip_suffix("/events-config") {
        events::full(&principal)?;
        return Ok(Json(
            events::configure(
                &app,
                id,
                Some(&serde_json::from_slice(&body).unwrap_or(Value::Null)),
            )
            .await?,
        ));
    }
    // `/artifacts/<id>/submissions/<submission id>/undo`: the user takes answers back.
    if let Some((artifact_id, submission_id)) = path
        .strip_suffix("/undo")
        .and_then(|rest| rest.split_once("/submissions/"))
    {
        if principal == Principal::Tools {
            eprintln!("clarp-host: agent token requested undo on /artifacts/{path}");
        }
        return Ok(Json(take_back(&app, artifact_id, submission_id).await?));
    }
    let capable = render_spec::capable(&app, &headers);
    if let Some(artifact_id) = rest.trim_matches('/').strip_suffix("/submit") {
        let by_a_tool =
            principal.may_be_an_agent(&app, &headers) || crate::client_control::controlled();
        let id = artifact_id.trim_matches('/');
        return Ok(Json(submit(&app, id, &body, capable, by_a_tool).await?));
    }
    let writer = Writer::of(&principal, &headers);
    // A render spec is revised as a whole, from the body as the Python Host reads it.
    let id = rest.trim_matches('/');
    if let Some(current) = spec_of(&app, id).filter(|spec| spec.deleted_at.is_none()) {
        let Some(J::Object(data)) = render_spec::body(&body) else {
            return Err(refused(StatusCode::BAD_REQUEST, "json object required"));
        };
        return Ok(Json(
            render_spec::update(&app, &current, &data, capable, writer).await?,
        ));
    }
    Ok(Json(
        changed_as(&app, &rest, object(&body)?, capable, writer).await?,
    ))
}

/// `POST /artifacts/<id>/submit`: a user sends answers to a form. Answered with a receipt;
/// the same answers under the same id are answered with the same. `by_a_tool`: an agent's tool
/// sends them.
pub(in crate::library) async fn submit(
    app: &App,
    artifact_id: &str,
    body: &[u8],
    capable: render_spec::Access,
    by_a_tool: bool,
) -> Result<Value, ApiError> {
    // Answers to a render spec are read as the Python Host reads them.
    let spec = {
        let fleet = Fleet::of(app);
        fleet.holder(artifact_id, true).cloned().and_then(|member| {
            let found = member
                .agent
                .view()
                .books
                .artifacts
                .any(artifact_id)
                .cloned();
            found
                .filter(|form| form.kind == spec::KIND)
                .map(|form| (member, form))
        })
    };
    if let Some((member, form)) = spec {
        let Some(data @ J::Object(_)) = render_spec::body(body) else {
            return Err(refused(StatusCode::BAD_REQUEST, "JSON object required"));
        };
        return render_spec::submit(app, (&member, &form), &data, capable, by_a_tool).await;
    }
    let Ok(Value::Object(data)) = serde_json::from_slice(body) else {
        return Err(refused(StatusCode::BAD_REQUEST, "JSON object required"));
    };
    // What a report answers is a request that was wrong; every other refusal is one that
    // cannot be now.
    let told = |why: Refused| match why.message.as_str() {
        forms::READ_ONLY => refused(StatusCode::BAD_REQUEST, why.message),
        bad if bad.starts_with("undo_ms ") => refused(StatusCode::BAD_REQUEST, why.message),
        _ => refused(StatusCode::CONFLICT, why.message),
    };
    let mut sent = forms::sent(artifact_id, &data).map_err(told)?;
    let fleet = Fleet::of(app);
    // Answered aloud only where something on this Host could speak the form's agent, as a
    // send is (issue 802). Read before answers sent again are compared, so that they are held
    // to the same rule as the first time.
    let holder = fleet
        .holder(artifact_id, true)
        .map(|member| member.record.clone());
    if sent.synthesize_audio == Some(true)
        && let Some(record) = holder
    {
        sent.synthesize_audio = Some(app.mouth.can_speak(&record).await);
    }
    // An id is used once on the whole Host: it is looked for before the form is.
    let before = fleet.0.iter().find_map(|(_, view)| {
        let (form, before) = view.books.artifacts.submission(&sent.submission_id)?;
        Some(before.again(&form.artifact_id, &sent))
    });
    if let Some(answered) = before {
        return answered.map_err(told);
    }
    let Some(member) = fleet.holder(artifact_id, false) else {
        return Err(refused(StatusCode::CONFLICT, "HTML form not found"));
    };
    let want = Want::Submit {
        artifact_id: artifact_id.to_string(),
        sent: Box::new(sent),
        by_a_tool,
    };
    let done = change_form(app, member, artifact_id, want)
        .await?
        .map_err(told)?;
    done.receipt
        .ok_or_else(|| refused(StatusCode::INTERNAL_SERVER_ERROR, "no receipt"))
}

/// The user takes answers they sent to a form back, while its agent has not started on them.
pub(in crate::library) async fn take_back(
    app: &App,
    artifact_id: &str,
    submission_id: &str,
) -> Result<Value, ApiError> {
    let member = Fleet::of(app).holder(artifact_id, false).cloned();
    let Some(member) = member else {
        return Err(refused(StatusCode::CONFLICT, "form not found"));
    };
    let want = Want::TakeBack {
        artifact_id: artifact_id.to_string(),
        submission_id: submission_id.to_string(),
    };
    let mut done = change_form(app, &member, artifact_id, want)
        .await?
        .map_err(conflict)?;
    libraries::name_row(&app.fleet.directory(), &mut done.artifact);
    Ok(json!({ "artifact": done.artifact, "undone": done.changed }))
}

/// Changes an artifact, or does with it what a user does. `rest` is what follows
/// `/artifacts/`: the artifact's id, and `/archive`, `/discard` or `/pin` when it is one of
/// those. Answers the body of the answer.
pub(crate) async fn change(
    app: &App,
    rest: &str,
    data: Map<String, Value>,
    writer: Writer<'_>,
) -> Result<Value, ApiError> {
    changed_as(app, rest, data, render_spec::Access::default(), writer).await
}

/// The same, with the row as this client is shown it.
pub(in crate::library) async fn changed_as(
    app: &App,
    rest: &str,
    data: Map<String, Value>,
    capable: render_spec::Access,
    writer: Writer<'_>,
) -> Result<Value, ApiError> {
    let rest = rest.trim_matches('/');
    let (artifact_id, action) = ["archive", "discard", "pin"]
        .iter()
        .find_map(|action| Some((rest.strip_suffix(&format!("/{action}"))?, *action)))
        .unwrap_or((rest, "update"));
    let artifact_id = artifact_id.trim_matches('/').to_string();
    if action == "update" {
        return updated(app, &artifact_id, data, capable, writer).await;
    }
    let fleet = Fleet::of(app);
    let want = match action {
        "pin" => {
            let Some(pinned) = data.get("pinned").and_then(Value::as_bool) else {
                return Err(refused(StatusCode::BAD_REQUEST, "pinned must be a boolean"));
            };
            Want::Pin {
                artifact_id: artifact_id.clone(),
                pinned,
            }
        }
        _ => {
            let expected = whole(&data, "expected_updated_at")?;
            let archived = data.get("archived").and_then(Value::as_bool);
            if action == "archive" && archived.is_none() {
                return Err(refused(
                    StatusCode::BAD_REQUEST,
                    "archived must be a boolean",
                ));
            }
            let expected_updated_at =
                decisions::integer(&expected, "expected_updated_at", 0).map_err(conflict)?;
            match archived.filter(|_| action == "archive") {
                Some(archived) => Want::Archive {
                    artifact_id: artifact_id.clone(),
                    archived,
                    expected_updated_at,
                },
                None => Want::Discard {
                    artifact_id: artifact_id.clone(),
                    expected_updated_at,
                },
            }
        }
    };
    // What reached the owner of a janitor that fails is the janitors' book's: the owner puts
    // it away or discards it there, by the artifacts' own rules.
    let put_away = match &want {
        Want::Archive {
            archived,
            expected_updated_at,
            ..
        } => Some((Some(*archived), *expected_updated_at)),
        Want::Discard {
            expected_updated_at,
            ..
        } => Some((None, *expected_updated_at)),
        _ => None,
    };
    if let Some((archived, expected)) =
        put_away.filter(|_| clarp_kernel::janitors::attention::is_alert(&artifact_id))
    {
        let put = app.janitors.put_away(app, &artifact_id, archived, expected);
        let put = put
            .await
            .map_err(|why| refused(StatusCode::SERVICE_UNAVAILABLE, why.0))?;
        if let Some(done) = put {
            let (alert, changed) = done.map_err(conflict)?;
            let artifact = shown(app, alert_row(app, &alert), "", capable).await;
            return Ok(json!({ "artifact": artifact, "changed": changed }));
        }
    }
    let Some(member) = fleet.holder(&artifact_id, action == "discard") else {
        // A pin of an artifact that is not there is the one refusal that says not found.
        return Err(if action == "pin" {
            refused(StatusCode::NOT_FOUND, "artifact not found")
        } else {
            missing()
        });
    };
    // An artifact that an organization has too is not only here.
    let left_there = match &want {
        Want::Discard { .. } => {
            crate::org::artifacts::throws_away(app, writer, &artifact_id).await?
        }
        _ => None,
    };
    // Its agent cannot see that it goes there as well, and its owner knows what they asked for.
    let gone_there = left_there.is_some() && writer.side() == Side::Agent;
    let guard = if action == "discard" {
        Some(app.library_cache.library_writes.lock().await)
    } else {
        None
    };
    let done = change_form(app, member, &artifact_id, want).await;
    drop(guard);
    if let Some(left) = left_there {
        left.goes_on(app);
    }
    let done = done?.map_err(conflict)?;
    if action == "discard" && done.changed {
        crate::share_links::thrown_away(app, &artifact_id);
        // The pictures that were kept for its sake.
        crate::media_manage::let_go_unshown(app).await;
    }
    let changed = done.changed;
    let artifact = shown(app, done.row(writer.side()), "", capable).await;
    let mut answer = json!({ "artifact": artifact, "changed": changed });
    if gone_there {
        answer["note"] = json!(crate::org::artifacts::goes_there_too());
    }
    Ok(answer)
}

fn missing() -> ApiError {
    refused(StatusCode::CONFLICT, "artifact not found")
}

/// What an artifact says, changed by its id: its state, its title and summary, what this version
/// is called, its payload as a whole or in part.
async fn updated(
    app: &App,
    artifact_id: &str,
    data: Map<String, Value>,
    capable: render_spec::Access,
    writer: Writer<'_>,
) -> Result<Value, ApiError> {
    let member = holder_of(app, artifact_id).ok_or_else(missing)?;
    let view = member.agent.view();
    let kind = view.books.artifacts.get(artifact_id).map(|a| &a.kind);
    if kind.is_some_and(|kind| kind == clarp_artifacts::native_ui::KIND) {
        return Err(refused(
            StatusCode::CONFLICT,
            "use PUT or PATCH to update native UI data",
        ));
    }
    let edit = Edit {
        expected: versions::expected(&data, "expected_revision")?,
        ..Edit::by(writer.author(app).await?)
    };
    let mut answer = versions::publish(app, &member, artifact_id, data, edit, capable).await?;
    if let Some(fields) = answer.as_object_mut() {
        fields.remove("changed");
    }
    Ok(answer)
}
