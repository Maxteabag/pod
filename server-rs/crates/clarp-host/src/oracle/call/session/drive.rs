//! Own the two socket inputs, staged actions and confirmed output of a single call.
use super::*;
use crate::oracle::call::tail::SpeechTail;
use crate::oracle::managed::Input as ManagedInput;

/// A short function answer can be queued behind an admission cue even
/// when it has no result cursor. Poll cancellations before that write too.
enum AfterInput {
    Read(DeferredReadout),
    Finish(Vec<Output>),
}

// A cancelled function can leave newer words for another one. Keep
// their microphone tail across the interval with no queued functions.
fn needs_speech_tail(machine: &Conversation) -> bool {
    machine.routing() != 0 || machine.has_unrouted_gemini_input()
}

fn transfer_deadline(voice: &Upstream, batch: Option<&PendingInput>) -> Option<Instant> {
    voice
        .deadline()
        .into_iter()
        .chain(batch.and_then(PendingInput::deadline))
        .min()
}

/// Work of the Host that nothing is read beside (its store, its fleet). The provider is
/// not judged by the time it took: what it said meanwhile is still to be read.
async fn on_our_time<T>(voice: &mut Upstream, work: impl Future<Output = T>) -> T {
    let began = Instant::now();
    let done = work.await;
    voice.excuse(began.elapsed());
    done
}

/// Process the two sockets on a single task. A pending routing decision
/// consumes a fixed prefix of both inputs before it may start an effect.
pub(super) async fn drive(
    session: &mut Session<'_>,
    line: &mut Line,
    voice: &mut Upstream,
    mut stopped: mpsc::UnboundedReceiver<()>,
    mut comes: mpsc::UnboundedReceiver<Came>,
    mut handoff_tells: mpsc::UnboundedReceiver<handoffs::Notice>,
) -> Result<Ending, Disconnected> {
    let app = session.app;
    let call = session.call;
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut phone_spoke = Instant::now();
    let sideband = voice.sideband();
    let mut signs_seen = line.signs_of_life();
    // The kinds of event of the voice no part of this Host reads, said once a call.
    let mut unread: std::collections::HashSet<String> = std::collections::HashSet::new();
    let check_input = session.check_input;
    let mut batch: Option<PendingInput> = None;
    let mut deferred: Option<AfterInput> = None;
    let mut awaiting_setup = voice.personal_gemini() || voice.is_muse();
    let mut tail = voice
        .personal_gemini()
        .then(|| Box::new(SpeechTail::default()));
    let mut before_setup = RetiredInput::default();
    let (mut read_voice, mut read_phone) = (false, false);
    let ending = loop {
        // What the step before this told is said now, in its order; then what it said to
        // keep is kept.
        if !voice.allowed(app, &call.asked.contact) {
            return Err(Disconnected::Provider);
        }
        // A verified tool receipt must survive even if takeover wins a
        // pending provider replacement or a write is cancelled.
        let recorded = session.recorded == Recorded::ToKeep;
        if recorded {
            session.recorded = Recorded::Waits;
        }
        if (recorded || matches!(session.pending, Some(Pending::Receipt(..))))
            && !on_our_time(voice, session.keeps()).await
        {
            break Ending::Left;
        }
        let mut outputs = std::mem::take(&mut session.said.0).into_iter();
        while let Some(output) = outputs.next() {
            if let Some((write, parts)) =
                take_readout(&session.machine, &mut session.buffered, &output)
            {
                if !readout_permitted(&mut handoff_tells, |what| {
                    session.handoff(what);
                }) {
                    let rest = std::iter::once(output).chain(outputs);
                    session.said.0.extend(rest.filter(retain_after_hold));
                    break;
                }
                // A cue or a storage write can yield to a caller interrupt
                // or a provider cancellation. Drain that input on the normal
                // call task before giving the result to the voice.
                if PendingInput::before_readout(&mut batch, line, &mut voice.socket)? {
                    if matches!(write, ReadoutWrite::Function(_)) {
                        session.buffered = Some(parts);
                    }
                    deferred = Some(AfterInput::Read(DeferredReadout::new(
                        &session.machine,
                        write,
                        output,
                        outputs,
                    )));
                    (read_voice, read_phone) = (false, false);
                    break;
                }
                if !voice.allowed(app, &call.asked.contact) {
                    return Err(Disconnected::Provider);
                }
                // A new speech onset may precede its first committed ID.
                // Leave an automatic result eligible for the next quiet tick.
                if matches!(write, ReadoutWrite::Append(_)) && !voice.ready_for_readouts() {
                    session.machine.discard_readout(&write);
                    continue;
                }
                if !session
                    .deliver_readout(line, &mut stopped, voice, write, &parts)
                    .await?
                {
                    return Ok(Ending::Left);
                }
                continue;
            }
            if matches!(&output, Output::Hook(Hook::DelegationFinished(_)))
                && (voice.personal_gemini() || voice.managed())
            {
                if !readout_permitted(&mut handoff_tells, |what| session.handoff(what)) {
                    let rest = std::iter::once(output).chain(outputs);
                    session.said.0.extend(rest.filter(retain_after_hold));
                    break;
                }
                if PendingInput::before_readout(&mut batch, line, &mut voice.socket)? {
                    let rest = std::iter::once(output).chain(outputs).collect();
                    deferred = Some(AfterInput::Finish(rest));
                    (read_voice, read_phone) = (false, false);
                    break;
                }
                readout::readout_caller(line, &mut stopped)?;
            }
            if !matches!(output, Output::Phone(_)) && !voice.allowed(app, &call.asked.contact) {
                return Err(Disconnected::Provider);
            }
            let deadline = transfer_deadline(voice, batch.as_ref());
            match output {
                Output::Voice(event) => {
                    if event["type"] == "oracle_v2.suspend_input"
                        && let Some(guard) = tail.as_deref_mut()
                    {
                        *guard = SpeechTail::default();
                    }
                    if event["type"] == "oracle_v2.resume_input" && voice.managed() {
                        PendingInput::retire(&mut batch, &mut voice.socket)?;
                    }
                    if event["type"] == "oracle_v2.resume_input" && voice.needs_fresh_input() {
                        // Consume already readable old output, accounting and
                        // cancellation while input authority remains held.
                        let mut waiting = batch
                            .take()
                            .map(PendingInput::into_voice)
                            .unwrap_or_default();
                        waiting.extend(PendingInput::available(&mut voice.socket)?);
                        let reset =
                            voice.renew_input(&call.token, session.machine.fragments(), waiting);
                        connected(line, &mut stopped, reset).await?;
                        voice.failure_notice(app);
                    }
                    connected_by(line, &mut stopped, deadline, voice.send(app, event)).await?
                }
                Output::Hook(hook) => {
                    if matches!(&hook, Hook::LocalInterrupt)
                        && (voice.personal_gemini() || voice.managed())
                    {
                        PendingInput::retire(&mut batch, &mut voice.socket)?;
                        if let Some(guard) = tail.as_deref_mut() {
                            *guard = SpeechTail::default();
                        }
                    }
                    connected_by(line, &mut stopped, deadline, voice.hook(hook)).await?
                }
                Output::Phone(event) => {
                    if sideband && event["type"] == "session.output_audio.delta" {
                        continue;
                    }
                    let message = pcm::outgoing(&event, call.binary_audio);
                    connected_by(line, &mut stopped, deadline, async {
                        line.tell(message).await.then_some(()).ok_or(())
                    })
                    .await?;
                }
            }
        }
        if !session.said.0.is_empty() {
            continue;
        }
        // Once all functions and transcripts from the packet are bound,
        // retire cancellations for queued and active requests together.
        // A replacement handshake can also withdraw pending functions.
        if voice.events.is_empty()
            && session.machine.routing() != 0
            && let Some(gemini) = voice.machine()
        {
            let now = session.now();
            gemini.withdraw_cancelled(&mut session.machine, now);
        }
        if voice.events.is_empty()
            && voice.due()
            && (!voice.personal_gemini()
                || PendingInput::before_departure(&mut batch, &mut voice.socket)?)
            && connected(
                line,
                &mut stopped,
                voice.resume("go_away", session.machine.fragments()),
            )
            .await?
        {
            // A resumed provider has a different receive buffer.
            voice.failure_notice(app);
            batch = None;
        }
        // A personal input reset can retire a function without an explicit
        // cancellation. Only check after the packet's events and withdrawals.
        if voice.events.is_empty()
            && let Some(route) = &session.route
            && !voice.request_current(route.ident())
        {
            let now = session.now();
            session.machine.withdraw_gemini_request(route.ident(), now);
        }
        if let Some(event) = voice.events.pop_front() {
            // Log unknown provider event types once per call. Host events and
            // WebRTC events handled by the call do not need that diagnostic.
            let own = event["type"].as_str().is_some_and(|kind| {
                kind.starts_with("oracle_v2.")
                    || sideband
                        && matches!(
                            kind,
                            "session.input_audio.append"
                                | "session.input_audio.muted"
                                | "session.input_audio.unmuted"
                                | "session.paused"
                                | "session.resumed"
                        )
            });
            if !own
                && let Some(kind) = clarp_kernel::live_call::unread_voice_event(&event)
                && unread.insert(kind.clone())
            {
                eprintln!("oracleVoiceEventUnread type={kind}");
            }
            let now = session.now();
            let previous = session.machine.revision();
            session.machine.voice(&event, &mut session.said, now);
            if previous != session.machine.revision()
                && let Some(guard) = tail.as_deref_mut()
            {
                guard.transcribed();
            }
            continue;
        }
        if voice.setup_expired() {
            return Err(Disconnected::Provider);
        }
        if voice.drains_until().is_some() {
            // The user hung up. Nothing is done for them any more but keeping what they were
            // saying, once the voice says what it was.
            break Ending::Left;
        }
        if session.machine.closed() {
            // The voice said that the call is over.
            break Ending::VoiceGone;
        }
        // A managed call keeps what it disclosed before it goes on; any other call must not
        // stand still, and leave its voice unread, for as long as a disk does.
        let kept = if voice.managed() {
            on_our_time(voice, session.keeps()).await
        } else {
            session.keeps_apart().await
        };
        if !kept {
            break Ending::Left;
        }
        // Retiring a managed request withdraws its authority, but the
        // gateway still expects one empty response for each uncancelled
        // ID. Check its incoming cancellation queue before each write,
        // including when held with no active routing.
        if voice.managed()
            && let Some(id) = voice
                .machine()
                .and_then(|g| g.next_abandoned().map(str::to_owned))
        {
            if !voice.allowed(app, &call.asked.contact) {
                return Err(Disconnected::Provider);
            }
            PendingInput::retire(&mut batch, &mut voice.socket)?;
            if !batch.as_ref().is_some_and(PendingInput::has_voice) {
                readout::readout_caller(line, &mut stopped)?;
                let deadline = transfer_deadline(voice, batch.as_ref());
                let hook = Hook::DelegationFinished(id);
                connected_by(line, &mut stopped, deadline, voice.hook(hook)).await?;
                continue;
            }
        }
        // The agent behind the voice hears the user the moment they have finished.
        session.mind_hears();
        // One routing at a time: the next thing the voice wanted is taken up when the one
        // before is over.
        if deferred.is_none()
            && session.route.is_none()
            && let Some(ident) = session.machine.next_wanted()
        {
            if !voice.request_current(&ident) {
                let now = session.now();
                session.machine.withdraw_gemini_request(&ident, now);
            }
            session.route = Some(session.machine.route(&ident));
            on_our_time(voice, session.routed(Fed::Begin)).await;
            continue;
        }
        if !needs_speech_tail(&session.machine)
            && let Some(guard) = tail.as_deref_mut()
        {
            guard.resolved();
        }
        let waiting = tail
            .as_ref()
            .is_some_and(|guard| guard.waiting(Instant::now()));
        if (deferred.is_some() || (session.pending.is_some() && !waiting)) && batch.is_none() {
            batch = Some(PendingInput::snapshot(line, &mut voice.socket)?);
            (read_voice, read_phone) = (false, false);
        }
        // Give each side a turn per round. After the last frame in a
        // snapshot, check the stop and handoff queues once more. No number
        // of ready packets is itself permission to launch a tool.
        let voice_ready = batch.as_ref().is_none_or(PendingInput::has_voice);
        let phone_ready = batch.as_ref().is_none_or(PendingInput::has_phone);
        let dispatch = batch.as_ref().is_some_and(PendingInput::finished);
        let draining = check_input || batch.is_some();
        let deadline = transfer_deadline(voice, batch.as_ref());
        let keepalive = voice.keepalive_at();
        let completion = voice.close_at();
        let idle_at = (sideband && completion.is_none()).then_some(phone_spoke + PHONE_IDLE);
        tokio::select! {
            biased;
            // A later call of the same phone takes this one's place.
            Some(()) = stopped.recv() => break Ending::Replaced,
            () = at(completion) => break Ending::Left,
            // The RTC heartbeat must expire even if the sideband is
            // continuously readable. Polling is the phone's sign of life.
            () = at(idle_at) => {
                let signs = line.signs_of_life();
                if signs == signs_seen {
                    let now = session.now();
                    session.machine.phone(r#"{"type":"session.close"}"#, &mut session.said, now);
                    app.oracle.calls.closing(&call.owner);
                }
                phone_spoke = Instant::now();
                signs_seen = signs;
            }
            () = at(keepalive) => {
                connected_by(line, &mut stopped, deadline, voice.keepalive()).await?;
            }
            () = at(deadline) => return Err(Disconnected::Provider),
            Some(came) = comes.recv(), if batch.is_none() => {
                on_our_time(voice, session.came(came)).await;
                (read_voice, read_phone) = (false, false);
            }
            // What became of a handoff of this call, as its desk says to tell it.
            Some(what) = handoff_tells.recv() => session.handoff(what),
            said = async {
                match batch.as_mut() {
                    Some(ready) => ready.take_voice().map(Ok),
                    None => voice.socket.next().await,
                }
            }, if !draining || (!read_voice && voice_ready) => {
                read_voice = true;
                let event = match said {
                    Some(Ok(Message::Text(text))) => serde_json::from_str::<Value>(text.as_str()).ok(),
                    Some(Ok(Message::Binary(bytes))) => serde_json::from_slice::<Value>(&bytes).ok(),
                    terminal @ (Some(Ok(Message::Close(_))) | Some(Err(_)) | None) => {
                        let close_frame = matches!(terminal, Some(Ok(Message::Close(_))));
                        let failed = voice.provider_departed(terminal);
                        if completion.is_some() {
                            break Ending::Left;
                        }
                        if !voice.adapted() && close_frame && !failed {
                            break Ending::VoiceGone;
                        }
                        if !voice.managed()
                            && connected(line, &mut stopped, voice.resume("connection_lost", session.machine.fragments())).await?
                        {
                            voice.failure_notice(app);
                            if voice.is_muse() {
                                before_setup.through(Some(line.markers().mark()));
                            }
                            batch = None;
                            continue;
                        }
                        return Err(Disconnected::Provider);
                    }
                    Some(Ok(_)) => None,
                };
                if let Some(event) = event.filter(Value::is_object) {
                    connected_by(line, &mut stopped, deadline, voice.receive(app,event)).await?;
                    if awaiting_setup && voice.ready_for_readouts() {
                        // No packet admitted before the initial provider
                        // acknowledgement can become fresh input merely
                        // because the phone was read second. On rollback,
                        // the desk's Resume marker defines a different cut.
                        before_setup.through(Some(line.markers().mark()));
                        awaiting_setup = false;
                    }
                }
            }
            heard = async {
                if sideband {
                    Ok(line.heard().await)
                } else {
                    tokio::time::timeout_at(phone_spoke + PHONE_IDLE, line.heard()).await
                }
            }, if !draining || (!read_phone && phone_ready) => {
                read_phone = true;
                if let Ok(Some(message)) = &heard {
                    if let Some(ready) = batch.as_mut() {
                        ready.took_phone();
                    }
                    if before_setup.discard(message) || session.retired.discard(message) {
                        phone_spoke = Instant::now();
                        signs_seen = line.signs_of_life();
                        continue;
                    }
                }
                phone_spoke = Instant::now();
                let signs = line.signs_of_life();
                let alive = signs != signs_seen;
                signs_seen = signs;
                match heard {
                    Ok(Some(frame)) => {
                        let Some(text) = pcm::incoming(frame, call.binary_audio) else { continue };
                        let now = session.now();
                        if voice.managed() && let Some(input) = ManagedInput::phone(&text) {
                            if !session.machine.held() {
                                session.said.voice(input);
                            }
                            continue;
                        }
                        let provisional = needs_speech_tail(&session.machine);
                        let phoned = session.machine.phone_observing(&text, &mut session.said, now, |pcm,loud| {
                            if !awaiting_setup && let Some(guard) = tail.as_deref_mut() {
                                guard.observe(pcm, loud, provisional, Instant::now());
                            }
                        });
                        if matches!(phoned, Phoned::Close { .. }) {
                            app.oracle.calls.closing(&call.owner);
                        }
                    }
                    // It said nothing for a while, and was there all the same.
                    Err(_) if alive => {}
                    // The phone is gone, or it gave no sign of life for too long.
                    Ok(None) | Err(_) => break Ending::Left,
                }
            }
            _ = tick.tick() => {
                // Pending work delays announcements, never a microphone
                // timer. Its final words can change the action itself.
                connected_by(line, &mut stopped, deadline, voice.flush_paused_input()).await?;
                // A tick can consume a result or attention cursor. No
                // automatic readout exists until provider setup succeeds.
                let nothing_waits = session.pending.is_none() && session.recorded == Recorded::No;
                if nothing_waits && deferred.is_none() {
                    if voice.ready_for_readouts() {
                        on_our_time(voice, session.ticked()).await;
                    } else if session.machine.item_bound_realtime() && session.machine.speaking() {
                        // An unfinished response blocks new narration, but
                        // the player still needs its short audio drain.
                        let now = session.now();
                        let _ = session.machine.tick(&mut session.said, now);
                    }
                }
                (read_voice, read_phone) = (false, false);
            },
            _ = std::future::ready(()), if draining && (read_voice || read_phone || dispatch) => {
                (read_voice, read_phone) = (false, false);
                if dispatch {
                    // A yield inside recv() is not evidence that control
                    // queues are empty. Check them without yielding before
                    // the bound request can launch.
                    if let Some(ready) = batch.as_mut()
                        && (ready.refresh(line, &mut voice.socket)?
                            || (voice.personal_gemini() && ready.remaining_microphone(line)))
                    {
                        continue;
                    }
                    if !voice.allowed(app, &call.asked.contact) {
                        return Err(Disconnected::Provider);
                    }
                    readout::readout_caller(line, &mut stopped)?;
                    if let Ok(what) = handoff_tells.try_recv() {
                        session.handoff(what);
                        continue;
                    }
                    if voice.setup_expired() {
                        return Err(Disconnected::Provider);
                    }
                    batch = None;
                    if let Some(waiting) = deferred.take() {
                        match waiting {
                            AfterInput::Read(read) => read.resume(&mut session.machine, &mut session.said, &mut session.buffered),
                            AfterInput::Finish(rest) => session.said.0.extend(rest),
                        }
                    } else {
                        if let Some(guard) = tail.as_deref_mut() && guard.unresolved() {
                            if guard.waiting(Instant::now()) {
                                continue;
                            }
                            if let Some(route) = session.route.as_ref()
                                && session.machine.route_current(route.ident())
                            {
                                voice.require_fresh_speech(route.ident());
                                let now = session.now();
                                session.machine.missing_gemini_tail(route.ident(), &mut session.said, now);
                                // A stale receipt must not spend the wait
                                // belonging to a newer, queued proposal.
                                guard.resolved();
                            }
                        }
                        on_our_time(voice, session.dispatch()).await;
                    }
                }
            }
        }
    };
    Ok(ending)
}

async fn at(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}
