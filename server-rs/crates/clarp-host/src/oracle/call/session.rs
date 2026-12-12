//! Active Oracle voice call session loop, provenance recording, and WebSocket route.

use super::super::upstream::ReadoutReceipt;
use super::input::{Disconnected, PendingInput, RetiredInput, connected, connected_by};
use super::*;
use clarp_kernel::oracle::conversation::ReadoutWrite;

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

mod readout;
use readout::{DeferredReadout, Gather, readout_permitted, retain_after_hold, take_readout};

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
    /// Personal voices that bind tool authority to an input transcript.
    check_input: bool,
    doing: Option<(i64, usize)>,
    came: mpsc::UnboundedSender<Came>,
    /// What was to be kept of the talk could not be, once in this call: said once.
    unkept: bool,
    /// PCM and Done already admitted by the phone at an input handoff.
    retired: RetiredInput,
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
        let Some(state) = self.machine.to_keep() else {
            return true;
        };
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
        let mut wire = Gather::route(&mut self.machine, route, &mut self.said, &mut self.buffered);
        self.machine.route_step(route, fed, rows, &mut wire, now)
    }

    // No storage await between the input poll and route_step's binding check.
    async fn apply(&mut self, fed: Fed<'_>, rows: &[Delegation]) {
        let Some(mut route) = self.route.take() else {
            return;
        };
        let now = self.now();
        let mut step = self.gather(&mut route, fed, rows, now);
        // An action is written down as begun before anything is done for it. One that is
        // not taken as begun fails its routing, and the call goes on.
        let acts = matches!(step, Step::Write(_) | Step::Do { .. });
        if !self.admits(acts).await && acts {
            step = self.gather(&mut route, Fed::Failed, rows, now);
        }
        if self.check_input && matches!(step, Step::Ask(_) | Step::Do { .. } | Step::Write(_)) {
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
                self.doing = Some(admitted);
                let who = (self.call.owner.clone(), self.call.asked.contact.clone());
                tokio::spawn(async move {
                    let wanted = (name.as_str(), &arguments, call_id.as_str());
                    let done = tools::execute(&app, (&who.0, &who.1), wanted).await;
                    let _ = came.send(Came::Done(done));
                });
            }
        }
        self.route = Some(route);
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
                let contact_there = if contact == rules::INTERNAL_PRIMARY_SESSION {
                    super::super::ensure_internal_primary(self.app)
                        .await
                        .is_ok()
                } else {
                    let directory = self.app.fleet.directory();
                    let agents = tools::agents(&directory);
                    tool_rules::resolve(&agents, &json!(contact)).is_ok()
                };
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
                // What an agent was told to leave is not told as a result of this call,
                // whatever else came of the tool: of the work as the book has it now.
                if let Some(session) = &done.left {
                    let rows = self.rows().await;
                    let now = self.now();
                    self.machine.supersede(session, &rows, now);
                }
                let place = self.doing.take();
                let (Some(place), Some(receipt)) = (place, done.receipt) else {
                    return self.routed(Fed::Failed).await;
                };
                // The action is ended with what its tool answered, before the voice is told.
                let (opened, now_ms) = (self.opened(), self.app.clock.now_ms());
                let book = delegations::all(self.app).await.unwrap_or_default();
                let finished = with_memory(self.app, |memory| {
                    let owner_of = |operation: &str| {
                        let found = book.iter().find(|row| row.delegation_id == operation);
                        found.map(|row| row.owner_principal.clone())
                    };
                    memory.finish(opened, place, &receipt, &owner_of, now_ms)
                });
                match finished.await {
                    Ok(Ok(())) if self.check_input => {
                        // The line may close during the ready-input poll. Include the
                        // verified link in call_work even if we never get to narrate it.
                        if let Some(id) = receipt["operation_id"].as_str().filter(|s| !s.is_empty())
                        {
                            let now = self.now();
                            self.machine.owns_and_checkpoint(id, now);
                        }
                        self.pending = Some(Pending::Receipt(receipt, self.rows().await));
                    }
                    Ok(Ok(())) => self.routed(Fed::Receipt(&receipt)).await,
                    _ => self.routed(Fed::Failed).await,
                }
            }
        }
    }

    /// Something the desk of the handoffs says to tell this call.
    fn handoff(&mut self, (what, boundary): handoffs::Notice, personal_gemini: bool) {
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
                if machine.openai_realtime() || personal_gemini {
                    // Retire microphone authority only. The answer already
                    // playing on the phone must drain during preparation.
                    self.retired.through(boundary);
                    said.voice(json!({"type":"oracle_v2.suspend_input"}));
                }
            }
            ToCall::Resume => {
                if machine.held() && (machine.openai_realtime() || personal_gemini) {
                    self.retired.through(boundary);
                    if personal_gemini {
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
        let waits = looks.then(|| {
            let listed = library::inbox(self.app, true, false);
            let listed = listed["items"].as_array().cloned().unwrap_or_default();
            let decisions = attention::pending(&listed, attention::PENDING_MOST);
            // What each agent last finished for its user, as its own thread has it.
            let directory = self.app.fleet.directory();
            let views = directory.members.iter().map(|member| member.agent.view());
            let views: Vec<_> = views.collect();
            let had = views.iter().filter_map(|view| view.finished.as_deref());
            let at = self.app.clock.now_ms();
            let finished = attention::finished(had, at, attention::PENDING_MOST);
            (decisions, finished)
        });
        let waiting = waits.as_ref().map(|(decisions, completions)| Waiting {
            decisions,
            completions,
        });
        let rows = self.rows().await;
        let mut gather = Gather {
            said: &mut self.said,
            function: None,
        };
        let claim = self.machine.ticked(&rows, waiting, &mut gather, now);
        if let Some(claim) = claim {
            let (opened, now_ms) = (self.opened(), self.app.clock.now_ms());
            let told = with_memory(self.app, |memory| {
                let what = (claim.kind, claim.id.as_str());
                memory.claim(opened, what, (claim.reference_ts, false), now_ms)
            });
            let _ = told.await;
        }
    }
}

/// The name of the zone the clocks of this machine show: what it was told (`TZ`), else what
/// its own time is linked to. Nothing where neither names one: the world's own time.
pub(crate) fn zone_of_this_machine() -> String {
    let told = std::env::var("TZ").unwrap_or_default();
    let told = told.trim_start_matches(':');
    if !told.is_empty() {
        return told.to_string();
    }
    let linked = std::fs::read_link("/etc/localtime").unwrap_or_default();
    let linked = linked.to_string_lossy();
    let name = linked.split_once("zoneinfo/").map_or("", |(_, name)| name);
    name.to_string()
}

/// Writes where a request came from, for the agent that is handed the request: a file of
/// its own in a folder only the owner reads. Says where it is.
fn written(folder: &std::path::Path, provenance: &Value) -> Option<String> {
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let mut made = std::fs::DirBuilder::new();
    made.recursive(true).mode(0o700).create(folder).ok()?;
    let file = folder.join(format!("handoff-{}.json", ids::hex(8)));
    let mut options = std::fs::OpenOptions::new();
    let mut open = options
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&file)
        .ok()?;
    open.write_all(python::dumps(provenance).as_bytes()).ok()?;
    Some(file.to_string_lossy().into_owned())
}

/// What a phone is told when the voice of its call is gone without a word.
fn voice_lost() -> Value {
    json!({ "type": "error", "error": { "message": "Oracle v2 disconnected" } })
}

/// Carries one call on its socket, from the voice's first word to the end, and lets the
/// thread and the voice go as a call is to leave them.
pub(super) async fn carried(app: &App, mut line: Line, mut voice: Upstream, call: Call) {
    let (stops, stopped) = mpsc::unbounded_channel::<()>();
    app.oracle.calls.runs(&call.owner, stops);
    let (came, comes) = mpsc::unbounded_channel::<Came>();
    let opened = Opened {
        thread_id: &call.thread_id,
        owner: &call.owner,
        connection: &call.token,
    };
    // What was kept of the thread, with what its lost receipts are known to have come to.
    let book = delegations::all(app).await.unwrap_or_default();
    let now_ms = app.clock.now_ms();
    let zone = threads::zone_named(&zone_of_this_machine());
    // What the owner wrote for the Oracle: the languages its user speaks, and whether it
    // plays cues.
    let owners = OwnerFile::new(app.config.speech_keys.clone());
    let file = owners.read().unwrap_or_default();
    let written = file.get("oracle").and_then(|oracle| oracle.as_table());
    let of_oracle = |name: &str| written.and_then(|oracle| oracle.get(name));
    let codes = of_oracle("languages").and_then(|codes| serde_json::to_value(codes).ok());
    let languages = voice::languages(&codes.unwrap_or(Value::Null));
    let no_cues = of_oracle("earcons").and_then(toml::Value::as_bool) == Some(false);
    let roster = {
        let directory = app.fleet.directory();
        tools::voice_roster(&directory, &call.asked.contact)
    };
    let direct = call.asked.strategy == Strategy::DirectContact;
    let begun = with_memory(app, |memory| {
        let _ = memory.reconcile(opened, &book, now_ms);
        let saved = memory.load(opened).unwrap_or(Value::Null);
        let work = memory.work(opened, &book).unwrap_or_default();
        let told = memory.told_of(opened.thread_id);
        let excerpt = Excerpt {
            thread_id: opened.thread_id,
            state: &saved,
            work: &work,
            contexts: &[],
            roster: &roster,
        };
        let history = threads::history(&excerpt, now_ms, &zone);
        let work: Vec<String> = work.iter().map(|row| row.delegation_id.clone()).collect();
        let thread = Thread {
            thread_id: opened.thread_id,
            saved: &saved,
            work: &work,
            contexts: &[],
            told: &told,
        };
        let begin = Begin {
            provider_session: opened.connection,
            principal: opened.owner,
            strategy: call.asked.strategy,
            contact: &call.asked.contact,
            direct_prefix: &ids::hex(16),
            thread,
            ids: Ids::new(&ids::hex(12)),
        };
        (Conversation::begin(begin, now_ms), history)
    });
    let Ok((mut machine, history)) = begun.await else {
        line.tell(Told::Close(ENDED_WELL, String::new())).await;
        return;
    };
    if let Some(second) = voice.machine() {
        second.languages = languages.clone();
        machine.use_gemini();
    } else if let Some(model) = voice.realtime_model() {
        if model == clarp_oracle::realtime::MODEL {
            machine.use_openai_realtime();
        } else {
            machine.use_elevenlabs();
        }
    }
    if no_cues {
        machine.without_earcons();
    }
    let mut session = Session {
        app,
        call: &call,
        check_input: machine.openai_realtime() || voice.personal_gemini(),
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
        session.handoff(what, voice.personal_gemini());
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
    // Of what the owner prepared for the contact, the voice is told the words.
    let prepared = call.asked.vocabulary.as_ref();
    let beginning = Beginning {
        // The model this Host advertises of its calls (`GET /oracle/status`): the same value.
        model: voice.realtime_model().unwrap_or(app.config.live_model),
        roster: Some(&roster),
        direct,
        vocabulary: prepared.map(|context| &context["terms"]),
        history: history.as_array().map_or(&[][..], Vec::as_slice),
        languages: &languages,
    };
    session
        .said
        .voice(json!({ "type": "session.start", "session": voice::beginning(&beginning) }));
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
    let ending = match result {
        Ok(end) => end,
        Err(Disconnected::Replaced) => Ending::Replaced,
        Err(Disconnected::Phone) => Ending::VoiceGone,
        Err(Disconnected::Provider) => {
            if voice.personal_gemini() && voice.machine().is_some_and(|s| !s.began) {
                // Includes late setup, a stalled setup write and an early
                // provider close. Never mark an ordinary hangup unhealthy.
                app.oracle.calls.health(false);
            }
            let _ = line
                .teller()
                .try_send(Told::Text(python::dumps_ascii(&voice_lost())));
            Ending::VoiceGone
        }
    };
    let close_by = Instant::now() + VOICE_ENDS_WITHIN;
    if matches!(ending, Ending::Left) {
        // The voice is told that the call is over, and given a moment to say that it took it.
        let bye = async {
            let _ = voice.send(app, json!({"type":"session.close"})).await;
            if voice.adapted() {
                return;
            }
            while let Some(Ok(said)) = voice.socket.next().await {
                let closed = matches!(&said, Message::Text(text) if text.as_str().contains("session.closed"));
                if closed || matches!(said, Message::Close(_)) {
                    break;
                }
            }
        };
        close_socket = tokio::time::timeout_at(close_by, bye).await.is_ok();
    }
    if !matches!(ending, Ending::Replaced) {
        // The end of the call is kept with its thread: a call that begins soon goes on as
        // this one.
        let now = session.now();
        session.machine.ends(now);
        let _ = session.keeps().await;
    }
    if let Some(used) = voice.used() {
        eprintln!(
            "oracleV2Close provider=gemini seconds={} voice_estimate_usd={} reconnects={}",
            used["seconds"],
            session.machine.usage()["voice_estimate_usd"],
            used["reconnects"]
        );
    }
    if close_socket && !matches!(ending, Ending::Replaced) {
        let _ = tokio::time::timeout_at(close_by, voice.socket.close(None)).await;
    }
    let _ = line
        .teller()
        .try_send(Told::Close(ENDED_WELL, String::new()));
    handoffs::closed(app, &call.owner, &call.token).await;
}

/// Process the two sockets on a single task. A pending routing decision
/// consumes a fixed prefix of both inputs before it may start an effect.
async fn drive(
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
    let mut signs_seen = line.signs_of_life();
    // The kinds of event of the voice no part of this Host reads, said once a call.
    let mut unread: std::collections::HashSet<String> = std::collections::HashSet::new();
    let check_input = session.check_input;
    let mut batch: Option<PendingInput> = None;
    let mut deferred: Option<DeferredReadout> = None;
    let (mut read_voice, mut read_phone) = (false, false);
    let ending = loop {
        // What the step before this told is said now, in its order; then what it said to
        // keep is kept.
        if !voice.current(app)
            || (voice.managed()
                && app
                    .fleet
                    .directory()
                    .by_session(&call.asked.contact)
                    .is_some_and(|member| !member.record.speaks_to_cloud()))
        {
            return Err(Disconnected::Provider);
        }
        // A verified tool receipt must survive even if takeover wins a
        // pending provider replacement or a write is cancelled.
        if matches!(session.pending, Some(Pending::Receipt(..))) && !session.keeps().await {
            break Ending::Left;
        }
        let mut outputs = std::mem::take(&mut session.said.0).into_iter();
        while let Some(output) = outputs.next() {
            if let Some((write, parts)) =
                take_readout(&session.machine, &mut session.buffered, &output)
            {
                if !readout_permitted(&mut handoff_tells, |what| {
                    session.handoff(what, voice.personal_gemini());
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
                    deferred = Some(DeferredReadout::new(
                        &session.machine,
                        write,
                        output,
                        outputs,
                    ));
                    (read_voice, read_phone) = (false, false);
                    break;
                }
                if !voice.current(app) {
                    return Err(Disconnected::Provider);
                }
                if !session
                    .deliver_readout(line, &mut stopped, voice, write, &parts)
                    .await?
                {
                    return Ok(Ending::Left);
                }
                continue;
            }
            match output {
                Output::Voice(event) => {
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
                    }
                    connected(line, &mut stopped, voice.send(app, event)).await?
                }
                Output::Hook(hook) => connected(line, &mut stopped, voice.hook(hook)).await?,
                Output::Phone(event) => {
                    let message = Told::Text(python::dumps_ascii(&event));
                    connected_by(line, &mut stopped, voice.deadline(), async {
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
            && connected(line, &mut stopped, voice.resume("go_away")).await?
        {
            // A resumed provider has a different receive buffer.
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
            // A kind of event of the voice nothing here reads (a session's standby, a kind to
            // come) is passed over, and said once a call by its type alone. What the Host put
            // there itself (`oracle_v2.*`, as a second voice's reconnect) is no such event.
            let own = event["type"]
                .as_str()
                .is_some_and(|kind| kind.starts_with("oracle_v2."));
            if !own
                && let Some(kind) = clarp_kernel::live_call::unread_voice_event(&event)
                && unread.insert(kind.clone())
            {
                eprintln!("oracleVoiceEventUnread type={kind}");
            }
            let now = session.now();
            session.machine.voice(&event, &mut session.said, now);
            continue;
        }
        if voice.setup_expired() {
            return Err(Disconnected::Provider);
        }
        if session.machine.closed() {
            // The voice said that the call is over.
            break Ending::VoiceGone;
        }
        if !session.keeps().await {
            break Ending::Left;
        }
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
            session.routed(Fed::Begin).await;
            continue;
        }
        if (deferred.is_some() || (check_input && session.pending.is_some())) && batch.is_none() {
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
        let deadline = voice.deadline();
        tokio::select! {
            biased;
            // A later call of the same phone takes this one's place.
            Some(()) = stopped.recv() => break Ending::Replaced,
            () = async {
                match deadline {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            } => return Err(Disconnected::Provider),
            Some(came) = comes.recv(), if batch.is_none() => {
                session.came(came).await;
                (read_voice, read_phone) = (false, false);
            }
            // What became of a handoff of this call, as its desk says to tell it.
            Some(what) = handoff_tells.recv() => session.handoff(what, voice.personal_gemini()),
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
                    // The voice ended the call in its own way: nothing more is said.
                    Some(Ok(Message::Close(_))) if !voice.adapted() => break Ending::VoiceGone,
                    other @ (Some(Ok(Message::Close(_))) | Some(Err(_)) | None) => {
                        if !voice.managed() {
                            match other {
                                Some(Ok(Message::Close(Some(frame)))) => {
                                    eprintln!(
                                        "oracleV2UpstreamClose code={} reason={:?}",
                                        frame.code, frame.reason
                                    );
                                }
                                Some(Err(err)) => eprintln!("oracleV2UpstreamError err={err}"),
                                _ => {}
                            }
                            if connected(line, &mut stopped, voice.resume("connection_lost")).await? {
                                batch = None;
                                continue;
                            }
                        }
                        return Err(Disconnected::Provider);
                    }
                    Some(Ok(_)) => None,
                };
                if let Some(event) = event.filter(Value::is_object) {
                    connected(line, &mut stopped, voice.receive(app,event)).await?;
                }
            }
            heard = tokio::time::timeout_at(phone_spoke + PHONE_IDLE, line.heard()), if !draining || (!read_phone && phone_ready) => {
                read_phone = true;
                if let Ok(Some(message)) = &heard {
                    if let Some(ready) = batch.as_mut() {
                        ready.took_phone();
                    }
                    if session.retired.discard(message) {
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
                    Ok(Some(Heard::Text(text))) => {
                        let now = session.now();
                        if voice.managed() && let Some(input) = super::super::managed::Input::phone(&text) {
                            session.said.voice(input);
                            continue;
                        }
                        let phoned = session.machine.phone(&text, &mut session.said, now);
                        if matches!(phoned, Phoned::Close { .. }) {
                            app.oracle.calls.closing(&call.owner);
                        }
                    }
                    Ok(Some(Heard::Bytes(_))) => {}
                    // It said nothing for a while, and was there all the same.
                    Err(_) if alive => {}
                    // The phone is gone, or it gave no sign of life for too long.
                    Ok(None) | Err(_) => break Ending::Left,
                }
            }
            _ = tick.tick(), if session.pending.is_none() && deferred.is_none() => {
                connected(line, &mut stopped, voice.flush_paused_input()).await?;
                // A tick can consume a result or attention cursor. No
                // automatic readout exists until provider setup succeeds.
                if voice.ready_for_readouts() {
                    session.ticked().await;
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
                        && ready.refresh(line, &mut voice.socket)?
                    {
                        continue;
                    }
                    if stopped.try_recv().is_ok() {
                        break Ending::Replaced;
                    }
                    if line.disconnected() {
                        break Ending::Left;
                    }
                    if let Ok(what) = handoff_tells.try_recv() {
                        session.handoff(what, voice.personal_gemini());
                        continue;
                    }
                    if voice.setup_expired() {
                        return Err(Disconnected::Provider);
                    }
                    batch = None;
                    if let Some(waiting) = deferred.take() {
                        waiting.resume(&mut session.machine, &mut session.said, &mut session.buffered);
                    } else {
                        session.dispatch().await;
                    }
                }
            }
        }
    };
    Ok(ending)
}

pub(in crate::oracle) fn routes() -> Router<App> {
    Router::new().route("/oracle/v2", get(socket))
}

#[cfg(test)]
mod oracle_readout_receipts;
