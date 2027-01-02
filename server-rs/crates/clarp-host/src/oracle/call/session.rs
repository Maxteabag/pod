//! Active Oracle voice call session loop, provenance recording, and WebSocket route.

use super::super::upstream::ReadoutReceipt;
use super::input::{Disconnected, PendingInput, RetiredInput, connected, connected_by};
use super::*;
use clarp_kernel::artifacts::shared::Side;
use clarp_kernel::oracle::conversation::{Fragment, ReadoutWrite};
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

mod beside;
mod drive;
mod mind;
mod readout;
mod setup;
use drive::drive;
use readout::{DeferredReadout, Gather, readout_permitted, retain_after_hold, take_readout};
pub(super) use setup::Prepared;

struct Launched {
    place: (i64, usize),
    // The drive loop owns its event queue and can drop an unread Done on
    // takeover. Keep just this action's admission until Done is consumed.
    operation: oneshot::Receiver<tools::Done>,
    // A worker can still be inside the book write when the call ends.
    pending: Option<threads::PendingOperation>,
}

/// The receipt of an action, between its writing and its step of the routing.
#[derive(Default, PartialEq, Eq)]
enum Recorded {
    /// None is on its way.
    #[default]
    No,
    /// It was written down: what the talk says of it is kept before anything else is done.
    ToKeep,
    /// Its step waits for the delegations, and nothing is told of them before it.
    Waits,
}

/// A checkpoint of the talk that is on its way to the store.
struct Saving {
    /// The words that left the thread's window with it, for the case that it fails.
    past: Vec<(usize, Fragment)>,
    kept: tokio::task::JoinHandle<Result<(), &'static str>>,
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
    recorded: Recorded,
    came: mpsc::UnboundedSender<Came>,
    /// What was to be kept of the talk could not be, once in this call: said once.
    unkept: bool,
    /// The checkpoint that is being written beside the talk, at most one at a time.
    saving: Option<Saving>,
    /// The look at this call's delegations that a tick asked for.
    looking: beside::Beside<Vec<Delegation>>,
    /// PCM and Done already admitted by the phone at an input handoff.
    retired: RetiredInput,
    /// The agent that thinks behind the voice, in a call that has one.
    mind: Option<mind::Mind>,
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

    /// The delegations of this call, as the book has them when it is asked. The book, or an
    /// agent that something was handed to, can be slow to answer: a step of a routing asks
    /// from a task of its own and has them by the way to its call, never in the call's task.
    fn rows(&self) -> impl Future<Output = Vec<Delegation>> + Send + 'static {
        let (app, owned) = (self.app.clone(), self.machine.owned().clone());
        async move {
            if owned.is_empty() {
                return Vec::new();
            }
            let rows = delegations::rows_of(&app, &owned).await;
            rows.unwrap_or_default()
        }
    }

    /// The same for a tick. `None`: they are slow to come, and a later tick has them.
    async fn rows_in_time(&mut self) -> Option<Vec<Delegation>> {
        if self.machine.owned().is_empty() {
            return Some(Vec::new());
        }
        let rows = self.rows();
        self.looking.answer(|| rows).await
    }

    /// The talk as it is kept now, with the mark of a tool that has a part in it.
    fn talk_to_keep(&mut self) -> Option<Value> {
        if self.call.by_a_tool.is_so() {
            self.machine.has_a_tool_in_it();
        }
        self.machine.to_keep()
    }

    /// What the conversation said to keep of the talk is kept. `false`: the thread is no
    /// longer this call's, and the call is over. What is too much to keep, or what the store
    /// could not take, ends nothing: the call goes on, and a call that goes on in its place
    /// reads what was kept last. That it was not kept is said once a call, and not what.
    async fn keeps(&mut self) -> bool {
        self.keep_with(None).await
    }

    /// The same, beside the talk: a slow disk delays what is kept, never the sound or the
    /// answer. One checkpoint is written at a time; what is said meanwhile waits for the
    /// next. The end of the call, and whatever has to be kept before it is acted on, waits
    /// for it ([`Self::keeps`]).
    async fn keeps_apart(&mut self) -> bool {
        if self
            .saving
            .as_ref()
            .is_some_and(|saving| !saving.kept.is_finished())
        {
            return true;
        }
        if !self.settled().await {
            return false;
        }
        let Some(state) = self.talk_to_keep() else {
            return true;
        };
        let past = self.machine.past();
        let (app, rows, now_ms) = (self.app.clone(), past.clone(), self.app.clock.now_ms());
        let (thread, owner, connection) = (
            self.call.thread_id.clone(),
            self.call.owner.clone(),
            self.call.token.clone(),
        );
        let kept = tokio::spawn(async move {
            let opened = Opened {
                thread_id: &thread,
                owner: &owner,
                connection: &connection,
            };
            let kept = with_memory(&app, |memory| {
                memory.save(opened, &state, now_ms)?;
                memory.keep_past(opened, &rows)
            });
            kept.await.unwrap_or(Err(threads::STORE_FAILED))
        });
        self.saving = Some(Saving { past, kept });
        true
    }

    /// What became of the checkpoint that is being written, once it is.
    async fn settled(&mut self) -> bool {
        let Some(saving) = self.saving.take() else {
            return true;
        };
        let kept = saving.kept.await.unwrap_or(Err(threads::STORE_FAILED));
        self.judged(kept, saving.past)
    }

    fn judged(&mut self, kept: Result<(), &'static str>, past: Vec<(usize, Fragment)>) -> bool {
        let Err(why) = kept else {
            return true;
        };
        self.machine.past_unwritten(past);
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

    async fn keep_with(&mut self, pending: Option<threads::PendingOperation>) -> bool {
        // An older checkpoint must never be written over a newer one.
        if !self.settled().await {
            return false;
        }
        let Some(mut state) = self.talk_to_keep() else {
            return true;
        };
        if let Some(pending) = pending {
            pending.remember(&mut state);
        }
        let past = self.machine.past();
        let (opened, now_ms) = (self.opened(), self.app.clock.now_ms());
        let kept = with_memory(self.app, |memory| {
            memory.save(opened, &state, now_ms)?;
            memory.keep_past(opened, &past)
        });
        let kept = kept.await.unwrap_or(Err(threads::STORE_FAILED));
        self.judged(kept, past)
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

    /// One step of the routing that is under way that looks at none of the delegations, and
    /// what it needs next is set going.
    async fn routed(&mut self, fed: Fed<'_>) {
        if self.check_input && matches!(fed, Fed::Failed) {
            self.pending = Some(Pending::Failed);
            return;
        }
        self.apply(fed, &[]).await;
    }

    fn gather(&mut self, route: &mut Route, fed: Fed<'_>, rows: &[Delegation], now: Now) -> Step {
        let before = self.said.0.len();
        let mut wire = Gather::route(&mut self.machine, route, &mut self.said, &mut self.buffered);
        let step = self.machine.route_step(route, fed, rows, &mut wire, now);
        if self.machine.live_webrtc() {
            for output in &mut self.said.0[before..] {
                if let Output::Voice(event) = output
                    && matches!(
                        event["type"].as_str(),
                        Some("session.thinking.append" | "session.commentary.append")
                    )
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
                let rows = self.rows();
                tokio::spawn(async move {
                    let answer = router::asked(&app, &key, routing::request(&question)).await;
                    let answer = match answer {
                        Some(answer) => Some((answer, rows.await)),
                        None => None,
                    };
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
                let by_a_tool = self.call.by_a_tool.is_so();
                tokio::spawn(async move {
                    let wanted = (name.as_str(), &arguments, call_id.as_str());
                    let who = ((who.0.as_str(), by_a_tool), who.1.as_str());
                    let done = tools::execute_for_call(&app, who, wanted, direct.as_deref()).await;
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

    /// What was just made ready goes on at once where the voice binds its actions to no words
    /// of the user's; elsewhere the driver reads what has come in first.
    async fn unless_input_is_checked(&mut self) {
        if !self.check_input {
            self.dispatch().await;
        }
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
                // Each agent says what it last talked of, and the book what became of the
                // work: asked beside the talk. Whether the user is still quiet when they
                // have answered is looked at in the step itself.
                let (app, came) = (self.app.clone(), self.came.clone());
                let (contact, rows) = (self.call.asked.contact.clone(), self.rows());
                tokio::spawn(async move {
                    // Selected direct contacts are checked in apply.
                    let contact_there = contact == rules::INTERNAL_PRIMARY_SESSION
                        && super::super::ensure_internal_primary(&app).await.is_ok();
                    let (roster, rows) = tokio::join!(tools::router_roster(&app, &contact), rows);
                    let _ = came.send(Came::Looked {
                        roster,
                        contact_there,
                        rows,
                    });
                });
            }
            Came::Looked {
                roster,
                contact_there,
                rows,
            } => {
                self.pending = Some(Pending::Quiet {
                    roster,
                    contact_there,
                    rows,
                });
                self.unless_input_is_checked().await;
            }
            Came::Answer(Some((answer, rows))) => {
                self.pending = Some(Pending::Answer(answer, rows));
                self.unless_input_is_checked().await;
            }
            Came::Written(Some(path)) => self.routed(Fed::Written(&path)).await,
            Came::Answer(None) | Came::Written(None) => self.routed(Fed::Failed).await,
            Came::Asked(taken) => self.mind_asked(taken),
            Came::Done(done) => {
                if let Some(action) = self.doing.take()
                    && let Some(receipt) = self.record_tool(action.place, done).await
                {
                    self.recorded = Recorded::ToKeep;
                    let (rows, came) = (self.rows(), self.came.clone());
                    tokio::spawn(async move {
                        let _ = came.send(Came::Recorded(receipt, rows.await));
                    });
                } else {
                    self.routed(Fed::Failed).await;
                }
            }
            Came::Recorded(receipt, rows) => {
                self.recorded = Recorded::No;
                self.pending = Some(Pending::Receipt(receipt, rows));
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
        self.mind_speaks().await;
        let now = self.now();
        let looks = self.machine.tick(&mut self.said, now);
        let Some(rows) = self.rows_in_time().await else {
            return;
        };
        if self.machine.live_webrtc() {
            self.said.phone(webrtc::work(&rows));
        }
        let waits = looks.then(|| {
            // The voice runs at somebody's service: it has people by name, and the card itself
            // shows how they are reached.
            let listed = library::inbox(self.app, Side::Narrator, true, false);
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
            // Quiet maintenance questions belong in Updates only. Exclude
            // them before they can take an ordinary decision's place.
            listed.retain(|row| {
                row["agent_id"]
                    .as_str()
                    .and_then(|id| directory.by_id(id))
                    .is_some_and(|member| !member.record.is_janitor)
                    && eligible(row)
            });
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

mod carry;
pub(super) use carry::{carried, carried_webrtc};

pub(in crate::oracle) fn routes() -> Router<App> {
    Router::new()
        .route("/oracle/v2", get(socket))
        .route("/oracle/realtime", get(socket))
        .merge(webrtc::routes())
}

#[cfg(test)]
mod operation_receipts;
#[cfg(test)]
mod oracle_readout_receipts;
