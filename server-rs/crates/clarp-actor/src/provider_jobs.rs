//! Provider tasks share the agent's job registry. A failed append must leave
//! both the projection and the transcript position at their previous values.
use super::*;
use clarp_kernel::provider_tasks::{
    self as rules, Attempt, EndedBy, Event, FinalRead, JournalEntry, Look, Observation, Place,
    Session, TurnLink, Visit,
};

/// Whether the end of this command is the Host's to see, though the agent's process lives: that has
/// nothing more to say of one that outlived its stop, and never had of one that the user's own
/// Claude Code started and someone wants ended.
fn ends_unsaid(one: &rules::Followed, job: &clarp_kernel::jobs::Job) -> bool {
    one.stopped || !one.place.ours && !job.metadata["ended_by"].is_null()
}

impl Actor {
    pub fn provider_session(&self, native: &str) -> Option<&Session> {
        self.provider_sessions.get(native)
    }
    pub fn provider_sessions(&self) -> impl Iterator<Item = (&String, &Session)> {
        self.provider_sessions.iter()
    }
    /// A runtime bound by an older Host has no provider cursor. Its first
    /// binding is already dated in the same log. Read it once and keep
    /// that time with the new cursor so pre-binding launches stay excluded.
    pub fn first_provider_binding(&self, native: &str) -> Result<Option<i64>, ActorError> {
        use clarp_kernel::agent::AgentEvent;
        use clarp_kernel::turn::TurnEvent;
        let mut after = 0;
        loop {
            let page = self.recorder.log().read_after(
                after,
                clarp_ports::log::Kinds::only(kind::AGENT_EVENT),
                BOOK_REPLAY_WINDOW,
            )?;
            let Some(last) = page.last() else {
                return Ok(None);
            };
            after = last.seq;
            for item in page {
                let event: AgentEvent = serde_json::from_slice(&item.body)
                    .map_err(|e| ActorError::Corrupt(e.to_string()))?;
                let id = match event {
                    AgentEvent::Adopted {
                        backend_session: Some(id),
                        ..
                    }
                    | AgentEvent::TookUp {
                        backend_session: id,
                        ..
                    }
                    | AgentEvent::ChangedTool {
                        backend_session: Some(id),
                        ..
                    }
                    | AgentEvent::Turn {
                        change:
                            TurnEvent::Bound {
                                backend_session: id,
                            },
                        ..
                    } => id,
                    _ => continue,
                };
                if id == native {
                    return Ok(Some(item.ts_ms));
                }
            }
        }
    }
    /// The attempt whose process runs: the live turn's, or that of the turn before, which can
    /// outlast its turn with the background commands it started.
    pub fn provider_attempt(&self) -> Option<Attempt> {
        let live = self
            .live
            .as_ref()
            .filter(|_| self.recorder.agent().live().is_some_and(Turn::has_process))
            .map(|live| Attempt {
                turn: live.turn.0,
                attempt: live.attempt,
            });
        live.or_else(|| self.lingering_attempt())
    }
    pub fn expire_provider_links(&mut self, native: &str, now: i64) -> Result<bool, ActorError> {
        let Some(saved) = self.provider_sessions.get(native) else {
            return Ok(false);
        };
        if saved.final_read.is_some() {
            return Ok(false);
        }
        let mut session = saved.clone();
        session.let_links_go(now);
        if session.links.len() == saved.links.len() {
            return Ok(false);
        }
        session.revision += 1;
        self.commit_provider(
            JournalEntry {
                native: native.into(),
                session,
                records: Vec::new(),
            },
            now,
        )?;
        Ok(true)
    }
    /// An interactive resume has a runtime lifetime but owns no managed
    /// attempt. Closing its terminal can make a task unknown, never stopped.
    pub fn provider_terminal(
        &mut self,
        native: &str,
        open: bool,
        now: i64,
    ) -> Result<(), ActorError> {
        let mut session = self
            .provider_sessions
            .get(native)
            .cloned()
            .unwrap_or_default();
        if session.bound_at == 0 {
            session.bound_at = now;
            session.cwd = self.profile.cwd.to_string_lossy().into_owned();
        }
        if session.newest_owner().is_some() {
            return Ok(());
        }
        let ended = (!open).then_some(now);
        if session.ended_at == ended && session.revision > 0 {
            return Ok(());
        }
        session.ended_at = ended;
        session.revision += 1;
        self.commit_provider(
            JournalEntry {
                native: native.into(),
                session,
                records: Vec::new(),
            },
            now,
        )?;
        Ok(())
    }
    /// Pin the end of the previous attempt before its successor's shim
    /// may append. Unread older records keep their original turn ownership.
    /// `kept` is the kept process the successor runs in, if it does: each
    /// later turn in that process leaves the owner as it is.
    pub fn provider_boundary(
        &mut self,
        native: &str,
        successor: Option<Attempt>,
        kept: Option<u32>,
        identity: (u64, u64, u64),
        now: i64,
    ) -> Result<(), ActorError> {
        let mut session = self
            .provider_sessions
            .get(native)
            .cloned()
            .unwrap_or_default();
        let previous = session.newest_owner();
        let same_process = kept.is_some() && session.kept == kept && previous.is_some();
        if same_process || previous == successor && session.kept == kept {
            return Ok(());
        }
        session.kept = kept;
        if previous != successor {
            let (device, inode, end) = identity;
            if session.bound_at == 0 {
                session.bound_at = now;
            }
            // An end alone says nothing of where the next attempt runs.
            if successor.is_some() || session.cwd.is_empty() {
                session.cwd = self.profile.cwd.to_string_lossy().into_owned();
            }
            let boundary = FinalRead {
                attempt: previous,
                successor,
                exited_at: now,
                device,
                inode,
                end,
            };
            if session.final_read.is_some() {
                session.following.push_back(boundary);
            } else {
                session.final_read = Some(boundary);
            }
        }
        session.revision += 1;
        self.commit_provider(
            JournalEntry {
                native: native.into(),
                session,
                records: Vec::new(),
            },
            now,
        )?;
        Ok(())
    }
    pub fn apply_provider_visit(
        &mut self,
        visit: Visit,
        now: i64,
        revision: impl Fn() -> u64,
    ) -> Result<Outputs, ActorError> {
        let previous = self
            .provider_sessions
            .get(&visit.native)
            .cloned()
            .unwrap_or_default();
        if previous.revision != visit.expected {
            return Ok(Outputs::default());
        }
        let mut next = previous.clone();
        next.cursor = visit.cursor;
        if next.bound_at == 0 {
            next.bound_at = visit.bound_at;
        }
        if next.cwd.is_empty() {
            next.cwd = self.profile.cwd.to_string_lossy().into_owned();
        }
        next.owner = visit.owner;
        next.final_read = visit.final_read;

        let mut records = Vec::new();
        for seen in &visit.actions {
            // A Claude Code that resumes the conversation says of each command of the process
            // before it that it was stopped, whether it runs or not. The Host looks by itself.
            let id = rules::job_id(&self.profile.agent_id, &visit.native, &seen.tool);
            let alone = next
                .links
                .get(&id)
                .is_some_and(|link| link.exited_at.is_some());
            if alone && seen.event.says_stopped() {
                continue;
            }
            let named = self.end_by_task(&visit.native, seen, &records);
            let seen = named.as_ref().unwrap_or(seen);
            let id = rules::job_id(&self.profile.agent_id, &visit.native, &seen.tool);
            // It was sent a signal, and runs all the same: it ends once nothing of it is left.
            if let Some(Look::Runs(place)) = seen
                .event
                .stopped_task()
                .and_then(|task| visit.looks.get(task))
            {
                next.outlived_its_stop(&id, place);
                if matches!(seen.event, Event::Finished { .. })
                    && let Some(record) = self.jobs.provider_observation(
                        &id,
                        &records,
                        Observation::Ending { by: EndedBy::Agent },
                        now,
                        &revision,
                    )
                {
                    records.push(record);
                }
                continue;
            }
            let waited = next.take_early(seen);
            for action in std::iter::once(seen).chain(&waited) {
                if let Some(record) = self.jobs.provider_observation(
                    &id,
                    &records,
                    Observation::Evidence {
                        native: &visit.native,
                        bound_at: next.bound_at,
                        action,
                    },
                    now,
                    &revision,
                ) {
                    if matches!(action.event, Event::Launch { .. })
                        && let Some(attempt) = visit.owner
                    {
                        next.links.entry(id.clone()).or_insert(TurnLink {
                            attempt,
                            exited_at: None,
                        });
                    }
                    records.push(record);
                }
            }
            let job = records.iter().rev().map(|r| &r.job).find(|j| j.id == id);
            next.keep_early(seen, job.or_else(|| self.jobs.get(&id)), now);
        }
        if visit.eof {
            next.forget_early(now);
        }
        // Real receipts in this visit win before an inferred exit. An
        // unresolved final boundary persists across bounded reads and reopen.
        let final_exit = next.final_read.clone().filter(|end| {
            visit.eof
                || next.cursor.device != end.device
                || next.cursor.inode != end.inode
                || next.cursor.offset >= end.end
        });
        if let Some(end) = &final_exit {
            for link in next
                .links
                .values_mut()
                .filter(|link| Some(link.attempt) == end.attempt)
            {
                link.exited_at.get_or_insert(end.exited_at);
            }
        }
        let ids: std::collections::BTreeSet<_> = self
            .jobs
            .active()
            .chain(records.iter().map(|r| &r.job))
            .filter(|j| {
                j.status.is_active()
                    && j.provider_owned()
                    && j.metadata["native_session_id"] == visit.native
            })
            .map(|j| j.id.clone())
            .collect();
        let mut reconciled = true;
        for id in ids {
            if records.len() >= rules::MAX_ACTIONS {
                reconciled = false;
                break;
            }
            let job = records.iter().rev().map(|r| &r.job).find(|j| j.id == id);
            let Some(job) = job.or_else(|| self.jobs.get(&id)) else {
                continue;
            };
            let task = job.metadata["provider_task_id"].as_str().unwrap_or("");
            let look = visit.looks.get(task);
            let exited = next
                .links
                .get(&id)
                .is_some_and(|link| link.exited_at.is_some());
            let followed = next.followed.get(&id);
            let left = exited || followed.is_some_and(|one| ends_unsaid(one, job));
            let theirs = followed.is_some_and(|one| !one.place.ours);
            if let Some(Look::Runs(place)) = look {
                // What the user's own Claude Code started was not left by the process that went.
                let alone = exited && place.ours;
                next.follow(&id, place, alone);
                let seen = if alone {
                    Observation::Alone
                } else {
                    Observation::Found
                };
                if let Some(r) = self
                    .jobs
                    .provider_observation(&id, &records, seen, now, &revision)
                {
                    records.push(r);
                }
                // While its process lives, that tells how the command does.
                continue;
            }
            // Its processes could not be read: it is looked at again with the next visit.
            if left && look.is_none() && visit.tasks.contains_key(task) {
                continue;
            }
            let mut outlived = theirs;
            if left && let Some(gone @ (Look::Ended(_) | Look::Lost)) = look {
                let by = serde_json::from_value(job.metadata["ended_by"].clone()).ok();
                outlived |= next.end(&id, gone, by);
            }
            // One that ended before its receipt was written cannot be found by its task.
            if left && (look == Some(&Look::Lost) || task.is_empty()) {
                if let Some(r) =
                    self.jobs
                        .provider_observation(&id, &records, Observation::Lost, now, &revision)
                {
                    records.push(r);
                }
                continue;
            }
            let link = next.links.get(&id);
            let seen_gone = left && matches!(look, Some(Look::Ended(_)));
            let exit = link.and_then(|link| link.exited_at);
            let command = if let Some(exit) = exit.or(seen_gone.then_some(now)) {
                let turn = link.map_or_else(String::new, |link| {
                    format!("{}:{}", link.attempt.turn, link.attempt.attempt)
                });
                if let Some(r) = self.jobs.provider_observation(
                    &id,
                    &records,
                    Observation::Exit { turn: &turn },
                    if outlived { now } else { exit },
                    &revision,
                ) {
                    records.push(r);
                }
                continue;
            } else if next.kept.is_some()
                && link.is_some_and(|link| Some(link.attempt) == next.newest_owner())
            {
                // The process that runs it lives: silence says nothing, however long.
                continue;
            } else {
                Observation::Age {
                    protected: link.is_some_and(|l| Some(l.attempt) == next.owner),
                }
            };
            if let Some(r) = self
                .jobs
                .provider_observation(&id, &records, command, now, &revision)
            {
                records.push(r);
            } else if let Some(r) = self.jobs.provider_observation(
                &id,
                &records,
                Observation::Reconcile {
                    ended: final_exit
                        .as_ref()
                        .map_or(next.ended_at.is_some(), |b| b.attempt.is_some()),
                },
                now,
                &revision,
            ) {
                records.push(r);
            }
        }
        if reconciled && let Some(end) = final_exit {
            next.ended_at = end.successor.is_none().then_some(end.exited_at);
            next.owner = end.successor;
            next.final_read = next.following.pop_front();
        }
        // An old end can require several batches on rejoin. Keep the
        // launch links until every task of that attempt has been settled.
        if next.final_read.is_none() {
            next.let_links_go(now);
        }
        // One that ended otherwise, by its notice or by someone's Stop, is not looked after.
        let over: Vec<String> = next
            .followed
            .keys()
            .filter(|id| {
                let job = records.iter().rev().map(|r| &r.job).find(|j| j.id == **id);
                let job = job.or_else(|| self.jobs.get(id));
                job.is_none_or(|job| !job.status.is_active())
            })
            .cloned()
            .collect();
        for id in over {
            next.followed.remove(&id);
        }
        if records.is_empty() && next == previous {
            return Ok(Outputs::default());
        }
        next.revision += 1;
        let entry = JournalEntry {
            native: visit.native,
            session: next,
            records,
        };
        self.commit_provider(entry, now)
    }
    /// An end that names its task alone, with the tool call of the job that has the task.
    fn end_by_task(
        &self,
        native: &str,
        seen: &rules::Evidence,
        records: &[clarp_kernel::jobs::JobRecord],
    ) -> Option<rules::Evidence> {
        let Event::Finished { task, .. } = &seen.event else {
            return None;
        };
        if !seen.tool.is_empty() || task.is_empty() {
            return None;
        }
        let pending = records.iter().rev().map(|record| &record.job);
        let job = pending.chain(self.jobs.active()).find(|job| {
            job.provider_owned()
                && job.metadata["native_session_id"] == native
                && job.metadata["provider_task_id"] == *task
        })?;
        Some(rules::Evidence {
            tool: job.metadata["tool_use_id"].as_str()?.to_owned(),
            ..seen.clone()
        })
    }
    /// A visit to the conversation `native`, with the commands the Host has to look at: one it
    /// has not found yet, and each whose Claude process has gone or may go in this visit.
    pub fn provider_visit(&self, native: &str) -> Visit {
        let session = self
            .provider_sessions
            .get(native)
            .cloned()
            .unwrap_or_default();
        let mut visit = session.visit(native.to_owned());
        for job in self
            .jobs
            .active()
            .filter(|job| job.provider_owned() && job.metadata["native_session_id"] == native)
        {
            let task = job.metadata["provider_task_id"].as_str().unwrap_or("");
            let one = session.followed.get(&job.id);
            let place = one.map(|one| one.place.clone());
            let goes = session.final_read.is_some()
                || one.is_some_and(|one| ends_unsaid(one, job))
                || session
                    .links
                    .get(&job.id)
                    .is_some_and(|link| link.exited_at.is_some());
            if !task.is_empty() && (goes || place.is_none()) {
                visit.tasks.insert(task.to_owned(), place);
            } else if let Some(place) = place.filter(|_| !task.is_empty()) {
                visit.held.insert(task.to_owned(), place);
            }
        }
        visit
    }
    /// The conversation and the task of the running background command of job `id`.
    pub fn provider_command(&self, id: &str) -> Option<(String, String)> {
        let job = self
            .jobs
            .get(id)
            .filter(|job| job.status.is_active() && job.provider_owned())?;
        let of = |key: &str| job.metadata[key].as_str().filter(|said| !said.is_empty());
        Some((
            of("native_session_id")?.to_owned(),
            of("provider_task_id")?.to_owned(),
        ))
    }
    /// Where the command of job `id` was last seen to run.
    pub fn provider_place(&self, native: &str, id: &str) -> Option<Place> {
        let session = self.provider_sessions.get(native)?;
        session.followed.get(id).map(|one| one.place.clone())
    }
    /// Someone wants the command of job `id` ended. Kept before anything is done to it, so that
    /// its end is not told as its own.
    pub fn provider_ending(
        &mut self,
        id: &str,
        by: EndedBy,
        now: i64,
        revision: impl Fn() -> u64,
    ) -> Result<Outputs, ActorError> {
        let Some((native, _)) = self.provider_command(id) else {
            return Ok(Outputs::default());
        };
        let asked = Observation::Ending { by };
        let record = self
            .jobs
            .provider_observation(id, &[], asked, now, &revision);
        let (Some(record), Some(saved)) = (record, self.provider_sessions.get(&native)) else {
            return Ok(Outputs::default());
        };
        let mut session = saved.clone();
        session.revision += 1;
        let entry = JournalEntry {
            native,
            session,
            records: vec![record],
        };
        self.commit_provider(entry, now)
    }
    /// The commands of the conversation `native` that a process of the Host started and still had
    /// when they were last looked at: job, task, and where each runs.
    pub fn provider_held(&self, native: &str) -> Vec<(String, String, Place)> {
        let Some(session) = self.provider_sessions.get(native) else {
            return Vec::new();
        };
        let held = session
            .followed
            .iter()
            .filter(|(_, one)| one.place.ours && !one.alone);
        held.filter_map(|(id, one)| {
            let (_, task) = self.provider_command(id)?;
            Some((id.clone(), task, one.place.clone()))
        })
        .collect()
    }
    /// The process that started these commands has gone as turn `turn` gets another one, and
    /// they run on: what the turn is told of that.
    pub fn provider_run_alone(
        &mut self,
        native: &str,
        jobs: &[String],
        turn: u64,
        now: i64,
    ) -> Result<Option<String>, ActorError> {
        let Some(saved) = self.provider_sessions.get(native) else {
            return Ok(None);
        };
        let mut session = saved.clone();
        session.run_alone(jobs);
        session.revision += 1;
        let entry = JournalEntry {
            native: native.into(),
            session,
            records: Vec::new(),
        };
        self.commit_provider(entry, now)?;
        self.tell_of_commands(native, turn, now)
    }
    /// What turn `turn`, about to start in the conversation `native`, is told of the commands
    /// that no Claude process holds. Written before the turn is launched, so that each is told
    /// once, whatever becomes of the Host in between.
    pub(crate) fn tell_of_commands(
        &mut self,
        native: &str,
        turn: u64,
        now: i64,
    ) -> Result<Option<String>, ActorError> {
        let Some(saved) = self.provider_sessions.get(native) else {
            return Ok(None);
        };
        let mut session = saved.clone();
        let title = |id: &str| {
            let job = self.jobs.get(id);
            job.map_or_else(String::new, |job| job.title.clone())
        };
        let told = session.tell(turn, title);
        if session != *saved {
            session.revision += 1;
            self.commit_provider(
                JournalEntry {
                    native: native.into(),
                    session,
                    records: Vec::new(),
                },
                now,
            )?;
        }
        Ok(told)
    }
    /// The job of a command that ended by itself with no Claude process to say so, where no turn
    /// was told of it yet: the agent, if it rests, is woken for it.
    pub fn owes_an_end(&self) -> Option<&str> {
        let native = self.recorder.agent().backend_session()?;
        let session = self.provider_sessions.get(native)?;
        let owed = session
            .ends
            .iter()
            .find(|end| end.told.is_none() && end.by.is_none())?;
        Some(&owed.job)
    }
    fn commit_provider(&mut self, entry: JournalEntry, now: i64) -> Result<Outputs, ActorError> {
        let bytes =
            serde_json::to_vec(&entry).map_err(|err| ActorError::Corrupt(err.to_string()))?;
        let mut batch = self.recorder.batch();
        batch.item(NewItem::new(kind::PROVIDER_JOBS, now, bytes));
        batch.commit()?;
        let mut out = Outputs::default();
        out.changed.jobs = !entry.records.is_empty();
        for record in entry.records {
            self.jobs.apply(&record);
            self.remember_job_event(&record);
        }
        self.provider_sessions.insert(entry.native, entry.session);
        Ok(out)
    }
}
