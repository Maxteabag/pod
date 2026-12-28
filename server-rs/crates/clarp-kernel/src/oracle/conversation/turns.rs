//! Oracle conversation turn ticking and relay scheduling.

use super::*;

mod handoffs;

/// Said with an answer whose request the voice has already spoken to. Whether what it said
/// was the answer or only an acknowledgement is for the voice to judge.
const SPOKEN_ALREADY: &str = "You have already spoken to the user since this request. If you \
    answered it then, do not answer it again: say only what the text below corrects or adds \
    that matters, and nothing if it adds nothing. If you only acknowledged it, tell the answer \
    now.\n\n";

/// A pending part refers to existing relay text by key. A new tool
/// answer moves into the queue with its first part.
#[derive(Debug, Clone)]
pub(super) struct Readout {
    write: ReadoutWrite,
    part: Part,
    /// The original delegation's agent, never the call's current contact.
    /// Tool relays have no delegation. Missing attribution on a result
    /// must not give it permission to leave the Host.
    author: Option<String>,
}

#[derive(Debug, Clone)]
struct Part {
    key: String,
    next: usize,
    auto: usize,
    verbatim: bool,
    served: bool,
    stopped: bool,
    /// Transcript keys are reused. A new tool answer must not displace
    /// the previous text and its position until this part is written.
    replacement: Option<Box<Relay>>,
}

enum Reading {
    Announce,
    Continue,
    Request {
        start: usize,
        resumed: bool,
        verbatim: bool,
    },
}

impl Conversation {
    /// The user has spoken in this call and the voice has answered: said once it is so.
    fn opening_done(&mut self) -> bool {
        if !self.opening_answered && self.user_spoke_at.is_some_and(|at| self.last_output > at) {
            self.opening_answered = true;
        }
        self.opening_answered
    }

    /// Nobody speaks, nothing is routed, no part of a text is being read, and the user has
    /// been silent for a while: something new can be told without sounding like an answer.
    fn between_turns(&self, speaking: bool, now: Now) -> bool {
        !speaking
            && self.routing == 0
            && !self.relay_busy(now)
            && now.ms - self.last_input.max(self.last_transcript) >= RESULT_SILENCE_MS
    }

    /// Time passed, the first half: the phone is told when the voice fell silent, and cues
    /// that waited for that are played. Says whether this is the moment to tell the voice of
    /// something that waits for the user: then the Host reads what waits, and hands it to
    /// the second half ([`Self::ticked`]).
    pub fn tick(&mut self, wire: &mut dyn Wire, now: Now) -> bool {
        if self.closing || self.closed {
            return false;
        }
        if self.speaking && now.ms - self.last_output > QUIET_AFTER_MS {
            self.speaking = false;
            self.drain_audio(wire);
        }
        self.flush_cues(wire, now);
        // The agent in the call tells of its own work.
        if self.held || self.thinks_behind() || !self.opening_done() {
            return false;
        }
        if self
            .last_looked
            .is_some_and(|at| now.ms - at < ATTENTION_EVERY_MS)
        {
            return false;
        }
        self.last_looked = Some(now.ms);
        self.between_turns(self.speaking, now)
            && self
                .last_told
                .is_none_or(|at| now.ms - at >= ATTENTION_APART_MS)
    }

    /// Time passed, the second half. `rows`: the delegations of this call, as the book has
    /// them now, in the order they are to be told in. `waiting`: what waits for the user,
    /// where the first half asked for it and the Host could read it. What is said back is
    /// to be kept.
    pub fn ticked(
        &mut self,
        rows: &[Delegation],
        waiting: Option<Waiting>,
        wire: &mut dyn Wire,
        now: Now,
    ) -> Option<Claim> {
        if self.held {
            return None;
        }
        let claim = waiting.and_then(|waiting| self.tell_what_waits(waiting, wire, now));
        for row in rows.iter().filter(|row| !row.status.active()) {
            if !self.results_seen.insert(row.delegation_id.clone()) {
                continue;
            }
            let called_off = row.status == Status::Cancelled;
            if !called_off && !self.background.contains(&row.delegation_id) {
                self.pending.push(row.clone());
            }
        }
        // A part that is handed over now is something the Host told the voice: a result
        // waits its while after it, as after anything else.
        if self.readouts.is_empty() {
            self.advance_relay(rows, wire, now);
        }
        // A guard of time, not a turn the voice declared: a result is told when nothing
        // else is going on.
        if !self.readouts.is_empty()
            || self.pending.is_empty()
            || !self.between_turns(false, now)
            || now.ms - self.last_output < AFTER_OUTPUT_MS
            || now.ms - self.last_append < AFTER_APPEND_MS
        {
            return claim;
        }
        let row = self.pending.remove(0);
        let id = row.delegation_id.clone();
        if self.relay_for(&row).is_none() {
            // Its names leave no room for text. results_seen keeps this row
            // from looping in this call without recording a fictitious send.
            return claim;
        }
        // Whether it is told is decided before its cue. An answer the contact gave once is
        // told once, under whatever delegations it ended.
        let finding = self.findings.get(&id).and_then(Option::as_ref);
        let previous = finding.and_then(|key| self.forwarded.get(key));
        let told_before = previous.is_some_and(|told| python::truthy(told) && *told != json!(id));
        let remaining = self.relays.get(&id).map_or(0, Relay::remaining);
        if told_before || remaining == 0 {
            // Told under another delegation, or read to its end on request.
            self.last_append = now.ms;
            self.results_sent.insert(id);
            self.checkpoint(now);
        } else {
            if row.status == Status::Completed {
                self.cue("result", "", wire, now);
            }
            // An answer read part of the way is gone on with where the reading stopped.
            self.send_part(&id, Reading::Announce, None, Some(&row), wire, now);
            // A queued cue or append can still fail. Keep this row first.
            if !self.readouts.is_empty() {
                self.pending.insert(0, row);
            }
        }
        claim
    }

    /// Tells the voice of one thing that waits for the user, and no more: the first it was
    /// not told of yet.
    fn tell_what_waits(
        &mut self,
        waiting: Waiting,
        wire: &mut dyn Wire,
        now: Now,
    ) -> Option<Claim> {
        let decisions = waiting.decisions.iter().map(|row| ("decision", row));
        let completions = waiting.completions.iter().map(|row| ("completion", row));
        for (kind, row) in decisions.chain(completions) {
            let (id, reference) = if kind == "decision" {
                (said(&row["decision_id"]), &row["updated_at"])
            } else {
                (said(&row["source_message_id"]), &row["reference_ts"])
            };
            let key = format!("{kind}:{id}");
            // What this call or an earlier one of the thread told its voice of is not told
            // again; and what is too old to bring up is not told at all: the agent's
            // conversation still has it.
            if !self.told.insert(key) || kind == "completion" && python::truthy(&row["stale"]) {
                continue;
            }
            let text = if kind == "decision" {
                attention::decision_text(row)
            } else {
                attention::completion_text(row)
            };
            let mut event = self.append_event("thinking", &text);
            let agent_id = row["agent_id"].as_str().unwrap_or_default().to_owned();
            let event_id = said(&event["event_id"]);
            if self.voice_protocol == VoiceProtocol::Gemini
                && self.strategy == Strategy::DirectContact
            {
                // The adapter checks the source again after the claim write.
                // Gemini itself receives only the content.
                let source = if kind == "decision" {
                    "oracle_decision"
                } else {
                    "oracle_completion"
                };
                event[source] = json!({"agent_id": agent_id, "id": id});
            }
            wire.voice(event);
            self.last_told = Some(now.ms);
            return Some(Claim {
                agent_id,
                event_id,
                kind,
                id,
                reference_ts: whole(reference),
            });
        }
        None
    }

    /// The relay of a delegation's answer, made where there is none yet, with where an
    /// earlier call stopped in it. Says the part it would go on with; `None`: its names
    /// leave no room for a text.
    fn relay_for(&mut self, row: &Delegation) -> Option<usize> {
        if let Some(relay) = self.relays.get(&row.delegation_id) {
            return Some(relay.next);
        }
        let mut relay = relay::result_relay(row, None).ok()?;
        let finding = match self.strategy {
            Strategy::DirectContact => finding_identity(row),
            Strategy::Operator | Strategy::AgentMind => None,
        };
        self.findings.insert(row.delegation_id.clone(), finding);
        if let Some(cursor) = self.cursors.get(&row.delegation_id).and_then(Value::as_i64) {
            let stopped = usize::try_from(cursor).unwrap_or(0);
            relay.next = stopped.min(relay.total());
            relay.sent = relay.next;
        }
        let next = relay.next;
        self.relays.insert(row.delegation_id.clone(), relay);
        Some(next)
    }

    /// Gemini can hand a request on and go on talking in the same turn. Whether it said
    /// anything in this call between the user's words this work came of and their next ones.
    fn spoken_to(&self, row: &Delegation) -> bool {
        if self.voice_protocol != VoiceProtocol::Gemini {
            return false;
        }
        let live = self.fragments.get(self.history_len..).unwrap_or_default();
        let asked = live.iter().rposition(|said| {
            said.of_user()
                && said.says_something()
                && said.at.is_some_and(|at| at <= row.created_at)
        });
        asked.is_some_and(|asked| {
            live[asked + 1..]
                .iter()
                .take_while(|said| !said.of_user())
                .any(Fragment::says_something)
        })
    }

    /// A second read in the same function sees the text of the first one.
    fn reading_relay(&mut self, key: &str) -> Option<&mut Relay> {
        if let Some(relay) = self
            .readouts
            .iter_mut()
            .rev()
            .filter(|r| r.part.key == key)
            .find_map(|r| r.part.replacement.as_deref_mut())
        {
            return Some(relay);
        }
        self.relays.get_mut(key)
    }

    /// Prepare one part. A queued write can still be cancelled, including
    /// while a later action of the same operator plan is running.
    fn send_part(
        &mut self,
        key: &str,
        reading: Reading,
        mut replacement: Option<Box<Relay>>,
        result: Option<&Delegation>,
        wire: &mut dyn Wire,
        now: Now,
    ) {
        let Some(relay) = replacement
            .as_deref_mut()
            .or_else(|| self.reading_relay(key))
        else {
            return;
        };
        let announced = matches!(reading, Reading::Announce);
        let (index, auto, served, resumed, verbatim) = match reading {
            Reading::Announce => (relay.next, 1, false, relay.next > 0, relay.verbatim),
            Reading::Continue => (relay.next, relay.auto + 1, false, false, relay.verbatim),
            Reading::Request {
                start,
                resumed,
                verbatim,
            } => (start, 1, true, resumed, verbatim),
        };
        let handed = Handed {
            served,
            resumed,
            pause_after: auto >= AUTO_PARTS,
        };
        let previous = std::mem::replace(&mut relay.verbatim, verbatim);
        let text = relay.part(index, handed);
        relay.verbatim = previous;
        let part = Part {
            key: key.to_owned(),
            next: index + 1,
            auto,
            verbatim,
            served,
            stopped: false,
            replacement,
        };
        let mut event = self.append_event("commentary", &text);
        // Put before the text once that has its size: no word of the answer gives way to it.
        if announced && index == 0 && result.is_some_and(|row| self.spoken_to(row)) {
            event["content"] = json!(format!("{SPOKEN_ALREADY}{}", said(&event["content"])));
        }
        if let Some(write) = wire.readout(event) {
            self.bind_gemini_readout(&write);
            let author = result
                .filter(|row| {
                    row.delegation_id == key
                        && row.owner_principal == self.principal
                        && !row.agent_id.is_empty()
                })
                .map(|row| row.agent_id.clone());
            self.readouts.push_back(Readout {
                write,
                part,
                author,
            });
        } else {
            self.written_part(part, now);
        }
    }

    pub fn next_readout(&self) -> Option<&ReadoutWrite> {
        self.readouts.front().map(|r| &r.write)
    }

    /// Check the whole write after any wait for a cue. A function can
    /// contain parts of several answers and receives a single receipt.
    /// Leave other work eligible and keep the last *written* cursor.
    pub fn permit_readout(&mut self, write: &ReadoutWrite, permits: impl Fn(&str) -> bool) -> bool {
        if self.next_readout() != Some(write) {
            return false;
        }
        let mut denied = false;
        for read in self.readouts.iter().take_while(|r| &r.write == write) {
            let key = &read.part.key;
            if self.findings.contains_key(key) && !read.author.as_deref().is_some_and(&permits) {
                // Do not replay a blocked cue every tick or hold up the
                // next agent. Nothing here silences a later call.
                self.pending.retain(|row| row.delegation_id != *key);
                if let Some(relay) = self.relays.get_mut(key) {
                    relay.held = true;
                }
                denied = true;
            }
        }
        if denied {
            self.discard_readout(write);
        }
        !denied
    }

    /// One function response can carry several parts. A different write
    /// (including a neutral close of another function) settles none of them.
    pub fn readout_written(&mut self, write: &ReadoutWrite, now: Now) {
        while self.next_readout() == Some(write)
            && let Some(readout) = self.readouts.pop_front()
        {
            self.written_part(readout.part, now);
        }
    }

    /// The call task discarded the whole unsent batch after a correction.
    /// No read position moves and an automatic result remains pending.
    pub fn discard_pending_readouts(&mut self) {
        self.readouts.clear();
    }

    pub fn discard_readout(&mut self, write: &ReadoutWrite) {
        self.readouts.retain(|r| &r.write != write);
    }

    pub(super) fn stop_readouts(&mut self, stopped: &BTreeSet<String>) {
        for readout in &mut self.readouts {
            readout.part.stopped |= stopped.contains(&readout.part.key);
        }
    }

    fn written_part(&mut self, part: Part, now: Now) {
        let key = part.key.as_str();
        if let Some(relay) = part.replacement {
            self.relays.insert(part.key.clone(), *relay);
        }
        let Some(relay) = self.relays.get_mut(key) else {
            return;
        };
        let next = part.next;
        relay.next = next;
        relay.sent = relay.sent.max(next);
        relay.auto = part.auto;
        relay.verbatim = part.verbatim;
        relay.sent_at_ms = now.ms;
        let paused = part.auto >= AUTO_PARTS && next < relay.total();
        let last = next == relay.total();
        // A stop that came after a requested read still holds its remainder.
        relay.held = part.stopped && !last;
        if part.served {
            if !relay.held {
                self.silenced.remove(key);
            }
        } else if part.auto == 1 {
            self.pending.retain(|row| row.delegation_id != key);
            if let Some(Some(finding)) = self.findings.get(key) {
                self.forwarded.insert(finding.clone(), json!(key));
            }
        }
        self.active = Some(key.to_owned());
        self.last_append = now.ms;
        // Where a conversation that was read out stopped is not kept: it is read anew.
        if !key.starts_with("transcript:") {
            self.cursors.insert(key.to_string(), json!(next));
            if self.cursors.len() > CURSORS_KEPT
                && let Some(oldest) = self.cursors.keys().next().cloned()
            {
                self.cursors.shift_remove(&oldest);
            }
        }
        // An answer paused at the most parts one request brings was paused on purpose: a
        // later call does not go on past it by itself; it is still read when asked for.
        if paused && self.findings.contains_key(key) {
            self.silenced.insert(key.to_string());
            // Nor this call: an answer that waits to be told, and was read on request, waits
            // no more.
            self.pending.retain(|row| row.delegation_id != key);
        }
        // An answer whose last part was handed over was told, however it was asked for.
        if let Some(finding) = self.findings.get(key).filter(|_| last).cloned() {
            self.results_sent.insert(key.to_string());
            self.results_seen.insert(key.to_string());
            self.pending.retain(|row| row.delegation_id != key);
            if let Some(finding) = finding {
                self.forwarded.entry(finding).or_insert_with(|| json!(key));
            }
        }
        self.checkpoint(now);
    }

    /// A text is still being read in parts: newer results wait behind it.
    fn relay_busy(&self, now: Now) -> bool {
        let Some(relay) = self.active_relay() else {
            return false;
        };
        if relay.remaining() == 0 || relay.held || relay.auto >= AUTO_PARTS {
            return false;
        }
        if self.last_transcript > relay.sent_at_ms {
            return false;
        }
        let unspoken = self.last_output <= relay.sent_at_ms;
        !(unspoken && now.ms - relay.sent_at_ms > RELAY_STALL_MS)
    }

    /// Hands over the next part once the voice has spoken the one before and gone quiet. The
    /// user speaking after a part, an interruption, or the most parts one request brings
    /// stop it until it is asked for again.
    fn advance_relay(&mut self, rows: &[Delegation], wire: &mut dyn Wire, now: Now) {
        let Some(relay) = self.active_relay() else {
            return;
        };
        if relay.remaining() == 0
            || relay.held
            || self.routing > 0
            || relay.auto >= AUTO_PARTS
            || self.last_transcript > relay.sent_at_ms
            || self.last_output <= relay.sent_at_ms
            || self.speaking
            || now.ms - self.last_output < QUIET_AFTER_MS
        {
            return;
        }
        let key = relay.key.clone();
        let result = rows.iter().find(|row| row.delegation_id == key);
        self.send_part(&key, Reading::Continue, None, result, wire, now);
    }

    /// The relay a request to read again means: the one that is named, the one that is being
    /// told, or the newest answer that says something and was not called off.
    fn latest_relay(&mut self, operation_id: &Value, rows: &[Delegation]) -> Option<String> {
        if python::truthy(operation_id) {
            let id = operation_id.as_str()?;
            if self.relays.contains_key(id) || self.readouts.iter().any(|r| r.part.key == id) {
                return Some(id.to_string());
            }
            let row = rows.iter().find(|row| row.delegation_id == id)?;
            return self.relay_for(row).map(|_| id.to_string());
        }
        if let Some(readout) = self.readouts.back() {
            return Some(readout.part.key.clone());
        }
        if let Some(active) = &self.active {
            return Some(active.clone());
        }
        let said_something = |row: &&Delegation| {
            !row.status.active()
                && row.status != Status::Cancelled
                && !(row.result_text.is_empty() && row.error.is_empty())
        };
        let mut answers: Vec<&Delegation> = rows.iter().filter(said_something).collect();
        answers.sort_by_key(|row| row.created_at);
        let newest = (*answers.last()?).clone();
        self.relay_for(&newest).map(|_| newest.delegation_id)
    }

    /// An answer that is kept is read again, or gone on with, and no agent is asked. Each of
    /// the three as the router wrote it: which answer, from which part, and whether word for
    /// word. Whether there was an answer to read.
    pub fn read_result(
        &mut self,
        (operation_id, from_part, verbatim): (&Value, &Value, &Value),
        rows: &[Delegation],
        wire: &mut dyn Wire,
        now: Now,
    ) -> bool {
        // Work that is named and not over has no answer yet, and says so.
        let named = operation_id
            .as_str()
            .filter(|_| python::truthy(operation_id));
        let unknown = named.filter(|id| !self.relays.contains_key(*id));
        let row = unknown.and_then(|id| rows.iter().find(|row| row.delegation_id == id));
        if let Some(row) = row.filter(|row| row.status.active()) {
            let word = row.status.word();
            let text = format!("The requested operation is {word}. Its result is not ready.");
            self.append("thinking", &text, wire);
            return true;
        }
        let Some(key) = self.latest_relay(operation_id, rows) else {
            self.append("thinking", NOTHING_KEPT, wire);
            return false;
        };
        // Consecutive reads in a single function build on each other
        // without publishing that position to the router or checkpoint.
        let pending = self
            .readouts
            .iter()
            .rev()
            .find(|r| r.part.key == key)
            .map(|r| (r.part.next, r.part.verbatim));
        let Some(relay) = self.reading_relay(&key) else {
            return false;
        };
        let verbatim = if verbatim.is_null() {
            pending.map_or(relay.verbatim, |(_, exact)| exact)
        } else {
            python::truthy(verbatim)
        };
        let named = from_part.as_i64().filter(|part| *part >= 1);
        let start = match named {
            Some(part) => {
                usize::try_from(part)
                    .unwrap_or(usize::MAX)
                    .min(relay.total())
                    - 1
            }
            None => pending.map_or(relay.next, |(next, _)| next),
        };
        if start >= relay.total() {
            if pending.is_none() {
                relay.verbatim = verbatim;
            }
            let written = std::mem::replace(&mut relay.next, start);
            let status = relay.status();
            relay.next = written;
            self.append("thinking", &status, wire);
            return true;
        }
        let resumed = start > 0 && from_part.is_null();
        self.send_part(
            &key,
            Reading::Request {
                start,
                resumed,
                verbatim,
            },
            None,
            rows.iter().find(|row| row.delegation_id == key),
            wire,
            now,
        );
        true
    }
}

/// What an answer of the contact is known by, whatever delegation it ended: the agent, the
/// session of its tool and the message. `None`: one of them is not known.
fn finding_identity(row: &Delegation) -> Option<String> {
    let agent = if row.agent_id.is_empty() {
        &row.session
    } else {
        &row.agent_id
    };
    let message = row.result_message_id.as_deref().unwrap_or("");
    let parts = [agent.as_str(), row.backend_session_id.as_str(), message];
    parts
        .iter()
        .all(|part| !part.is_empty())
        .then(|| digest(&python::dumps_ascii(&json!(parts))))
}

#[cfg(test)]
mod answered_twice;
#[cfg(test)]
mod oracle_readout_receipts;
