use super::*;

/// The same session hearing service backs POST /transcribe and the Host's
/// Janitors. A Janitor borrows its vocabulary without learning a user's words.
pub(super) async fn hear_session(
    app: &App,
    directory: &Directory,
    member: Option<&Arc<crate::fleet::Member>>,
    requested: &str,
    trace: Option<&str>,
    clip: (&axum::body::Bytes, &str),
) -> Result<(SessionResult, i64), Told> {
    let ears = &app.ears;
    let session = member.map_or("", |m| m.record.session.as_str());
    let janitor = member.is_some_and(|m| m.record.is_janitor);
    let (own, language) = spoken_to(directory, member, &ears.language);
    let long = if own.is_empty() {
        ears.long_model(directory, clip.0, clip.1).await
    } else {
        ""
    };
    let mut plan = ears.order(requested, &own, directory, long);
    if janitor {
        // A Janitor's audio can reach the selected service once. Fallbacks
        // must be on this machine, even after a language-set refusal.
        plan.order
            .fallbacks
            .retain(|id| clarp_kernel::voice_profile::local_input(id));
        if let Some(local) = ears.own_id() {
            plan.order.fallbacks.push(local)
        }
        plan.order.fallbacks.extend(
            ears.inventory
                .models()
                .iter()
                .filter_map(|m| m["id"].as_str())
                .filter(|id| clarp_kernel::voice_profile::local_input(id))
                .map(str::to_owned),
        );
    }
    let learnt_from = if janitor { None } else { trace };
    let (audit, id) = crate::vocabulary::compile(app, session, &plan.order.model, learnt_from)
        .await
        .unwrap_or_default();
    let local_only = member.is_some_and(|m| !m.record.speaks_to_cloud());
    let result = hear_chat(
        app,
        ears,
        (&plan, local_only, janitor),
        session,
        &language,
        audit["payload"].as_str().unwrap_or(""),
        clip,
    )
    .await?;
    Ok((result, id))
}

/// A stored file already belongs to a specific Janitor. It has no request
/// body, client retry cache, current chat, or voice timeline.
pub(crate) async fn transcribe_for_janitor(
    app: &App,
    agent_id: &str,
    audio: axum::body::Bytes,
    kind: &str,
) -> Result<(String, String, Vec<(usize, String)>), &'static str> {
    let directory = app.fleet.directory();
    let member = directory
        .janitor(agent_id)
        .filter(|m| m.record.agent_id == agent_id && m.record.archived_at_ms.is_none())
        .ok_or("janitor_unavailable")?;
    let route = app.mouth.speech_route(Some(&member.record));
    let upload = upload::destination(app, &directory, Some(member), route, "", false)
        .map_err(|_| "speech_policy_unavailable")?;
    if let Some(managed) = upload {
        let (said, report) = managed
            .hear(app, &audio, kind)
            .await
            .map_err(|_| "managed_speech_unavailable")?;
        return Ok((
            report["effective_engine"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            heard::joined(&said.segments),
            vec![],
        ));
    }
    let (result, _) = hear_session(app, &directory, Some(member), "", None, (&audio, kind))
        .await
        .map_err(|_| "speech_unavailable")?;
    Ok((
        result.engine,
        heard::joined(&result.said.segments),
        result.speakers,
    ))
}

/// Forgets a previously persisted transcription job result once its turn completes.
pub(in crate::heard) async fn forget_job(app: &App, job: String) {
    let ears = app.ears.clone();
    // Not in the middle of the job's own answer: after it.
    let turn = ears.turn_for(&job);
    let _held = match &turn {
        Some(turn) => Some(turn.lock().await),
        None => None,
    };
    if !job.is_empty() {
        let _ = tokio::task::spawn_blocking(move || ears.forget(&job)).await;
    }
}
