//! Fork spool pumping, reconciliation, deferred main launch, and halt/status helpers.

use super::*;

impl Actor {
    /// A note can be the fork's first and only visible output. Admit the message
    /// before the note in the same transaction, even if no tool event has arrived.
    pub(crate) fn write_fork_note(
        &mut self,
        turn: u64,
        note: &Entry,
        out: &mut Outputs,
        now_ms: i64,
    ) -> Result<bool, ActorError> {
        let Some(running) = self.fork.running.as_ref().filter(|r| r.turn.0 == turn) else {
            return Ok(false);
        };
        let mut record = self
            .fork
            .record
            .clone()
            .ok_or_else(|| ActorError::Corrupt("missing fork".into()))?;
        let asked = record
            .asked
            .iter_mut()
            .find(|a| a.turn == turn)
            .ok_or_else(|| ActorError::Corrupt("missing fork message".into()))?;
        let mut batch = self.recorder.batch();
        if !read_now(
            &mut batch,
            asked,
            (&running.message, record.session.as_deref()),
            out,
            now_ms,
        )? {
            return Ok(false);
        }
        asked.note_count += 1;
        asked.last_row = note.id().to_owned();
        batch.item(written(note, now_ms)?);
        batch.item(lane_item(&record, now_ms)?);
        batch.commit()?;
        self.fork.record = Some(record);
        Ok(true)
    }

    /// Reads on in the spool of the fork's turn that runs.
    pub(crate) fn pump_fork(&mut self, out: &mut Outputs, now_ms: i64) -> Result<(), ActorError> {
        loop {
            self.fork_show(now_ms);
            let Some(running) = self.fork.running.as_ref() else {
                return Ok(());
            };
            let turn = running.turn;
            let Some(mut record) = self.fork.record.clone() else {
                self.fork.running = None;
                return Ok(());
            };
            let Some(index) = record
                .asked
                .iter()
                .position(|asked| asked.turn == turn.0 && asked.stage == Stage::Running)
            else {
                self.fork.running = None;
                return Ok(());
            };
            let spool = self.profile.spool_path_of(turn, FORK_ATTEMPT);
            let read = SpoolReader::new(&spool)
                .read_window(record.asked[index].offset, u64::MAX, WINDOW)
                .map_err(|error| io_error(&spool, error))?;
            let empty = read.records.is_empty() && read.damaged.is_empty();
            if empty && !running.over {
                return Ok(());
            }
            out.damaged_lines += read.damaged.len();
            let main_session = self.recorder.agent().backend_session().map(str::to_owned);
            // Where the fork's tool is told to stop when its interpreter says it must not go on.
            let (halt_at, grace_ms) = (self.fork_socket(turn), self.profile.stop_grace_ms);
            let Some(running) = self.fork.running.as_mut() else {
                return Ok(());
            };
            let mut batch = self.recorder.batch();
            let mut signals = Vec::new();
            let mut aloud = Vec::new();
            let asked = &mut record.asked[index];
            for line in &read.records {
                let t = line.t;
                match &line.entry {
                    Line::Shim(ShimEvent::SpawnFailed { error }) => {
                        running.outcome.get_or_insert(RunOutcome::Failed {
                            reason: error.clone(),
                        });
                        running.over = true;
                    }
                    Line::Shim(ShimEvent::Exited { .. }) => running.over = true,
                    _ => {}
                }
                running.interpreter.on_record(line, &mut signals);
                for signal in signals.drain(..) {
                    let message = &running.message;
                    let piece = match signal {
                        Signal::Bound { backend_session }
                            if !backend_session.is_empty()
                                && Some(&backend_session) != main_session.as_ref()
                                && record.session.is_none() =>
                        {
                            record.session = Some(backend_session);
                            if asked.read {
                                batch.item(record_item(
                                    kind::FORK,
                                    turn_key(turn.0),
                                    &record.session,
                                    t,
                                )?);
                            }
                            continue;
                        }
                        Signal::Halt => {
                            out.actions.push(Action::Stop {
                                turn,
                                socket: halt_at.clone(),
                                grace_ms,
                            });
                            continue;
                        }
                        Signal::Ended(outcome) => {
                            running.outcome = Some(outcome);
                            continue;
                        }
                        Signal::Reply(mut reply) => {
                            if !read_now(
                                &mut batch,
                                asked,
                                (message, record.session.as_deref()),
                                out,
                                t,
                            )? {
                                continue;
                            }
                            reply.turn = turn.0;
                            reply.trace_id.clone_from(&message.trace_id);
                            reply.origin = message.origin.clone();
                            reply.backend_session.clone_from(&record.session);
                            reply.text = kept(std::mem::take(&mut reply.text), &reply.origin);
                            // Those who watch are shown the fork's turn while it is the one shown.
                            let shown = self
                                .fork
                                .shown
                                .as_mut()
                                .filter(|shown| shown.turn == turn)
                                .map(|shown| said::Shown {
                                    hub: &mut shown.hub,
                                    now: t,
                                    events: &mut shown.events,
                                });
                            let words = !reply.text.trim().is_empty();
                            let followed =
                                asked
                                    .open
                                    .reply(&reply.id, words, !reply.tools.is_empty(), shown);
                            follow(&mut batch, followed, turn, t)?;
                            if words {
                                asked.replied = for_the_note(&reply.text);
                            }
                            if message.speak {
                                let trace = reply.trace_id.as_deref();
                                for said in lines_of(&reply.id, reply.turn, &reply.text, trace, t) {
                                    batch.item(record_item(kind::LINE, said.id.clone(), &said, t)?);
                                    aloud.push(said);
                                }
                            }
                            Entry::Reply(reply)
                        }
                        Signal::Tool(mut call) => {
                            if !read_now(
                                &mut batch,
                                asked,
                                (message, record.session.as_deref()),
                                out,
                                t,
                            )? {
                                continue;
                            }
                            call.turn = turn.0;
                            call.trace_id.clone_from(&message.trace_id);
                            call.origin = message.origin.clone();
                            let known = running.first_written.contains_key(&call.id)
                                || running.calls.iter().any(|open| open.id == call.id);
                            if call.reply.is_none()
                                && (call.status == ToolStatus::Running || !known)
                            {
                                follow(&mut batch, asked.open.work(), turn, t)?;
                            }
                            if call.status == ToolStatus::Running && !known {
                                let summary = summarize(&call.name, &call.input).summary;
                                asked
                                    .did
                                    .push(for_the_note(&format!("{}: {summary}", call.name)));
                            }
                            running.calls.retain(|open| open.id != call.id);
                            if call.status == ToolStatus::Running {
                                running.calls.push(call.clone());
                            }
                            Entry::Tool(call)
                        }
                        Signal::Notice(notice) if asked.read => Entry::Notice(notice),
                        // What the fork does as it runs is shown as the turn the user talks to.
                        Signal::Glimpse(glimpse) => {
                            // A plan that changes is work, as in the agent's own turn.
                            if let clarp_kernel::live::Glimpse::Plan { steps, .. } = &glimpse
                                && let Some(followed) = asked.open.plan(steps)
                            {
                                follow(&mut batch, followed, turn, t)?;
                            }
                            if let Some(shown) =
                                self.fork.shown.as_mut().filter(|shown| shown.turn == turn)
                            {
                                let events = shown.hub.show(&glimpse, Some(&shown.name), t);
                                shown.events.extend(events);
                            }
                            continue;
                        }
                        _ => continue,
                    };
                    if piece.part_of().is_none() {
                        asked.last_row = piece.id().to_string();
                    }
                    let at = match &piece {
                        Entry::Tool(call) if call.reply.is_none() => {
                            *running.first_written.entry(call.id.clone()).or_insert(t)
                        }
                        _ => t,
                    };
                    batch.item(written(&piece, at)?);
                }
            }
            asked.offset = read.next_offset;
            let over = running.over;
            if over {
                let outcome = match running.outcome.take() {
                    _ if running.stopped => RunOutcome::Stopped {
                        by: clarp_kernel::control::USER.to_owned(),
                    },
                    Some(RunOutcome::Completed | RunOutcome::Stopped { .. })
                        if asked.read && !asked.replied_visibly() =>
                    {
                        RunOutcome::Interrupted {
                            reason: "the fork ended without sending a reply".to_owned(),
                        }
                    }
                    Some(outcome) => outcome,
                    None => RunOutcome::Interrupted {
                        reason: "the fork's tool ended and nothing said how".to_owned(),
                    },
                };
                // A message the user stopped before the fork began to answer is settled as
                // stopped, as a stopped turn's message is: it enters the conversation now, with
                // its end, and is not given back to run later.
                let admitted = asked.read;
                if !admitted && running.stopped {
                    read_now(
                        &mut batch,
                        asked,
                        (&running.message, record.session.as_deref()),
                        out,
                        now_ms,
                    )?;
                }
                if asked.read {
                    if admitted {
                        record.begun = record.session.is_some();
                        // A provider that replied without naming its session cannot be resumed.
                        record.broken |= !record.begun;
                        if matches!(outcome, RunOutcome::Completed)
                            && let Some(fork_session) = &record.session
                            && let Some((persona, session)) = &running.primed_with
                        {
                            self.fork.primed =
                                Some((fork_session.clone(), persona.clone(), session.clone()));
                        }
                    } else if !record.begun {
                        if self.backend.names_fork_session() {
                            // The copy may have been made before Stop. Name a fresh one.
                            let fresh = format!(
                                "{}:{}",
                                record.session.as_deref().unwrap_or_default(),
                                turn.0
                            );
                            record.session = clarp_kernel::takeover::prompt_uuid(&fresh);
                        } else {
                            record.session = None;
                        }
                    }
                    asked.stage = Stage::Finished;
                    asked.stopped = running.stopped;
                    let (status, failed) = match &outcome {
                        RunOutcome::Completed => ("completed", None),
                        RunOutcome::Stopped { .. } => ("stopped", None),
                        RunOutcome::Failed { reason } => ("failed", Some(reason.as_str())),
                        RunOutcome::Interrupted { reason } => {
                            ("interrupted", Some(reason.as_str()))
                        }
                    };
                    if let Some(reason) = failed {
                        asked.failed = Some(for_the_note(reason));
                        let name = attempt_of(turn_name(&running.message.id), FORK_ATTEMPT);
                        let notice = ending_notice(
                            turn,
                            &name,
                            "turn-interrupted",
                            reason,
                            running.message.trace_id.clone(),
                        );
                        asked.last_row = notice.id().to_string();
                        batch.item(written(&notice, now_ms)?);
                    }
                    if status != "completed" {
                        for mut call in running.calls.drain(..) {
                            call.status = ToolStatus::Interrupted;
                            call.ended_at_ms = Some(now_ms);
                            let at = match call.reply {
                                None => running
                                    .first_written
                                    .get(&call.id)
                                    .copied()
                                    .unwrap_or(now_ms),
                                Some(_) => now_ms,
                            };
                            batch.item(written(&Entry::Tool(call), at)?);
                        }
                    }
                    let end = TurnEnd {
                        id: format!("t-{}", turn.0),
                        turn: turn.0,
                        closes: asked.last_row.clone(),
                        status: status.to_owned(),
                        never_ran: None,
                        replaced_by: None,
                        started_at_ms: Some(running.started_at_ms),
                        ended_at_ms: now_ms,
                        tool_count: u32::try_from(asked.did.len()).unwrap_or(u32::MAX),
                        trace_id: running.message.trace_id.clone(),
                        model: None,
                        tokens_in: None,
                        tokens_out: None,
                        context_tokens: None,
                        cost_micros: None,
                        provider_usage: Vec::new(),
                        cost_so_far: None,
                        total: None,
                        limits: None,
                        note_count: asked.note_count,
                        reason: match &outcome {
                            RunOutcome::Completed => None,
                            RunOutcome::Stopped { by } => {
                                Some(clarp_kernel::conversation::stopped_sentence(by, ""))
                            }
                            RunOutcome::Failed { reason } | RunOutcome::Interrupted { reason } => {
                                Some(clarp_kernel::conversation::interrupted_sentence(reason))
                            }
                        },
                        kind: match &outcome {
                            RunOutcome::Failed { reason } => {
                                Some(failures::classify_error(reason).to_owned())
                            }
                            _ => None,
                        },
                    };
                    batch.item(written(&Entry::TurnEnd(end), now_ms)?);
                    self.fork.ended = Some((turn, status, failed.map(str::to_owned)));
                    // The agent's own turn may have settled it already, when it ended first.
                    let _ = batch.command(Command::JoinSettled { turn }, now_ms);
                    if asked.needs_answer() {
                        // Reserve a separate main turn in this very append. Reuse the
                        // original WAITING item (including trace and speech settings).
                        // Batch::enter sees its MESSAGE key and writes no second bubble.
                        // Later keeps it out of steering and gathering. User priority
                        // puts it ahead of background coordination without preemption.
                        record.broken = true;
                        record.handback = Some(batch.agent().next_turn().0);
                        batch
                            .command(
                                Command::Accept {
                                    message_seq: asked.message_seq,
                                    origin: running.message.origin.clone(),
                                    admission: clarp_kernel::turn::Admission::Later,
                                    coordination: None,
                                    user_word: true,
                                },
                                now_ms,
                            )
                            .map_err(clarp_kernel::journal::JournalError::Refused)?;
                    }
                } else if running.stopped {
                    // The agent's own turn took it back already: a Stop still means it does
                    // not run.
                    let by = clarp_kernel::control::USER.to_owned();
                    let _ = batch.command(Command::Withdraw { turn, by }, now_ms);
                    asked.stage = Stage::GivenBack;
                    self.fork.ended = Some((turn, "interrupted", None));
                } else {
                    self.fork.ended = Some((turn, "interrupted", None));
                    // Nothing of it reached the user: its message stays the agent's own, and
                    // runs when the agent's turn ends. The fork takes nothing more.
                    eprintln!(
                        "clarp-host: agent {}: its fork could not answer turn {}: {outcome:?}",
                        self.profile.session, turn.0
                    );
                    record.broken = true;
                }
                if record.broken {
                    for asked in &mut record.asked {
                        if matches!(asked.stage, Stage::Waiting | Stage::Running) && !asked.read {
                            asked.stage = Stage::GivenBack;
                        }
                    }
                }
            }
            batch.item(lane_item(&record, now_ms)?);
            let committed = batch.commit()?;
            self.fork.record = Some(record);
            for said in &aloud {
                self.speech.apply(said);
                out.changed.speech = true;
            }
            self.unstored_changes = 0;
            out.changed.conversation = true;
            out.changed.queue = true;
            if over {
                self.fork.running = None;
                if !self.profile.keep_spools {
                    let _ = std::fs::remove_file(self.profile.spool_path_of(turn, FORK_ATTEMPT));
                    let _ = std::fs::remove_file(self.profile.stdin_path_of(turn, FORK_ATTEMPT));
                }
                // The original main turn may already have ended. In that case
                // Accept started the recovery immediately.
                self.carry_out(committed.effects, out, now_ms)?;
                self.fork_next(out, now_ms)?;
                return Ok(());
            }
        }
    }

    /// Nothing answers at the shim of the fork's turn any more, or it could not be started.
    pub(crate) fn fork_gone(
        &mut self,
        turn: TurnId,
        attempt: u32,
        reason: &str,
        now_ms: i64,
    ) -> Result<Outputs, ActorError> {
        let mut out = Outputs::default();
        self.pump_fork(&mut out, now_ms)?;
        #[cfg(target_os = "linux")]
        if self.fork_follows(turn, attempt) {
            // A disconnected fork may still be acting on the user's message.
            // Recover the proof from the beginning, even after a restart.
            let path = self.profile.spool_path_of(turn, attempt);
            let launch = SpoolReader::new(&path)
                .read_window(0, u64::MAX, 2)
                .map_err(|error| io_error(&path, error))?;
            for record in launch.records {
                if let Line::Shim(ShimEvent::Prepared { pid, owner }) = record.entry
                    && !crate::orphan::process_ended(pid, &owner)
                        .map_err(|error| io_error(&path, error))?
                {
                    out.actions.push(Action::ForkFollow {
                        turn,
                        attempt,
                        socket: self.fork_socket(turn),
                    });
                    return Ok(out);
                }
            }
        }
        if let Some(running) = self.fork.running.as_mut()
            && running.turn == turn
            && attempt == FORK_ATTEMPT
        {
            running.over = true;
            running.outcome.get_or_insert(RunOutcome::Interrupted {
                reason: reason.to_owned(),
            });
            self.pump_fork(&mut out, now_ms)?;
        }
        self.fork_reconcile(&mut out, now_ms)?;
        self.resume_deferred(&mut out, now_ms)?;
        Ok(out)
    }

    /// What the agent's own turn gave back is the fork's no more: a message the fork had not
    /// read when that turn ended runs as the agent's own, and the fork's tool that still had
    /// it is stopped, whatever it would say.
    pub(crate) fn fork_reconcile(
        &mut self,
        out: &mut Outputs,
        now_ms: i64,
    ) -> Result<(), ActorError> {
        let Some(mut record) = self.fork.record.clone().filter(|record| {
            record.state == State::Open
                || (record.handback.is_some() && matches!(record.state, State::Offered { .. }))
        }) else {
            return Ok(());
        };
        let agent = self.recorder.agent();
        let joins = agent.joins();
        let mut changed = false;
        // A withdrawn handback or one stopped before spawn must not leave
        // the lane permanently broken, or ask another turn to answer it.
        if let Some(target) = record.handback
            && agent.live().map(Turn::id) != Some(TurnId(target))
            && !agent.waiting().any(|queued| queued.id.0 == target)
        {
            record.state = State::Closed;
            record.session = None;
            self.fork.primed = None;
            changed = true;
        }
        for asked in &mut record.asked {
            if matches!(asked.stage, Stage::Waiting | Stage::Running)
                && !asked.read
                && !joins.contains_key(&TurnId(asked.turn))
            {
                asked.stage = Stage::GivenBack;
                changed = true;
                if self
                    .fork
                    .running
                    .as_ref()
                    .is_some_and(|running| running.turn.0 == asked.turn)
                {
                    self.fork.running = None;
                    out.actions.push(Action::Stop {
                        turn: TurnId(asked.turn),
                        socket: self
                            .profile
                            .socket_path_of(TurnId(asked.turn), FORK_ATTEMPT),
                        grace_ms: self.profile.stop_grace_ms,
                    });
                }
            }
        }
        if !changed {
            return Ok(());
        }
        let mut batch = self.recorder.batch();
        batch.item(lane_item(&record, now_ms)?);
        batch.commit()?;
        self.fork.record = Some(record);
        self.fork_next(out, now_ms)
    }

    /// The note that opens the agent's own turn `turn`, where its fork has done what it was
    /// asked: the fork is then over. The same note opens another attempt of that turn. A
    /// turn of the Host's own (`skip`: a compaction, an opening) is not given it.
    pub(crate) fn fork_note(
        &mut self,
        turn: TurnId,
        skip: bool,
        out: &mut Outputs,
        now_ms: i64,
    ) -> Result<Option<String>, ActorError> {
        if skip {
            return Ok(None);
        }
        self.fork_reconcile(out, now_ms)?;
        let Some(record) = self.fork.record.as_ref() else {
            return Ok(None);
        };
        // A different turn can already be starting when the fork finishes.
        // Its prompt must never consume a handback, even if it too is public.
        if record.asked.iter().any(Asked::needs_answer)
            && (record.handback.is_some_and(|target| target != turn.0)
                || self.audience_of(turn)? != clarp_kernel::coordination::USER)
        {
            return Ok(None);
        }
        match record.state {
            // Another attempt of the turn that has it is told it again.
            State::Merged { into } | State::Offered { into } if into == turn.0 => {
                return Ok(note(record));
            }
            // The turn it was offered to never ran its tool: this one is given it.
            State::Offered { .. } | State::Open => {}
            State::Merged { .. } | State::Closed => return Ok(None),
        }
        let busy = self.fork.running.is_some()
            || record
                .asked
                .iter()
                .any(|asked| matches!(asked.stage, Stage::Waiting | Stage::Running));
        if busy {
            return Ok(None);
        }
        let told = note(record);
        let mut record = record.clone();
        record.state = match told {
            Some(_) => State::Offered { into: turn.0 },
            None => {
                record.session = None;
                self.fork.primed = None;
                State::Closed
            }
        };
        let mut batch = self.recorder.batch();
        batch.item(lane_item(&record, now_ms)?);
        batch.commit()?;
        self.fork.record = Some(record);
        Ok(told)
    }

    pub(crate) fn defer_launch(&mut self, turn: TurnId, message_seq: u64, attempt: u32) {
        self.fork.deferred = Some((turn, message_seq, attempt));
    }

    pub(crate) fn launch_deferred(&self, turn: TurnId) -> bool {
        self.fork
            .deferred
            .is_some_and(|(deferred, _, _)| deferred == turn)
    }

    pub(crate) fn undefer_launch(&mut self) {
        self.fork.deferred = None;
    }

    /// Nothing holds the launch any more (the fork's turn and the turn before's process are
    /// over): the agent's own turn that waited starts, opening with the fork's note where
    /// there is one, if it still holds the agent.
    pub(crate) fn resume_deferred(
        &mut self,
        out: &mut Outputs,
        now_ms: i64,
    ) -> Result<(), ActorError> {
        if self.fork_runs() || self.lingers() {
            return Ok(());
        }
        let Some((turn, message_seq, attempt)) = self.fork.deferred.take() else {
            return Ok(());
        };
        let still = matches!(
            self.recorder.agent().live(),
            Some(Turn::Starting(starting)) if starting.id == turn && starting.attempt == attempt
        );
        if still {
            self.start(turn, message_seq, attempt, out, now_ms)?;
        }
        Ok(())
    }

    /// Whether a turn of the agent's conversation fork runs now.
    pub fn fork_runs(&self) -> bool {
        self.fork.running.is_some()
    }

    /// `POST /stop` while the fork answers stops the fork's turn, and only that: it is the
    /// turn the user talks to. Answers whether one ran.
    pub fn fork_halt(&mut self) -> (bool, Outputs) {
        let mut out = Outputs::default();
        let Some(running) = self.fork.running.as_mut() else {
            return (false, out);
        };
        running.stopped = true;
        let turn = running.turn;
        out.actions.push(Action::Stop {
            turn,
            socket: self.fork_socket(turn),
            grace_ms: self.profile.stop_grace_ms,
        });
        (true, out)
    }

    /// The fork's turn that runs, as it is shown: its number, when it began, and its name.
    pub(crate) fn fork_held(&self) -> Option<(TurnId, i64, String)> {
        let running = self.fork.running.as_ref()?;
        let message = &running.message;
        let name = crate::shown_name(message.trace_id.as_deref(), &message.id);
        Some((running.turn, running.started_at_ms, name))
    }
}
