//! HTTP endpoints and provider/capability projection for speech transcription.

use super::*;
mod upload;

pub(super) fn refuse(status: StatusCode, why: impl Into<String>) -> Told {
    (status, json!({ "error": why.into() }))
}

/// The names an engine is asked to listen for: what the agents on this Host are called.
/// `POST /transcribe`: a clip of speech is the body. Headers say which engine the app asks
/// for (`X-Transcription-Model`), what the job is called (`X-Transcription-ID`) and whether
/// it was said hands-free (`X-Hands-Free`). Answered with the text and the trace the
/// message will travel under when the app sends it.
async fn transcribe(State(app): State<App>, request: Request) -> Response {
    match heard_in(&app, request).await {
        Ok(answer) => Json(answer).into_response(),
        Err(((status, why), retained_trace)) => {
            let mut response = (status, Json(why)).into_response();
            if let Some(trace) = retained_trace
                && let Ok(val) = axum::http::HeaderValue::from_str(&trace)
            {
                response.headers_mut().insert("x-retained-clip-trace", val);
            }
            response
        }
    }
}

pub(crate) use clarp_heard::CLOUD_EARS_OFF;
/// The chat a client says a recording is for.
use clarp_heard::NAMED_CHAT;

/// Whether the agent of this session keeps its conversation off cloud speech: what is said
/// to it is heard only by an engine of this Host's own.
pub(crate) fn hears_locally_only(directory: &crate::fleet::Directory, session: &str) -> bool {
    directory
        .named(session)
        .is_some_and(|member| !member.record.speaks_to_cloud())
}

async fn heard_in(app: &App, request: Request) -> Result<Value, (Told, Option<String>)> {
    let no_clip = |err: Told| (err, None);
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    let uid = clarp_heard::extract_utterance_id(
        &header_text(headers, "x-utterance-id"),
        &header_text(headers, "x-transcription-id"),
    );
    let client_ts = clarp_heard::parse_client_ts(&header_text(headers, "x-client-ts"));
    // A piece of a recording is no utterance, whole or broken.
    let of_a_janitor = app
        .fleet
        .directory()
        .janitor(header_text(headers, NAMED_CHAT).trim())
        .is_some();
    let corrupt = |detail: Value| {
        if !of_a_janitor {
            crate::voice_timeline::record(
                app,
                "corrupt",
                clarp_heard::build_corrupt_timeline_payload(&uid, client_ts, detail),
            );
        }
    };
    let length = match clarp_heard::parse_content_length(
        &header_text(headers, "content-length"),
        heard::LARGEST_CLIP,
    ) {
        clarp_heard::ContentLengthOutcome::Valid(length) => length,
        clarp_heard::ContentLengthOutcome::Invalid(
            clarp_heard::AudioSizeError::BadContentLength,
        ) => {
            corrupt(json!({"reasons":["bad_content_length"]}));
            return Err(no_clip(refuse(StatusCode::BAD_REQUEST, heard::BAD_SIZE)));
        }
        clarp_heard::ContentLengthOutcome::Invalid(clarp_heard::AudioSizeError::OutOfRange(n)) => {
            corrupt(json!({"reasons":["bad_size"],"bytes":n}));
            return Err(no_clip(refuse(StatusCode::BAD_REQUEST, heard::BAD_SIZE)));
        }
    };
    let audio = axum::body::to_bytes(body, length).await.map_err(|_| {
        corrupt(json!({"reasons":["upload_read_error"],"expected":length}));
        no_clip(refuse(
            StatusCode::REQUEST_TIMEOUT,
            "incomplete audio upload",
        ))
    })?;
    if audio.len() != length {
        corrupt(json!({"reasons":["incomplete_upload"],"expected":length,"received":audio.len()}));
        return Err(no_clip(refuse(
            StatusCode::REQUEST_TIMEOUT,
            "incomplete audio upload",
        )));
    }
    let requested = header_text(headers, "x-transcription-model");
    let content_type = clarp_heard::normalize_content_type(&header_text(headers, "content-type"));
    let hands_free = heard::truthy(Some(&header_text(headers, "x-hands-free")));
    let job = heard::job_id(Some(&header_text(headers, "x-transcription-id")))
        .map_err(|why| no_clip(refuse(StatusCode::BAD_REQUEST, why)))?;
    let scope = if headers.contains_key("x-clarp-call-id") {
        use crate::edge::Principal;
        let owner = match parts.extensions.get::<Principal>() {
            Some(Principal::Device { device_id, .. }) => device_id.as_str(),
            Some(Principal::Administrator) if app.config.auth_token.is_empty() => "",
            // An agent takes part in a call as every call route has it: as the administrator.
            Some(Principal::Administrator | Principal::Tools) => clarp_kernel::calls::ADMINISTRATOR,
            None => {
                return Err(no_clip(refuse(
                    StatusCode::UNAUTHORIZED,
                    "authentication required",
                )));
            }
        };
        let id = header_text(headers, "x-clarp-call-id");
        let session = header_text(headers, "x-transcription-session");
        let scope = app
            .calls
            .ask(app, |calls, at, _, _| {
                let found = calls.record(clarp_kernel::python::strip(&id));
                let draining = found.map_or(&[][..], |(_, call)| call.draining(at.now_ms));
                let record = found.map(|(owner, call)| (owner, call.told(at.now_ms)));
                clarp_kernel::call_transcription::scope(
                    owner,
                    at.host_id,
                    &id,
                    &session,
                    record.as_ref().map(|(o, c)| (*o, c)),
                    draining,
                )
            })
            .await
            .map_err(|e| no_clip(refuse(StatusCode::SERVICE_UNAVAILABLE, e.0)))?
            .map_err(|e| {
                no_clip((
                    StatusCode::from_u16(e.status).unwrap_or(StatusCode::CONFLICT),
                    e.body,
                ))
            })?;
        Some(scope)
    } else {
        None
    };

    // The same job is answered once at a time: a request that comes again while the first
    // is still being heard waits for it, and is then given what the first was given.
    let ears = app.ears.clone();
    let turn = ears.turn_for(&job);
    let _held = match &turn {
        Some(turn) => Some(turn.lock().await),
        None => None,
    };
    let trace = ids::hex(8);
    let began = std::time::Instant::now();
    let received_at = app.clock.now_ms();
    let directory = app.fleet.directory();
    // The chat a recording is for: the one the client names, else the one it last opened,
    // else the focus every client shares (`clarp_kernel::heard::transcription_session`). A
    // call's clip is its call's; what a client opened is read only for a clip that names no
    // chat the Host has.
    // A janitor is named for a recording it writes down: heard with the Host's engines and the
    // janitor's own languages, and said to nobody. It is never the chat last opened.
    let known = |name: &str| directory.named(name).is_some();
    let target = if scope.is_some() {
        String::new()
    } else {
        let named = header_text(headers, NAMED_CHAT);
        match heard::transcription_session(&named, "", |name| directory.anyone(name).is_some()) {
            none if none.is_empty() => {
                let who = parts
                    .extensions
                    .get::<crate::edge::Principal>()
                    .map(|principal| crate::edge::principal_name(app, principal))
                    .unwrap_or_default();
                let last = crate::edge::last_opened(app, &who).await;
                heard::transcription_session("", &last, known)
            }
            named => named,
        }
    };
    let recorded_for = match target.as_str() {
        "" => directory
            .focus
            .as_deref()
            .and_then(|id| directory.named(id)),
        target => directory.anyone(target),
    };
    let written_down = recorded_for.is_some_and(|member| member.record.is_janitor);
    let session = scope
        .as_ref()
        .map(|s| s.session.as_str())
        .or_else(|| recorded_for.map(|m| m.record.session.as_str()))
        .unwrap_or("");

    if let Some(member) = directory.named(session) {
        app.calls.words_came(&member.record.agent_id);
    }

    // Durably save raw audio BEFORE any routing plan or STT engine runs so a recording
    // can never be lost on upstream billing/auth/network errors, conflicts, or crashes.
    // A janitor has the recording it writes down; its pieces would push out the user's clips.
    if !written_down {
        let root = app.config.data_dir.clone();
        let pre_audio = audio.clone();
        let pre_trace = trace.clone();
        let pre_kind = content_type.clone();
        let pre_session = session.to_string();
        let pre_model = requested.clone();
        let pre_uid = uid.clone();
        let pre_job = job.clone();
        let saved = tokio::task::spawn_blocking(move || {
            crate::vocabulary::audio::retain(
                &root,
                crate::vocabulary::audio::Clip {
                    trace: &pre_trace,
                    data: &pre_audio,
                    kind: &pre_kind,
                    session: &pre_session,
                    run: 0,
                    model: &pre_model,
                    utterance_id: (!pre_uid.is_empty()).then_some(pre_uid.as_str()),
                    job_id: (!pre_job.is_empty()).then_some(pre_job.as_str()),
                },
                received_at,
            )
        })
        .await;
        match saved {
            Ok(Ok(())) => {}
            Ok(Err(why)) => {
                eprintln!("clarp-host: failed to pre-retain raw audio clip {trace}: {why}");
            }
            Err(why) => {
                eprintln!("clarp-host: failed to pre-retain raw audio clip {trace}: {why}");
            }
        }
    }

    let retain_failed = |err: Told| -> (Told, Option<String>) {
        if written_down {
            return (err, None);
        }
        eprintln!(
            "clarp-host: transcription failed (status={}); raw clip retained at data/heard/{trace}.clip (session={session}, utterance_id={uid})",
            err.0.as_u16()
        );
        (err, Some(trace.clone()))
    };

    let upload = upload::plan(
        app,
        &directory,
        &parts,
        session,
        &requested,
        scope.is_some(),
    )
    .await
    .map_err(retain_failed)?;
    let personal = upload.is_none();
    // A managed retry cannot replay a different agent's cached transcript.
    let scoped_model = if personal {
        requested.clone()
    } else {
        format!("organization\0{session}\0{requested}")
    };
    let fingerprint = heard::scoped_fingerprint(
        &audio,
        &content_type,
        &scoped_model,
        hands_free,
        scope.as_ref(),
    );

    if !job.is_empty() {
        let (asked, named, print) = (ears.clone(), job.clone(), fingerprint.clone());
        let before = tokio::task::spawn_blocking(move || asked.answered(&named, &print)).await;
        match before {
            Ok(Ok(Some(answer))) => {
                // Idempotent replay of an already-completed job: drop this duplicate pre-save.
                let root = app.config.data_dir.clone();
                let dup_trace = trace.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    crate::vocabulary::audio::remove(&root, &dup_trace)
                })
                .await;
                if !written_down {
                    crate::voice_timeline::record(
                        app,
                        "retry",
                        clarp_heard::build_retry_timeline_payload(
                            &uid,
                            client_ts,
                            &answer,
                            length,
                            &content_type,
                        ),
                    );
                }
                return Ok(heard::again(answer));
            }
            Ok(Err(why)) => return Err(retain_failed(refuse(StatusCode::CONFLICT, why))),
            Ok(Ok(None)) | Err(_) => {}
        }
    }

    let failed = |err: Told| {
        let details = match err.0 {
            StatusCode::TOO_MANY_REQUESTS => Failure::Busy.voice_detail(),
            StatusCode::UNPROCESSABLE_ENTITY if err.1["error"] == language_set::UNSUPPORTED => {
                Some(json!({"message":language_set::UNSUPPORTED,"stage":"stt"}))
            }
            StatusCode::PAYMENT_REQUIRED | StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                let message = err.1["error"]
                    .as_str()
                    .unwrap_or_else(|| Failure::Failed.client_words().1);
                Some(json!({"message":message,"stage":"stt"}))
            }
            StatusCode::INTERNAL_SERVER_ERROR => Failure::Failed.voice_detail(),
            _ => None,
        };
        if let Some(detail) = details
            && !written_down
        {
            crate::voice_timeline::record(
                app,
                "error",
                json!({"utterance_id":uid,"client_ts":client_ts,"detail":detail}),
            );
        }
        retain_failed(err)
    };
    let (said, report, run_id, engine_fallback) = if let Some(upload) = upload {
        let (said, report) = upload
            .hear(app, &audio, &content_type)
            .await
            .map_err(failed)?;
        (said, Some(report), 0, None)
    } else if scope.is_some() {
        let (said, report, id) =
            call::hear(app, session, &requested, &trace, (&audio, &content_type))
                .await
                .map_err(failed)?;
        (said, Some(report), id, None)
    } else {
        let (own, language) = spoken_to(&directory, recorded_for, &ears.language);
        let long = if own.is_empty() {
            ears.long_model(&directory, &audio, &content_type).await
        } else {
            ""
        };
        let plan = ears.order(&requested, &own, &directory, long);
        let selected = &plan.order.model;
        // What others say on a recording is no word of the user's to learn from.
        let learnt_from = (!written_down).then_some(trace.as_str());
        let (audit, id) = crate::vocabulary::compile(app, session, selected, learnt_from)
            .await
            .unwrap_or_default();
        let local_only = recorded_for.is_some_and(|member| !member.record.speaks_to_cloud());
        let (said, fallback) = hear_chat(
            app,
            &ears,
            (&plan, local_only),
            session,
            &language,
            audit["payload"].as_str().unwrap_or(""),
            (&audio, &content_type),
        )
        .await
        .map_err(failed)?;
        (said, None, id, fallback)
    };
    let model_used = engine_fallback
        .as_ref()
        .and_then(|r| r["to"].as_str())
        .unwrap_or(&requested);
    let retained_model = report
        .as_ref()
        .and_then(|r| r["effective_engine"].as_str())
        .unwrap_or(model_used)
        .to_string();
    // Keep trimmed speech text filtered by STT no_speech_prob and VAD;
    // no phrase blocklist or cheap-model junk judge.
    let joined = heard::joined(&said.segments);
    let text = heard::kept(&joined);
    let mut answer = heard::answer(&text, &trace, hands_free);
    // Words that a model reads as an answer to an agent whose hand is up, and nothing more, are
    // no message: the app is told, and sends nothing.
    if !text.is_empty()
        && !written_down
        && crate::voice::herald_answer::taken(app, &text, recorded_for.map(|member| &**member))
            .await
    {
        answer["herald_consumed"] = json!(true);
    }
    let duration = clarp_heard::format_duration_ms(said.seconds);
    let model_label = clarp_heard::effective_model_label(
        if personal {
            &requested
        } else {
            &retained_model
        },
        engine_fallback.as_ref().and_then(|r| r["to"].as_str()),
    );
    // A recording's words are in its transcript, and are no utterance on the voice timeline.
    if !written_down {
        crate::voice_timeline::record(
            app,
            "transcript",
            clarp_heard::build_transcript_timeline_payload(
                session,
                &trace,
                &uid,
                client_ts,
                duration,
                &text,
                length,
                &content_type,
                hands_free,
                &answer,
                model_label,
            ),
        );
        crate::voice_timeline::metrics(
            app,
            audio.clone(),
            &content_type,
            session,
            &trace,
            &uid,
            text.trim().is_empty(),
        );
    }
    if run_id > 0 {
        let finished = app
            .ears
            .vocab
            .finish(
                &app.fleet,
                run_id,
                text.clone(),
                began.elapsed().as_millis() as i64,
                report.as_ref(),
            )
            .await;
        if let Err((_, why)) = finished {
            app.fleet.unkept("vocabulary run", &why);
        }
        answer["vocab_run_id"] = json!(run_id);
    }
    if let Some(report) = report {
        answer["stt"] = report;
    }
    if let Some(fallback) = engine_fallback {
        answer["engine_fallback"] = fallback;
    }
    if !job.is_empty() {
        let (keeps, kept, keep_job) = (ears.clone(), answer.clone(), job.clone());
        let done =
            tokio::task::spawn_blocking(move || keeps.keep(&keep_job, &fingerprint, &kept)).await;
        if !matches!(done, Ok(Ok(()))) {
            eprintln!("clarp-host: the answer to a clip could not be kept");
            let not_kept = "transcription result persistence failed";
            return Err(retain_failed(refuse(
                StatusCode::INTERNAL_SERVER_ERROR,
                not_kept,
            )));
        }
    }
    let retain_enabled = crate::vocabulary::audio::enabled(&app.fleet.directory());
    let empty_text = text.trim().is_empty();
    let root = app.config.data_dir.clone();
    if written_down {
        // Nothing was kept of it.
    } else if retain_enabled || empty_text {
        if !retain_enabled && empty_text {
            eprintln!(
                "clarp-host: empty/unheard transcript; raw clip retained at data/heard/{trace}.clip (session={session}, utterance_id={uid})"
            );
        }
        let (trace, model, session, uid, job_id) = (
            trace.clone(),
            retained_model,
            session.to_string(),
            uid.clone(),
            job.clone(),
        );
        let _ = tokio::task::spawn_blocking(move || {
            crate::vocabulary::audio::retain(
                &root,
                crate::vocabulary::audio::Clip {
                    trace: &trace,
                    data: &audio,
                    kind: &content_type,
                    session: &session,
                    run: run_id,
                    model: &model,
                    utterance_id: (!uid.is_empty()).then_some(uid.as_str()),
                    job_id: (!job_id.is_empty()).then_some(job_id.as_str()),
                },
                received_at,
            )
        })
        .await;
    } else {
        let cleanup_trace = trace.clone();
        let _ = tokio::task::spawn_blocking(move || {
            crate::vocabulary::audio::remove(&root, &cleanup_trace)
        })
        .await;
    }
    Ok(answer)
}

/// Use one upload and the ordinary kernel plan. R152 only takes over after the last
/// planned attempt refuses the language set, including when a prior provider failed.
async fn hear_chat(
    app: &App,
    ears: &Arc<Ears>,
    (plan, local_only): (&ChatPlan, bool),
    session: &str,
    language: &str,
    listen_for: &str,
    clip: (&axum::body::Bytes, &str),
) -> Result<(Heard, Option<Value>), Told> {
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
    let mut order = engine_order::ChatOrder::new(order);
    let mut attempted = Vec::new();
    while let Some((model, has_fallback)) = order.attempt() {
        let (result, observed) =
            chat_attempt(app, ears, model, language, listen_for, clip, has_fallback).await;
        let error = match result {
            Ok(heard) => return Ok((heard, None)),
            Err(error) => error,
        };
        let failure = order.failed(model, observed.sent());
        for (engine, provider) in failure.skipped {
            eprintln!(
                "clarp-host: sttEngineRepeatSkipped {}",
                engine_order::provider_already_had(session, engine, provider)
            );
        }
        let more = failure.has_fallback;
        match error {
            AttemptError::LanguageSet if !more => {
                let fallback = SetFallback {
                    from: model,
                    selected: &plan.selected,
                    attempted: &attempted,
                    own: own.as_deref(),
                };
                return hear_language_set(app, ears, fallback, language, listen_for, clip).await;
            }
            error => {
                if !more {
                    return Err(error.told());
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

async fn chat_attempt(
    app: &App,
    ears: &Arc<Ears>,
    model: &str,
    language: &str,
    listen_for: &str,
    clip: (&axum::body::Bytes, &str),
    more: bool,
) -> (Result<Heard, AttemptError>, Observation) {
    let started = app
        .capture
        .settings()
        .allows("transcript")
        .then(std::time::Instant::now);
    let mut observed = Observation::default();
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
    let own = match plan.own {
        None => language_set::Own::Off,
        Some(id) if id.ends_with(':') => language_set::Own::Unavailable,
        Some(id) => language_set::Own::Model {
            id,
            languages: heard::inventory::CATALOG
                .iter()
                .find(|model| model.id() == id)
                .map_or(&[], |model| model.languages()),
        },
    };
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
                chat_attempt(app, ears, target, language, listen_for, clip, false).await;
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
                chat_attempt(app, ears, target, language, listen_for, clip, false).await;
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

mod settings;
use settings::spoken_to;
pub(in crate::heard) use settings::{
    capabilities_value, long_form_threshold, set_providers, set_providers_map, status_value,
    vocabulary_budgets_value,
};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/transcribe", post(transcribe))
        .route(
            "/transcribe/live",
            axum::routing::get(super::live::transcribe_live),
        )
        .route(
            "/transcription/discover",
            axum::routing::get(super::discover::discover_route),
        )
        .route(
            "/transcription-models/install",
            post(install::install_model),
        )
        .route(
            "/transcription-models/remove",
            post(inventory::remove_model),
        )
        .merge(super::port::settings_routes_for::<App>())
}

/// A saved clip has no chat, active speaker, call, retention job or herald answer.
/// Use the same engines and repeat suppression as dictation, without those effects.
pub(crate) async fn recording(
    app: &App,
    audio: axum::body::Bytes,
    kind: &str,
) -> Result<(String, String, Vec<(usize, String)>), &'static str> {
    use crate::voice::organization::{self, Route};
    let ears = &app.ears;
    let directory = app.fleet.directory();
    let contact = clarp_kernel::janitors::own_id(clarp_kernel::janitors::RECORDING_REVIEW)
        .and_then(|id| directory.anyone(id));
    let (chosen, language) = spoken_to(&directory, contact, &ears.language);
    let selected = directory
        .setting(ENGINE_KEY)
        .is_some_and(clarp_kernel::voice_profile::local_input);
    let local_only = match app.mouth.speech_route(None) {
        Route::Unavailable => return Err("speech_policy_unavailable"),
        Route::Managed(endpoint) if !selected => {
            let heard = endpoint
                .transcribe(audio, kind.to_owned())
                .await
                .map_err(|_| "managed_speech_unavailable")?;
            return Ok((
                organization::ENGINE.into(),
                heard::joined(&heard.segments),
                vec![],
            ));
        }
        Route::Managed(_) | Route::LocalOnly => true,
        Route::Personal => false,
    };
    let long = ears.long_model(&directory, &audio, kind).await;
    let mut plan = ears.order("", &[], &directory, long);
    if let Some(first) = plan.order.escalated_from.take() {
        plan.order.fallbacks.push(first);
    }
    if let Some(local) = ears.own_id() {
        plan.order.fallbacks.push(local);
    }
    // A key alone never authorizes sending this recording to a new provider.
    // Fall back through the contact's explicitly chosen speech engines and local inventory.
    plan.order.fallbacks.extend(chosen);
    let inventory = ears.inventory.models();
    plan.order.fallbacks.extend(
        inventory
            .iter()
            .filter_map(|m| m["id"].as_str().map(str::to_owned)),
    );
    let own = ears.own_id();
    let (mut order, _) = plan.order.chat_order(own.as_deref());
    if local_only {
        clarp_heard::filter_local_only_order(&mut order, own.is_some(), heard::is_cloud)
            .map_err(|_| "local_speech_unavailable")?;
    }
    let mut order = engine_order::ChatOrder::new(order);
    while let Some((engine, more)) = order.attempt() {
        let (result, observation) =
            chat_attempt(app, ears, engine, &language, "", (&audio, kind), more).await;
        if let Ok(said) = result {
            let name = if engine.is_empty() {
                own.as_deref().unwrap_or("local")
            } else {
                engine
            };
            return Ok((
                name.to_owned(),
                heard::joined(&said.segments),
                observation.speaker_segments,
            ));
        }
        order.failed(engine, observation.sent());
    }
    Err("speech_unavailable")
}
