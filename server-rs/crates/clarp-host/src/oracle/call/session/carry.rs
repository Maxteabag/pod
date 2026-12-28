use super::*;
use futures_util::FutureExt;

/// Carries one call on its socket, from the voice's first word to the end, and lets the
/// thread and the voice go as a call is to leave them.
fn stop_channel(app: &App, call: &Call) -> mpsc::UnboundedReceiver<()> {
    let (stops, stopped) = mpsc::unbounded_channel();
    app.oracle.calls.runs(&call.owner, stops);
    stopped
}

pub(in crate::oracle::call) async fn carried(app: &App, line: Line, voice: Upstream, call: Call) {
    // A relay may discard optional upgrade headers. Switch PCM only after
    // the in-band acknowledgement on this particular connection.
    if call.binary_audio {
        line.tell(Told::Text(pcm::READY.into())).await;
    }
    let stopped = stop_channel(app, &call);
    let Some(prepared) = Prepared::read(app, &call).await else {
        line.tell(Told::Close(ENDED_WELL, String::new())).await;
        return;
    };
    carry(app, line, voice, call, prepared, stopped).await;
}

pub(in crate::oracle::call) async fn carried_webrtc(
    app: &App,
    line: Line,
    voice: Upstream,
    call: Call,
    prepared: Prepared,
) {
    let stopped = stop_channel(app, &call);
    carry(app, line, voice, call, prepared, stopped).await;
}

/// What the phone sent before it left without a word is heard before the voice is told that
/// the call is over. `false`: the voice does not take it.
async fn left_unheard(session: &mut Session<'_>, line: &mut Line, voice: &mut Upstream) -> bool {
    let by = Instant::now() + VOICE_ENDS_WITHIN;
    while !session.machine.closing()
        && let Some(Some(frame)) = line.heard().now_or_never()
    {
        if session.retired.discard(&frame) {
            continue;
        }
        let Some(text) = pcm::incoming(frame, session.call.binary_audio) else {
            continue;
        };
        let now = session.now();
        session.machine.phone(&text, &mut session.said, now);
        for output in std::mem::take(&mut session.said.0) {
            let Output::Voice(event) = output else {
                continue;
            };
            if event["type"] != "session.input_audio.append" {
                continue;
            }
            let sent = tokio::time::timeout_at(by, voice.send(session.app, event)).await;
            if !matches!(sent, Ok(Ok(()))) {
                return false;
            }
        }
    }
    true
}

/// The user hung up, or their phone is gone, and the voice may not have said yet what they
/// said last. A voice that commits what it hears is given the sound that is left and is waited
/// for, within a time of its own ([`Upstream::drains_until`]). Its words are kept with the
/// talk, and a phone that is still there is told them; nothing else comes of them.
async fn last_words(session: &mut Session<'_>, line: &mut Line, voice: &mut Upstream) {
    let commits = voice.realtime_model() == Some(clarp_oracle::realtime::MODEL);
    if voice.adapted() && !commits {
        return;
    }
    let app = session.app;
    app.oracle.calls.closing(&session.call.owner);
    let takes = left_unheard(session, line, voice).await;
    if !commits || !takes {
        return;
    }
    if !session.machine.closing() {
        let now = session.now();
        let bye = r#"{"type":"session.close"}"#;
        session.machine.phone(bye, &mut session.said, now);
        session.said.0.clear();
    }
    // Once told, it is not told again: a session that is ending passes this over.
    let bye = voice.send(app, json!({"type":"session.close"}));
    if !matches!(
        tokio::time::timeout(VOICE_ENDS_WITHIN, bye).await,
        Ok(Ok(()))
    ) {
        voice.drained();
    }
    loop {
        while let Some(event) = voice.events.pop_front() {
            let now = session.now();
            session.machine.voice(&event, &mut session.said, now);
        }
        for output in std::mem::take(&mut session.said.0) {
            if let Output::Phone(event) = output {
                // A phone that is gone, or takes nothing more, is not waited for.
                let _ = line
                    .teller()
                    .try_send(pcm::outgoing(&event, session.call.binary_audio));
            }
        }
        let Some(by) = voice.drains_until() else {
            return;
        };
        let said = tokio::time::timeout_at(by, voice.socket.next()).await;
        let event = match said {
            Ok(Some(Ok(said))) if !said.is_close() => {
                match crate::oracle::upstream::provider_event(&said) {
                    Some(event) => event,
                    None => continue,
                }
            }
            // The time is up, or the voice is gone.
            _ => {
                voice.drained();
                continue;
            }
        };
        let taken = tokio::time::timeout_at(by, voice.receive(app, event)).await;
        if !matches!(taken, Ok(Ok(()))) {
            voice.drained();
        }
    }
}

async fn carry(
    app: &App,
    mut line: Line,
    mut voice: Upstream,
    call: Call,
    prepared: Prepared,
    stopped: mpsc::UnboundedReceiver<()>,
) {
    let (came, comes) = mpsc::unbounded_channel::<Came>();
    let beginning = (!voice.sideband()).then(|| {
        let mut config = prepared.beginning(
            &call,
            voice.realtime_model().unwrap_or(app.config.live_model),
        );
        if voice.live_1_2(app) {
            clarp_oracle::openai::configure_session(
                &mut config,
                &crate::oracle::live_settings(app),
                false,
            );
        }
        config
    });
    let Prepared {
        mut machine,
        languages,
        no_cues,
        ..
    } = prepared;
    if voice.live_1_2(app) {
        machine.use_live_1_2();
    }
    if voice.sideband() {
        machine.use_live_webrtc(voice.video());
    }
    let direct = call.asked.strategy != Strategy::Operator;
    if let Some(second) = voice.machine() {
        second.languages = languages.clone();
        machine.use_gemini();
    } else if let Some(model) = voice.realtime_model() {
        if model == clarp_oracle::realtime::MODEL {
            machine.use_openai_realtime();
        } else if model == clarp_kernel::oracle::MUSE_MODEL {
            machine.use_muse();
        } else {
            machine.use_elevenlabs();
        }
    }
    if no_cues || voice.sideband() {
        machine.without_earcons();
    }
    let mut session = Session {
        app,
        call: &call,
        check_input: machine.item_bound_realtime() || voice.personal_gemini() || voice.managed(),
        machine,
        began: Instant::now(),
        said: Said::default(),
        buffered: voice.adapted().then(Vec::new),
        route: None,
        pending: None,
        doing: None,
        recorded: Recorded::default(),
        came,
        unkept: false,
        saving: None,
        looking: beside::Beside::default(),
        retired: RetiredInput::default(),
        mind: mind::Mind::of(app, &call),
    };
    // From here on the call can be put through to an agent, where its phone asked for that:
    // the phone is told which call this is before anything else of it, and before the voice
    // is told that the call begins.
    let known = handoff_rules::Call {
        principal: call.owner.clone(),
        voice_session_id: call.token.clone(),
        provider_session: call.token.clone(),
        thread_id: call.thread_id.clone(),
        capable: call.asked.handoff,
        handoff_id: call.asked.handoff_id.clone(),
        held: false,
    };
    let markers = session.check_input.then(|| line.markers());
    let mut handoff_tells = handoffs::opened(app, known, markers).await;
    while let Ok(what) = handoff_tells.try_recv() {
        session.handoff(what);
    }
    if direct {
        // A phone that asked for it is told that no router is asked in this call.
        let is_internal = call.asked.contact == rules::INTERNAL_PRIMARY_SESSION;
        let mut frame = json!({
            "type": "oracle_v2.routing_mode",
            "strategy": call.asked.strategy.word(),
            "primary_contact": if is_internal { "" } else { call.asked.contact.as_str() },
            "operator_model_called": false,
        });
        if is_internal {
            frame["internal_primary"] = json!(true);
        }
        session.said.phone(frame);
    }
    if let Some(beginning) = beginning {
        session
            .said
            .voice(json!({"type":"session.start","session":beginning}));
    }
    let result = drive(
        &mut session,
        &mut line,
        &mut voice,
        stopped,
        comes,
        handoff_tells,
    )
    .await;
    // Never flush an uncertain write a second time. Release the old socket
    // promptly when the same phone is taking over.
    let mut close_socket = result.is_ok();
    let notice = voice.failure_notice(app).or_else(|| {
        if matches!(result, Err(Disconnected::Provider)) && voice.setup_expired() {
            Some(voice.timeout_notice(app))
        } else {
            None
        }
    });
    let ending = match result {
        Ok(end) => end,
        Err(Disconnected::Replaced) => Ending::Replaced,
        Err(Disconnected::PhoneBefore) => Ending::Left,
        Err(Disconnected::Phone) => Ending::VoiceGone,
        Err(Disconnected::Provider) => {
            if voice.uses_legacy_gemini_health() && voice.machine().is_some_and(|s| !s.began) {
                // Includes late setup, a stalled setup write and an early
                // provider close. Never mark an ordinary hangup unhealthy.
                app.oracle.calls.health(false);
            }
            let notice = notice.unwrap_or_else(voice_lost);
            let _ = tokio::time::timeout(
                VOICE_ENDS_WITHIN,
                line.tell(Told::Text(python::dumps_ascii(&notice))),
            )
            .await;
            Ending::VoiceGone
        }
    };
    if matches!(ending, Ending::Left) && !voice.duplex() && !voice.sideband() {
        last_words(&mut session, &mut line, &mut voice).await;
    }
    let close_by = Instant::now() + VOICE_ENDS_WITHIN;
    if voice.sideband() {
        if !session.machine.closed()
            && let Some(event) = voice.finalize_sideband(app).await
        {
            let now = session.now();
            session.machine.voice(&event, &mut session.said, now);
            for output in std::mem::take(&mut session.said.0) {
                if let Output::Phone(event) = output {
                    line.tell(Told::Text(event.to_string())).await;
                }
            }
        }
        if !session.machine.closed() {
            line.tell(Told::Text(
                json!({
                    "type":"oracle_v2.webrtc_failed",
                    "message":"Oracle Live sideband ended before OpenAI confirmed final usage"
                })
                .to_string(),
            ))
            .await;
        }
        close_socket = true;
    } else if matches!(ending, Ending::Left)
        || (voice.duplex() && matches!(ending, Ending::Replaced))
    {
        // The voice is told that the call is over, and given a moment to say that it took it.
        let bye = async {
            let _ = voice.send(app, json!({"type":"session.close"})).await;
            if voice.duplex() {
                if voice.close_at().is_some() {
                    voice.await_duplex_completion(app).await;
                }
                return;
            }
            if voice.adapted() {
                return;
            }
            loop {
                match voice.socket.next().await {
                    Some(Ok(said)) if !said.is_close() => {
                        if let Some(event) = crate::oracle::upstream::provider_event(&said) {
                            if event["type"] == "session.closed" {
                                break;
                            }
                            if event["type"] == "session.input_transcript.delta" {
                                // The user was speaking when they left: it is kept with the talk.
                                let now = session.now();
                                session.machine.voice(&event, &mut session.said, now);
                                session.said.0.clear();
                                continue;
                            }
                            if crate::oracle::upstream::Failure::protocol(&event).is_some() {
                                let _ = voice.receive(app, event).await;
                                break;
                            }
                        }
                    }
                    terminal => {
                        voice.provider_departed(terminal);
                        break;
                    }
                }
            }
        };
        close_socket = tokio::time::timeout_at(close_by, bye).await.is_ok();
        voice.failure_notice(app);
    }
    session.end(&ending).await;
    if let Some((id, recorded_voice)) = voice.finalized_recording() {
        let opened = session.opened();
        let at = app.clock.now_ms();
        let kept = with_memory(app, |memory| {
            memory.record_live_session(opened, id, recorded_voice, at)
        })
        .await;
        if !matches!(kept, Ok(Ok(()))) {
            line.tell(Told::Text(
                json!({
                    "type":"oracle_v2.webrtc_failed",
                    "message":"The computer could not record the finalized Oracle session"
                })
                .to_string(),
            ))
            .await;
        }
    }
    if voice.sideband() {
        let rows = session.rows().await;
        line.tell(Told::Text(webrtc::work(&rows).to_string())).await;
    }
    if let Some(used) = voice.used() {
        eprintln!(
            "oracleV2Close provider={} seconds={} voice_estimate_usd={} reconnects={}",
            voice.provider_name(app),
            used["seconds"],
            if voice.is_muse() {
                used["voice_estimate_usd"].clone()
            } else {
                session.machine.usage()["voice_estimate_usd"].clone()
            },
            used["reconnects"]
        );
    }
    if close_socket && (voice.sideband() || !matches!(ending, Ending::Replaced)) {
        let deadline = if voice.sideband() {
            Instant::now() + VOICE_ENDS_WITHIN
        } else {
            close_by
        };
        let _ = tokio::time::timeout_at(deadline, voice.socket.close(None)).await;
    }
    let _ = line
        .teller()
        .try_send(Told::Close(ENDED_WELL, String::new()));
    handoffs::closed(app, &call.owner, &call.token).await;
}
