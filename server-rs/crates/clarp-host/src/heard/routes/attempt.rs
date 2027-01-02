//! Execute the selected engine order and report any language fallback.
use super::*;

pub(in crate::heard) fn compatible(id: &str, chosen: Option<&str>) -> bool {
    let language = chosen.unwrap_or("");
    if id.starts_with("cohere-transcribe:") {
        return heard::inventory::cohere_language(language).is_some();
    }
    let languages: Vec<_> = language.split(',').filter(|s| !s.is_empty()).collect();
    id.starts_with("faster-whisper:")
        && (chosen.is_some() || !id.ends_with(".en"))
        && language_set::own_refusal(local_language_support(Some(id)), &languages).is_none()
}

/// Live calls only wait for warm models. Chat can start the configured
/// worker. With no language choice the model must detect it itself.
pub(in crate::heard) fn ready_local(
    ears: &Ears,
    chosen: Option<&str>,
    in_call: bool,
) -> Option<String> {
    let own = ears.own_id()?;
    let understands = |id: &str| compatible(id, chosen);
    if ears.ready() && understands(&own) {
        return Some(own);
    }
    if let Some(id) = ears.variants.ready_model().filter(|id| understands(id)) {
        return Some(id);
    }
    if in_call {
        return None;
    }
    if understands(&own) {
        if let Some((worker, _)) = &ears.own {
            worker.warm();
        }
        return Some(own);
    }
    ears.inventory
        .models()
        .iter()
        .filter_map(|row| row["id"].as_str())
        .find(|id| understands(id))
        .map(str::to_owned)
}

/// Use one upload and the ordinary kernel plan. Language-set recovery is
/// available to chat after the last planned attempt refuses the language set.
pub(super) async fn hear_chat(
    app: &App,
    ears: &Arc<Ears>,
    (plan, local_only, janitor, saved): (&ChatPlan, bool, bool, Option<Saved>),
    session: &str,
    language: &str,
    listen_for: &str,
    clip: (&axum::body::Bytes, &str),
) -> Result<SessionResult, Told> {
    let own = ears.own_id();
    let (mut order, repeats) = plan.order.chat_order(own.as_deref());
    // A recording for an agent whose conversation stays off cloud speech is heard by this
    // Host's own engine, or by none.
    if local_only {
        clarp_heard::filter_local_only_order(&mut order, own.is_some(), heard::is_cloud)
            .map_err(|why| refuse(StatusCode::CONFLICT, why))?;
    }
    for engine in repeats {
        eprintln!(
            "clarp-host: sttEngineRepeatSkipped {}",
            engine_order::listed_before(session, engine)
        );
    }
    let may_try_local = !janitor
        && !plan.explicit_model
        && !local_only
        && saved.is_none()
        && order.iter().all(|model| heard::is_cloud(model));
    let first = order.first().copied().unwrap_or_default();
    let mut order = engine_order::ChatOrder::new(order);
    let mut attempted = Vec::new();
    let mut language_refusal = None;
    let mut recovery = problems::Recovery::default();
    let mut local = None;
    let upload = saved.map(|s| s.upload);
    let mut retry = matches!(
        upload,
        Some(
            RecordingUpload::Whole {
                after_timeout: true,
                ..
            } | RecordingUpload::Part {
                after_timeout: true
            }
        )
    );
    while let Some((model, has_fallback)) = order.attempt() {
        let (result, observed) = chat_attempt(
            app,
            ears,
            model,
            language,
            listen_for,
            clip,
            (has_fallback, upload),
        )
        .await;
        observed.record_retry(&mut retry);
        if observed.retry_smaller
            && matches!(
                upload,
                Some(RecordingUpload::Whole {
                    allow_split: true,
                    ..
                })
            )
        {
            // Try smaller pieces on the chosen service before using a backup.
            if observed.timed_out() {
                return Err(refuse(StatusCode::GATEWAY_TIMEOUT, "speech_upload_timeout"));
            }
            return Err(refuse(StatusCode::PAYLOAD_TOO_LARGE, "retry_smaller"));
        }
        let error = match result {
            Ok(said) => {
                let engine = if model.is_empty() {
                    own.as_deref().unwrap_or("local")
                } else {
                    model
                };
                if !plan.quiet && model != first {
                    recovery.heard(app, session, engine, &said).await;
                }
                return Ok(SessionResult {
                    said,
                    backup_for: (model != first).then(|| {
                        if first.is_empty() {
                            own.as_deref().unwrap_or("local").to_owned()
                        } else {
                            first.to_owned()
                        }
                    }),
                    engine: engine.to_owned(),
                    speakers: observed.speaker_segments,
                    times: observed.timed_segments,
                    fallback: language_refusal.map(|from| {
                        language_set::receipt(from, engine, observed.handed.as_deref())
                    }),
                });
            }
            Err(error) => error,
        };
        recovery.failed(model, &error);
        if may_try_local && model == first {
            local = ready_local(ears, plan.language_chosen.then_some(language), false);
        }
        let failure = order.failed(model, observed.sent());
        for (engine, provider) in failure.skipped {
            eprintln!(
                "clarp-host: sttEngineRepeatSkipped {}",
                engine_order::provider_already_had(session, engine, provider)
            );
        }
        let more = failure.has_fallback;
        match error {
            AttemptError::LanguageSet if janitor => {
                // A Janitor may use only the permitted local fallbacks already
                // in its plan. A primary-only recheck cannot resolve this by waiting.
                if !more {
                    return Err((
                        StatusCode::UNPROCESSABLE_ENTITY,
                        language_set::refusal(model, &language.split(',').collect::<Vec<_>>(), &[]),
                    ));
                }
                language_refusal = Some(model);
            }
            AttemptError::LanguageSet if !more => {
                let fallback = SetFallback {
                    from: model,
                    selected: &plan.selected,
                    attempted: &attempted,
                    own: own.as_deref(),
                };
                let (said, fallback) =
                    hear_language_set(app, ears, fallback, language, listen_for, clip).await?;
                let engine = fallback
                    .as_ref()
                    .and_then(|r| r["to"].as_str())
                    .unwrap_or(model)
                    .to_owned();
                return Ok(SessionResult {
                    said,
                    engine,
                    speakers: Vec::new(),
                    times: Vec::new(),
                    backup_for: Some(first.to_owned()),
                    fallback,
                });
            }
            error => {
                if !more
                    && may_try_local
                    && let Some(local) = local.take()
                {
                    let (result, _) =
                        chat_attempt(app, ears, &local, language, listen_for, clip, (false, None))
                            .await;
                    if let Ok(said) = result {
                        if !plan.quiet {
                            recovery.heard(app, session, &local, &said).await;
                        }
                        return Ok(SessionResult {
                            said,
                            engine: local,
                            backup_for: Some(first.to_owned()),
                            speakers: Vec::new(),
                            times: Vec::new(),
                            fallback: None,
                        });
                    }
                }
                if !more {
                    if saved.is_some() && retry {
                        return Err(refuse(StatusCode::GATEWAY_TIMEOUT, "speech_upload_timeout"));
                    }
                    return Err(recovery.final_error(error));
                }
                if failure.reached {
                    attempted.push(language_set::identity(model, own.as_deref()));
                }
                eprintln!(
                    "clarp-host: {model} did not hear a clip, the next engine is asked: {}",
                    error.word()
                );
            }
        }
    }
    Err(engine_failure(Failure::Failed, "no engine heard the clip").told())
}

pub(super) async fn chat_attempt(
    app: &App,
    ears: &Arc<Ears>,
    model: &str,
    language: &str,
    listen_for: &str,
    clip: (&axum::body::Bytes, &str),
    (more, upload): (bool, Option<RecordingUpload>),
) -> (Result<Heard, AttemptError>, Observation) {
    let started = app
        .capture
        .settings()
        .allows("transcript")
        .then(std::time::Instant::now);
    let mut observed = Observation::default();
    observed.request_speakers = matches!(upload, Some(RecordingUpload::Whole { .. }));
    let result = ears
        .try_hearing(model, language, listen_for, clip, &mut observed, more)
        .await;
    app.capture.transcription(
        app.clock.now_ms(),
        result.as_ref().err().map(AttemptError::health_word),
        clip.0.len(),
        started,
    );
    (result, observed)
}

struct SetFallback<'a> {
    from: &'a str,
    selected: &'a str,
    attempted: &'a [language_set::Engine<'a>],
    own: Option<&'a str>,
}

pub(super) fn local_language_support(model: Option<&str>) -> language_set::Own<'_> {
    match model {
        None => language_set::Own::Off,
        Some(id) if id.ends_with(':') => language_set::Own::Unavailable,
        Some(id) => language_set::Own::Model {
            id,
            languages: heard::inventory::CATALOG
                .iter()
                .find(|model| model.id() == id)
                .map_or(&[], |model| model.languages()),
        },
    }
}

async fn hear_language_set(
    app: &App,
    ears: &Arc<Ears>,
    plan: SetFallback<'_>,
    language: &str,
    listen_for: &str,
    clip: (&axum::body::Bytes, &str),
) -> Result<(Heard, Option<Value>), Told> {
    let codes: Vec<&str> = language.split(',').collect();
    let selected = language_set::selected(plan.selected, |provider| {
        if clarp_heard::is_gemini_transcribe_model(plan.selected) {
            ears.has_gemini()
        } else {
            ears.has(provider)
        }
    });
    let own = local_language_support(plan.own);
    let refused = |reasons: &[String]| {
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            language_set::refusal(plan.from, &codes, reasons),
        )
    };
    let rejected = language_set::identity(plan.from, plan.own);
    match language_set::fallback(rejected, selected, plan.attempted, own, &codes) {
        language_set::Fallback::Hosted(target) => {
            let (result, observed) =
                chat_attempt(app, ears, target, language, listen_for, clip, (false, None)).await;
            let heard = result.map_err(AttemptError::told)?;
            Ok((
                heard,
                Some(language_set::receipt(
                    plan.from,
                    target,
                    observed.handed.as_deref(),
                )),
            ))
        }
        language_set::Fallback::Own(mut reasons) => {
            let target = "server-default";
            let (result, _) =
                chat_attempt(app, ears, target, language, listen_for, clip, (false, None)).await;
            match result.map_err(AttemptError::told) {
                Ok(heard) => Ok((heard, Some(language_set::receipt(plan.from, target, None)))),
                Err((status, body))
                    if matches!(
                        status,
                        StatusCode::SERVICE_UNAVAILABLE | StatusCode::TOO_MANY_REQUESTS
                    ) =>
                {
                    Err((status, body))
                }
                Err((_, body)) => {
                    eprintln!(
                        "clarp-host: the own transcription engine failed: {}",
                        body["error"]
                    );
                    reasons.push(language_set::OWN_FAILED.into());
                    Err(refused(&reasons))
                }
            }
        }
        language_set::Fallback::Refused(reasons) => Err(refused(&reasons)),
    }
}
