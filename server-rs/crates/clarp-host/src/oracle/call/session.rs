//! Active Oracle voice call session loop, provenance recording, and WebSocket route.

use super::super::upstream::ReadoutReceipt;
use super::input::{Disconnected, PendingInput, RetiredInput, connected, connected_by};
use super::*;
use clarp_kernel::oracle::conversation::ReadoutWrite;
use std::collections::BTreeSet;
use tokio::sync::oneshot;

// A quiet check can admit a direct request. Operator answers and the tail
// after a receipt can contain local reads. Poll for corrections before
// applying any of them, then again before launching an external action.
enum Pending {
    Quiet {
        roster: Value,
        contact_there: bool,
        rows: Vec<Delegation>,
    },
    Answer(Value, Vec<Delegation>),
    Receipt(Value, Vec<Delegation>),
    Failed,
    Launch {
        step: Step,
        revision: i64,
    },
}

mod drive;
mod readout;
mod setup;
pub(super) use setup::Prepared;
use drive::drive;
use readout::{DeferredReadout, Gather, readout_permitted, retain_after_hold, take_readout};

struct Launched {
    place: (i64, usize),
    // The drive loop owns its event queue and can drop an unread Done on
    // takeover. Keep just this action's admission until Done is consumed.
    operation: oneshot::Receiver<tools::Done>,
    // A worker can still be inside the book write when the call ends.
    pending: Option<threads::PendingOperation>,
}

/// The one task of a call: everything of the call that changes is here.
struct Session<'a> {
    app: &'a App,
    call: &'a Call,
    machine: Conversation,
    began: Instant,
    said: Said,
    buffered: Option<Vec<Value>>,
    /// The routing that is under way, and the place of the action it waits for.
    route: Option<Route>,
    pending: Option<Pending>,
    /// Voices that bind tool authority to an input transcript, including managed Gemini.
    check_input: bool,
    doing: Option<Launched>,
    came: mpsc::UnboundedSender<Came>,
    /// What was to be kept of the talk could not be, once in this call: said once.
    unkept: bool,
    /// PCM and Done already admitted by the phone at an input handoff.
    retired: RetiredInput,
}

fn receipt_operation(receipt: &Value) -> Option<&str> {
    receipt["operation_id"].as_str().filter(|id| !id.is_empty())
}

impl Session<'_> {
    fn now(&self) -> Now {
        let ms = i64::try_from(self.began.elapsed().as_millis()).unwrap_or(i64::MAX);
        Now {
            ms,
            wall_ms: self.app.clock.now_ms(),
        }
    }

    fn opened(&self) -> Opened<'_> {
        Opened {
            thread_id: &self.call.thread_id,
            owner: &self.call.owner,
            connection: &self.call.token,
        }
    }

    /// The delegations of this call, as the book has them now.
    async fn rows(&self) -> Vec<Delegation> {
        if self.machine.owned().is_empty() {
            return Vec::new();
        }
        let rows = delegations::rows_of(self.app, self.machine.owned()).await;
        rows.unwrap_or_default()
    }

    /// What the conversation said to keep of the talk is kept. `false`: the thread is no
    /// longer this call's, and the call is over. What is too much to keep, or what the store
    /// could not take, ends nothing: the call goes on, and a call that goes on in its place
    /// reads what was kept last. That it was not kept is said once a call, and not what.
    async fn keeps(&mut self) -> bool {
        self.keep_with(None).await
    }

    async fn keep_with(&mut self, pending: Option<threads::PendingOperation>) -> bool {
        let Some(mut state) = self.machine.to_keep() else {
            return true;
        };
        if let Some(pending) = pending {
            pending.remember(&mut state);
        }
        let (opened, now_ms) = (self.opened(), self.app.clock.now_ms());
        let kept = with_memory(self.app, |memory| memory.save(opened, &state, now_ms));
        let why = match kept.await {
            Ok(Ok(())) => return true,
            Ok(Err(why)) => why,
            Err(_) => threads::STORE_FAILED,
        };
        match threads::not_kept(why, &mut self.unkept) {
            threads::NotKept::Ends => false,
            threads::NotKept::GoesOn { say } => {
                if let Some(say) = say {
                    eprintln!("clarp-host: {say}");
                }
                true
            }
        }
    }

    /// The actions the routing began are written down. `acts`: and something is about to be
    /// done for one, which is done only for the call that still has its thread. `false`: an
    /// action was not taken as begun, or the thread is another call's now.
    async fn admits(&mut self, acts: bool) -> bool {
        let begun = self.machine.begun();
        if begun.is_empty() && !acts {
            return true;
        }
        let (opened, now_ms) = (self.opened(), self.app.clock.now_ms());
        let taken = with_memory(self.app, |memory| {
            for action in &begun {
                let handed: Value = serde_json::from_str(&action.arguments).unwrap_or(Value::Null);
                let place = (action.revision, action.index);
                memory.admission(opened, place, (&action.tool, &handed), now_ms)?;
            }
            Ok::<bool, &'static str>(memory.has(opened))
        });
        matches!(taken.await, Ok(Ok(true)))
    }

    /// One step of the routing that is under way, and what it needs next is set going.
    async fn routed(&mut self, fed: Fed<'_>) {
        if self.check_input && matches!(fed, Fed::Failed) {
            self.pending = Some(Pending::Failed);
            return;
        }
        let rows = self.rows().await;
        self.apply(fed, &rows).await;
    }

    fn gather(&mut self, route: &mut Route, fed: Fed<'_>, rows: &[Delegation], now: Now) -> Step {
        let before = self.said.0.len();
        let mut wire = Gather::route(&mut self.machine, route, &mut self.said, &mut self.buffered);
        let step = self.machine.route_step(route, fed, rows, &mut wire, now);
        if self.machine.live_webrtc() {
            for output in &mut self.said.0[before..] {
                if let Output::Voice(event) = output
                    && matches!(event["type"].as_str(), Some("session.thinking.append" | "session.commentary.append"))
                {
                    event["delegation_id"] = json!(route.ident());
                }
            }
        }
        step
    }

    // No storage await between the input poll and route_step's binding check.
    async fn apply(&mut self, mut fed: Fed<'_>, rows: &[Delegation]) {
        let Some(mut route) = self.route.take() else {
            return;
        };
        let now = self.now();
        // Roster and book reads can yield, and Quiet itself can be pending.
        // Check the selected identity at the point the route can admit work.
        if let Fed::Quiet { contact_there, .. } = &mut fed
            && let Some(id) = self.call.asked.direct_agent_id.as_deref()
        {
            *contact_there =
                tools::pinned_contact(self.app, &self.call.asked.contact, id).is_some();
        }
        let mut step = self.gather(&mut route, fed, rows, now);
        // An action is written down as begun before anything is done for it. One that is
        // not taken as begun fails its routing, and the call goes on.
        let acts = matches!(step, Step::Write(_) | Step::Do { .. });
        if !self.admits(acts).await && acts {
            step = self.gather(&mut route, Fed::Failed, rows, now);
        }
        // Even providers without transcript-bound requests can lose the
        // caller while admission waits for storage. All actual tool actions
        // pass through the final caller and takeover check in the driver.
        if matches!(step, Step::Do { .. })
            || (self.check_input && matches!(step, Step::Ask(_) | Step::Write(_)))
        {
            // Admission above can yield to storage. Poll ready voice, phone
            // and handoff inputs before launching the accepted side effect.
            self.pending = Some(Pending::Launch {
                step,
                revision: self.machine.revision(),
            });
            self.route = Some(route);
        } else {
            self.launch(route, step);
        }
    }

    async fn dispatch(&mut self) {
        match self.pending.take() {
            Some(Pending::Quiet {
                roster,
                contact_there,
                rows,
            }) => {
                self.apply(
                    Fed::Quiet {
                        roster: &roster,
                        contact_there,
                    },
                    &rows,
                )
                .await
            }
            Some(Pending::Answer(answer, rows)) => self.apply(Fed::Answer(&answer), &rows).await,
            // Even a revoked route must record work that already launched.
            Some(Pending::Receipt(receipt, rows)) => {
                self.apply(Fed::Receipt(&receipt), &rows).await
            }
            Some(Pending::Failed) => self.apply(Fed::Failed, &[]).await,
            Some(Pending::Launch { step, revision }) => {
                let Some(route) = self.route.take() else {
                    return;
                };
                if self.machine.revision() == revision && self.machine.route_current(route.ident())
                {
                    self.launch(route, step);
                } else {
                    self.route = Some(route);
                    self.apply(Fed::Failed, &[]).await;
                }
            }
            None => {}
        }
    }

    fn launch(&mut self, route: Route, step: Step) {
        let (app, came) = (self.app.clone(), self.came.clone());
        match step {
            Step::Over => return,
            // Whether the user has been quiet for long enough is looked at where it comes
            // back.
            Step::Wait => {
                let _ = came.send(Came::Quiet);
            }
            Step::Ask(question) => {
                let Some(key) = self.call.key.clone() else {
                    return;
                };
                tokio::spawn(async move {
                    let answer = router::asked(&app, &key, routing::request(&question)).await;
                    let _ = came.send(Came::Answer(answer));
                });
            }
            Step::Write(provenance) => {
                let folder = app.config.data_dir.join("media").join(HANDOFF_FILES);
                tokio::spawn(async move {
                    let written =
                        tokio::task::spawn_blocking(move || written(&folder, &provenance));
                    let _ = came.send(Came::Written(written.await.ok().flatten()));
                });
            }
            Step::Do {
                name,
                arguments,
                call_id,
                admitted,
            } => {
                let (returned, operation) = oneshot::channel();
                self.doing = Some(Launched {
                    place: admitted,
                    operation,
                    pending: threads::PendingOperation::launched(&name, &call_id, &arguments),
                });
                let who = (self.call.owner.clone(), self.call.asked.contact.clone());
                let direct = self.call.asked.direct_agent_id.clone();
                tokio::spawn(async move {
                    let wanted = (name.as_str(), &arguments, call_id.as_str());
                    let done =
                        tools::execute_for_call(&app, (&who.0, &who.1), wanted, direct.as_deref())
                            .await;
                    // A successful stop also counts when there was no
                    // replacement, or the replacement failed. Keep no
                    // copies of status lookups or agent transcripts.
                    if done.left.is_some()
                        || done.receipt.as_ref().and_then(receipt_operation).is_some()
                    {
                        let _ = returned.send(done.clone());
                    }
                    let _ = came.send(Came::Done(done));
                });
            }
        }
        self.route = Some(route);
    }

    /// Record a tool's effects independently of continuing its route. A stop
    /// silences the previous work before we add any replacement it launched.
    async fn record_tool(&mut self, place: (i64, usize), done: tools::Done) -> Option<Value> {
        let operation = done.receipt.as_ref().and_then(receipt_operation);
        let mut rows = {
            let mut ids = BTreeSet::from_iter(operation);
            if done.left.is_some() {
                let current = self.machine.owned().difference(self.machine.background());
                ids.extend(current.map(String::as_str));
            }
            delegations::receipt_rows(self.app, &self.call.owner, &ids)
                .await
                .unwrap_or_default()
        };
        let handed = operation.and_then(|id| {
            let at = rows.iter().position(|row| row.delegation_id == id)?;
            Some(rows.swap_remove(at))
        });
        if let Some(session) = &done.left {
            let now = self.now();
            self.machine.supersede(session, &rows, now);
        }
        let receipt = done.receipt?;
        let (opened, now_ms) = (self.opened(), self.app.clock.now_ms());
        let finished = with_memory(self.app, |memory| {
            let owner_of = |operation: &str| {
                let found = handed.as_ref().filter(|row| row.delegation_id == operation);
                found.map(|row| row.owner_principal.clone())
            };
            let author = done.transcript_agent.as_deref();
            memory.finish_with_source(opened, place, &receipt, author, &owner_of, now_ms)
        });
        if !matches!(finished.await, Ok(Ok(()))) {
            return None;
        }
        // Include the verified link even if takeover preempts narration.
        if let Some(id) = receipt_operation(&receipt) {
            let now = self.now();
            self.machine.owns_and_checkpoint(id, now);
        }
        Some(receipt)
    }

    async fn end(&mut self, ending: &Ending) {
        // Takeover wins the biased select even when the one outstanding tool
        // already returned. Keep its receipt under the original connection.
        // Never wait for a worker or feed the rest of the plan to the router.
        let mut pending = None;
        if matches!(ending, Ending::Replaced)
            && let Some(mut action) = self.doing.take()
        {
            match action.operation.try_recv() {
                Ok(done) => {
                    let _ = self.record_tool(action.place, done).await;
                }
                // The successor reads the book after this worker releases
                // it. Until then the request is not verified call work.
                Err(oneshot::error::TryRecvError::Empty) => pending = action.pending,
                Err(oneshot::error::TryRecvError::Closed) => {}
            }
        }
        // Even after a long quiet spell, an immediate successor resumes this call.
        let now = self.now();
        self.machine.ends(now);
        let _ = self.keep_with(pending).await;
    }

    /// Something that was done apart came back.
    async fn came(&mut self, came: Came) {
        match came {
            Came::Quiet => {
                // A revoked request need not wait for silence in the new turn.
                if self
                    .route
                    .as_ref()
                    .is_some_and(|r| !self.machine.route_current(r.ident()))
                {
                    return self.apply(Fed::Failed, &[]).await;
                }
                let now = self.now();
                if now.ms < self.machine.quiet_at() {
                    // The user spoke again meanwhile: it is waited once more.
                    let wait = u64::try_from(self.machine.quiet_at() - now.ms).unwrap_or(0);
                    let came = self.came.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(wait)).await;
                        let _ = came.send(Came::Quiet);
                    });
                    return;
                }
                let contact = self.call.asked.contact.as_str();
                // Selected direct contacts are checked in apply.
                let contact_there = contact == rules::INTERNAL_PRIMARY_SESSION
                    && super::super::ensure_internal_primary(self.app)
                        .await
                        .is_ok();
                let roster = tools::router_roster(self.app, contact).await;
                if self.check_input {
                    self.pending = Some(Pending::Quiet {
                        roster,
                        contact_there,
                        rows: self.rows().await,
                    });
                    return;
                }
                let quiet = Fed::Quiet {
                    roster: &roster,
                    contact_there,
                };
                self.routed(quiet).await;
            }
            Came::Answer(Some(answer)) if self.check_input => {
                self.pending = Some(Pending::Answer(answer, self.rows().await));
            }
            Came::Answer(Some(answer)) => self.routed(Fed::Answer(&answer)).await,
            Came::Written(Some(path)) => self.routed(Fed::Written(&path)).await,
            Came::Answer(None) | Came::Written(None) => self.routed(Fed::Failed).await,
            Came::Done(done) => {
                if let Some(action) = self.doing.take()
                    && let Some(receipt) = self.record_tool(action.place, done).await
                {
                    self.pending = Some(Pending::Receipt(receipt, self.rows().await));
                } else {
                    self.routed(Fed::Failed).await;
                }
            }
        }
    }

    /// Something the desk of the handoffs says to tell this call.
    fn handoff(&mut self, (what, boundary): handoffs::Notice) {
        let now = self.now();
        let (machine, said) = (&mut self.machine, &mut self.said);
        match what {
            ToCall::Session(frame) => said.phone(frame),
            ToCall::Offer(persona) => machine.handoff_offer(&persona, said, now),
            ToCall::Mirror(record) => machine.handoff_mirror(&record, said),
            ToCall::Hold => {
                machine.handoff_hold();
                if let Some(parts) = &mut self.buffered {
                    parts.clear();
                }
                if self.check_input {
                    // Retire microphone authority only. The answer already
                    // playing on the phone must drain during preparation.
                    self.retired.through(boundary);
                    said.voice(json!({"type":"oracle_v2.suspend_input"}));
                }
            }
            ToCall::Resume => {
                if machine.held() && self.check_input {
                    self.retired.through(boundary);
                    if !machine.item_bound_realtime() || machine.muse_realtime() {
                        said.voice(json!({"type":"oracle_v2.resume_input"}));
                    }
                }
                machine.handoff_resume();
            }
            ToCall::Failed {
                persona,
                reason,
                note,
            } => machine.handoff_failed((&persona, &reason, note), said, now),
            ToCall::Returned(persona) => machine.handoff_returned(&persona, said, now),
        }
    }

    /// Time passes: what waits for the user is read where the call says it is the moment.
    async fn ticked(&mut self) {
        let now = self.now();
        let looks = self.machine.tick(&mut self.said, now);
        let rows = self.rows().await;
        if self.machine.live_webrtc() {
            self.said.phone(webrtc::work(&rows));
        }
        let waits = looks.then(|| {
            let listed = library::inbox(self.app, true, false);
            let mut listed = listed["items"].as_array().cloned().unwrap_or_default();
            let directory = self.app.fleet.directory();
            // Dial::router_key is present on every personal call. Skip
            // withheld items before the limits and the call's told set,
            // so a later tick can offer them if permission changes.
            let eligible = |row: &Value| {
                self.call.key.is_some()
                    || row["agent_id"]
                        .as_str()
                        .is_some_and(|id| crate::oracle::managed::permits_result(&directory, id))
            };
            listed.retain(eligible);
            let decisions = attention::pending_with_authors(&listed, attention::PENDING_MOST);
            // What each agent last finished for its user, as its own thread has it.
            let views = directory.members.iter().map(|member| member.agent.view());
            let views: Vec<_> = views.collect();
            let had = views
                .iter()
                .filter_map(|view| view.finished.as_deref())
                .filter(|row| eligible(row));
            let at = self.app.clock.now_ms();
            let finished = attention::finished(had, at, attention::PENDING_MOST);
            (decisions, finished)
        });
        let waiting = waits.as_ref().map(|(decisions, completions)| Waiting {
            decisions,
            completions,
        });
        let mut gather = Gather {
            said: &mut self.said,
            function: None,
        };
        let claim = self.machine.ticked(&rows, waiting, &mut gather, now);
        if let Some(claim) = claim {
            let (opened, now_ms) = (self.opened(), self.app.clock.now_ms());
            let told = with_memory(self.app, |memory| {
                memory.claim_attention(opened, &claim, now_ms)
            });
            if !matches!(told.await, Ok(Ok(true))) {
                // A later setup must be able to identify anything the voice
                // may quote. Leave unrelated cues and readouts in order.
                self.said.0.retain(|output| {
                    !matches!(output, Output::Voice(event) if event["event_id"] == claim.event_id)
                });
            }
        }
    }
}

mod provenance;
use provenance::written;
pub(crate) use provenance::zone_of_this_machine;

/// What a phone is told when the voice of its call is gone without a word.
fn voice_lost() -> Value {
    json!({ "type": "error", "error": { "message": "Oracle v2 disconnected" } })
}

/// Carries one call on its socket, from the voice's first word to the end, and lets the
/// thread and the voice go as a call is to leave them.
fn stop_channel(app: &App, call: &Call) -> mpsc::UnboundedReceiver<()> {
    let (stops, stopped) = mpsc::unbounded_channel();
    app.oracle.calls.runs(&call.owner, stops);
    stopped
}

pub(super) async fn carried(app: &App, line: Line, voice: Upstream, call: Call) {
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

pub(super) async fn carried_webrtc(app: &App, line: Line, voice: Upstream, call: Call, prepared: Prepared) {
    let stopped = stop_channel(app, &call);
    carry(app, line, voice, call, prepared, stopped).await;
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
        let mut config = prepared.beginning(&call, voice.realtime_model().unwrap_or(app.config.live_model));
        if voice.live_1_2(app) {
            clarp_oracle::openai::configure_session(&mut config, &super::super::live_settings(app), false);
        }
        config
    });
    let Prepared { mut machine, languages, no_cues, .. } = prepared;
    if voice.live_1_2(app) {
        machine.use_live_1_2();
    }
    if voice.sideband() {
        machine.use_live_webrtc(voice.video());
    }
    let direct = call.asked.strategy == Strategy::DirectContact;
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
        came,
        unkept: false,
        retired: RetiredInput::default(),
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
        session.said.voice(json!({"type":"session.start","session":beginning}));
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
            line.tell(Told::Text(json!({
                "type":"oracle_v2.webrtc_failed",
                "message":"Oracle Live sideband ended before OpenAI confirmed final usage"
            }).to_string())).await;
        }
        close_socket = true;
    } else if matches!(ending, Ending::Left) || (voice.duplex() && matches!(ending, Ending::Replaced)) {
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
                        if let Some(event) = super::super::upstream::provider_event(&said) {
                            if event["type"] == "session.closed" {
                                break;
                            }
                            if super::super::upstream::Failure::protocol(&event).is_some() {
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
        let kept = with_memory(app, |memory| memory.record_live_session(opened, id, recorded_voice, at)).await;
        if !matches!(kept, Ok(Ok(()))) {
            line.tell(Told::Text(json!({
                "type":"oracle_v2.webrtc_failed",
                "message":"The Host could not record the finalized Oracle session"
            }).to_string())).await;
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
            if voice.is_muse() { used["voice_estimate_usd"].clone() } else {
                session.machine.usage()["voice_estimate_usd"].clone()
            },
            used["reconnects"]
        );
    }
    if close_socket && (voice.sideband() || !matches!(ending, Ending::Replaced)) {
        let deadline = if voice.sideband() { Instant::now() + VOICE_ENDS_WITHIN } else { close_by };
        let _ = tokio::time::timeout_at(deadline, voice.socket.close(None)).await;
    }
    let _ = line
        .teller()
        .try_send(Told::Close(ENDED_WELL, String::new()));
    handoffs::closed(app, &call.owner, &call.token).await;
}

pub(in crate::oracle) fn routes() -> Router<App> {
    Router::new().route("/oracle/v2", get(socket)).route("/oracle/realtime", get(socket)).merge(webrtc::routes())
}

#[cfg(test)]
mod operation_receipts;
#[cfg(test)]
mod oracle_readout_receipts;
