//! A validated call clip uses one fleet settings snapshot for all its attempts.
use super::*;
use clarp_kernel::call_transcription::{self as rules, Policy, Resolved};

pub(super) fn policy(app: &App, directory: &Directory) -> Policy {
    Policy::read(
        directory.setting(rules::LANGUAGES).unwrap_or(""),
        directory.setting(rules::ENGINES).unwrap_or(""),
        &app.ears.default_engine(directory),
        &format!("{OWN_PROVIDER}:{}", app.config.whisper_model),
    )
}
fn resolve(
    app: &App,
    directory: &Directory,
    policy: &Policy,
    session: &str,
    requested: &str,
) -> Resolved {
    let member = directory
        .members
        .iter()
        .find(|m| m.record.session == session);
    let name = member.map_or("", |m| m.record.persona.as_str());
    let who = Who {
        agent_id: member.map_or("", |m| m.record.agent_id.as_str()),
        name,
        persona: name,
        session,
    };
    let langs = languages::languages(directory.setting(languages::AGENT_LANGUAGES_KEY));
    let models = languages::stored(directory.setting(languages::AGENT_ENGINES_KEY));
    let own = languages::of_agent(&models, who)
        .map(languages::engines)
        .unwrap_or_default();
    let global = languages::selected(
        directory.setting(languages::LANGUAGE_KEY),
        &app.ears.language,
    );
    let mut resolved = policy.resolve(languages::of_agent(&langs, who), &own, &global, requested);
    if resolved.fields["engines"]["source"] == "global"
        && app.ears.inventory.path(&policy.global).is_some()
    {
        resolved.order = vec![policy.global.clone()];
        resolved.fields["engines"]["value"] = json!([policy.global]);
    }
    if resolved.fields["engines"]["source"] == "global" {
        let defaults = app.ears.defaults(directory);
        if defaults.len() > 1 {
            resolved.fields["engines"]["value"] = json!(defaults);
            resolved.order = defaults;
        }
    }
    resolved
}
pub(crate) fn project(app: &App, calls: &clarp_kernel::calls::Calls, mut answer: Value) -> Value {
    let call = &answer["call"];
    if call["state"] != "live" {
        return answer;
    }
    let directory = app.fleet.directory();
    let policy = policy(app, &directory);
    let listen = call["call_id"]
        .as_str()
        .and_then(|id| calls.record(id))
        .and_then(|(_, record)| record.ring())
        .is_some_and(|r| r["opening_mode"] == "listen_first");
    let participants = call["participants"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| {
            let session = p["session"].as_str()?;
            Some((
                session.into(),
                resolve(app, &directory, &policy, session, ""),
            ))
        });
    if let Some(view) = rules::participants_view(&policy, true, listen, participants) {
        answer["call"]["transcription"] = view;
    }
    answer
}
pub(super) async fn hear(
    app: &App,
    session: &str,
    requested: &str,
    trace: &str,
    clip: (&axum::body::Bytes, &str),
) -> Result<(Heard, Value, i64), Told> {
    if !app.ears.available() {
        return Err(disabled_response(DisabledReason::NoEnginesConfigured));
    }
    let directory = app.fleet.directory();
    let policy = policy(app, &directory);
    if !policy.error.is_empty() {
        let engines: Vec<_> = policy
            .engines
            .iter()
            .map(|model| rules::concrete(model, &policy.local))
            .collect();
        return Err((
            StatusCode::CONFLICT,
            json!({"ok":false,"error":"call policy invalid","call_policy_error":policy.error,"language":policy.language,"engines":engines,"attempts":[]}),
        ));
    }
    let mut resolved = resolve(app, &directory, &policy, session, requested);
    if resolved.allows_long_model() {
        let long = app.ears.long_model(&directory, clip.0, clip.1).await;
        resolved.use_long_model(long);
    }
    let language = resolved.fields["language"]["value"].as_str().unwrap_or("");
    let mut steps = rules::plan(
        &resolved.order,
        policy.configured().then_some(language),
        &policy.local,
    );
    let mut report = rules::Attempts::new(&resolved);
    let mut recovery = problems::Recovery::default();
    let language_chosen = resolved.fields["language"]["source"] != "global"
        || app.config.speech_language_chosen
        || !languages::selected(directory.setting(languages::LANGUAGE_KEY), "").is_empty();
    // A call with an agent whose conversation stays off cloud speech is heard by this Host's
    // own engine, or by none.
    let local_only = super::hears_locally_only(&directory, session);
    // Select before looking ahead. A disabled provider cannot stand in
    // for a local model that is still loading (503).
    if local_only {
        for step in steps
            .iter_mut()
            .filter(|step| heard::is_cloud(&step.engine))
        {
            step.skip = Some("cloud_speech_off");
        }
    }
    if resolved.fields["engines"]["source"] == "global" {
        for step in steps.iter_mut().skip(1) {
            if heard::inventory::is_local_model(&step.engine)
                && !super::routes::compatible(&step.engine, language_chosen.then_some(language))
            {
                step.skip = Some("language_incompatible");
            } else if step.skip.is_none() && heard::inventory::is_local_model(&step.engine) {
                let hot = if app.ears.own_id().as_ref() == Some(&step.engine) {
                    app.ears.ready()
                } else {
                    app.ears.variants.ready_model().as_ref() == Some(&step.engine)
                };
                // With cloud speech disabled, local is the primary, not a standby.
                if !hot && !local_only {
                    step.skip = Some("local_not_ready");
                }
            }
        }
    }
    // The plan for this clip is frozen. A warm-up can benefit the next
    // sentence, but must never hold the current one behind a model load.
    let mut cold = steps.iter().find(|s| s.skip == Some("local_not_ready"));
    let mut contacted = engine_order::Contacts::default();
    let (audit, run_id) = if let Some(selected) = steps.iter().find(|step| step.skip.is_none()) {
        crate::vocabulary::compile(app, session, &selected.engine, Some(trace))
            .await
            .unwrap_or_default()
    } else {
        (Value::Null, 0)
    };
    let listen_for = audit["payload"].as_str().unwrap_or("");
    let mut retry = false;
    for (i, step) in steps.iter().enumerate() {
        if let Some(reason) = step.skip_reason(&contacted) {
            report.skipped(&step.engine, reason);
            continue;
        }
        let began = std::time::Instant::now();
        let mut observed = Observation::default();
        let model = if step.local_default && resolved.fields["engines"]["source"] != "device" {
            ""
        } else {
            &resolved.order[i]
        };
        let lang = step
            .language
            .as_ref()
            .and_then(|v| v.as_deref())
            .unwrap_or(language);
        let later = &steps[i + 1..];
        let result = app
            .ears
            .try_hearing(
                model,
                lang,
                listen_for,
                clip,
                &mut observed,
                rules::has_runnable_step(later, &contacted),
            )
            .await;
        observed.record_retry(&mut retry);
        app.capture.transcription(
            app.clock.now_ms(),
            result.as_ref().err().map(AttemptError::health_word),
            clip.0.len(),
            Some(began),
        );
        let elapsed = began.elapsed().as_millis() as u64;
        let handed = observed.handed.as_deref();
        match result {
            Ok(said) => {
                if i > 0 {
                    recovery.heard(app, session, &step.engine, &said).await;
                }
                report.heard(&step.engine, handed, elapsed, step.adapted == Some(true));
                let mut receipt = report.finish();
                if i > 0 && heard::inventory::is_local_model(&step.engine) {
                    receipt["local_fallback"] = json!(true);
                    receipt["backup_for"] = json!(steps.first().map(|s| &s.engine));
                }
                return Ok((said, receipt, run_id));
            }
            Err(error) => {
                if let Some(backup) = cold.take() {
                    app.ears.warm_backup(&backup.engine);
                }
                recovery.failed(&step.engine, &error);
                let reason = error.word();
                report.failed(&step.engine, handed, elapsed, reason);
                contacted.failed(&step.engine, observed.sent());
                if !rules::has_runnable_step(later, &contacted) {
                    report.skip_remaining(later, &contacted);
                    if !local_only
                        && resolved.fields["engines"]["source"] != "device"
                        && steps.iter().all(|s| heard::is_cloud(&s.engine))
                        && let Some(local) = super::routes::ready_local(
                            &app.ears,
                            language_chosen.then_some(language),
                            true,
                        )
                    {
                        let began = std::time::Instant::now();
                        let mut observed = Observation::default();
                        let answer = app
                            .ears
                            .try_hearing(&local, language, listen_for, clip, &mut observed, false)
                            .await;
                        let elapsed = began.elapsed().as_millis() as u64;
                        let handed = observed.handed.as_deref();
                        match answer {
                            Ok(said) => {
                                report.heard(&local, handed, elapsed, false);
                                let mut receipt = report.finish();
                                receipt["local_fallback"] = json!(true);
                                receipt["backup_for"] = json!(steps.first().map(|s| &s.engine));
                                recovery.heard(app, session, &local, &said).await;
                                return Ok((said, receipt, run_id));
                            }
                            Err(failure) => report.failed(&local, handed, elapsed, failure.word()),
                        }
                    }
                    let (status, mut body) = recovery.final_error(error);
                    if status == StatusCode::INTERNAL_SERVER_ERROR {
                        body["stt"] = report.finish();
                    }
                    return Err((status, body));
                }
            }
        }
    }
    if local_only {
        return Err((
            StatusCode::CONFLICT,
            json!({"ok":false,"error":super::CLOUD_EARS_OFF,"attempts":report.finish()["attempts"]}),
        ));
    }
    Err((
        StatusCode::CONFLICT,
        json!({"ok":false,"error":"no compatible engine","language":language,"engines":steps.iter().map(|step|&step.engine).collect::<Vec<_>>(),"attempts":report.finish()["attempts"]}),
    ))
}
