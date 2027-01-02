//! The turn queue of one chat (the Qt controller's turn-queue section):
//! the turns waiting behind the running one, and editing, sending or
//! deleting them. Every action reloads the queue it changed.

use std::collections::HashMap;

use clarp_core::chat_key::Session;
use clarp_core::json::{self, Object};
use clarp_net::by_agent;
use serde_json::{Value, json};

use crate::{Change, Engine};

#[derive(Default)]
pub(crate) struct TurnQueue {
    items: Vec<Value>,
    session: String,
    paused: bool,
    loading: bool,
    error: String,
    generation: u64,
    /// tag → the session whose queue the action changes
    action_sessions: HashMap<String, String>,
    /// A queue editor can stay open across an unrelated reload. Keep
    /// each outstanding PUT associated with the message it will change.
    edits: HashMap<String, (String, String)>,
    /// A delete in flight: its tag and what it removes.
    deletes: HashMap<String, Removed>,
    /// The message deleted last, with its chat, until it is put back or the
    /// queue is opened again.
    removed: Option<(String, Removed)>,
    /// The Send now tags in flight.
    sends: std::collections::HashSet<String>,
    /// Send now on a `queue_steer` Host, by the tag of its step in flight:
    /// a step the Host refuses (409) goes on to the next way of sending it
    /// now (`Step`), so a turn that cannot be steered is stopped instead,
    /// and one that ended meanwhile is sent to plainly.
    chains: HashMap<String, Chain>,
    /// A chip action keeps its session even when a different chat is opened,
    /// and whether an agent had the app do it.
    chip_actions: HashMap<String, (String, ChipStep, bool)>,
    /// The Host's answer to the last refused Send now (a turn still runs),
    /// and its chat. A reload keeps it: the Host reloads the queue with
    /// `queue-updated` on the same refusal.
    refused: String,
    refused_session: String,
    /// The Host lists `queue_steer`: a waiting message can be read into the
    /// running turn (`/steer`) or stop it and run now (`/take-over`).
    steer: bool,
    /// A read or an action was lost with its connection: the queue is read
    /// again on the next one, which says what became of it.
    owed: bool,
}

/// The Host feature that offers Steer now and Take over.
pub const STEER_FEATURE: &str = "queue_steer";

/// The ways of sending a waiting message now, in the order Send now tries
/// them after a refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Read into the running turn (`/steer`).
    Steer,
    /// Stop the running turn and run it (`/take-over`).
    TakeOver,
    /// Send it (`/send`): passes a held queue, refused while a turn runs.
    Send,
}

struct Chain {
    queue_id: String,
    tried: Vec<Step>,
    /// An agent had the app do it.
    agents: bool,
}

/// A waiting message that was deleted, as it goes back.
struct Removed {
    words: String,
    /// An agent had this app send it.
    agents: bool,
}

#[derive(Clone, Copy)]
enum ChipStep {
    Steer,
    ReadForTakeOver,
    TakeOver,
}

impl Engine {
    /// The loaded queue's items when it is `session`'s, else none.
    pub fn turn_queue(&self, session: &str) -> Vec<Value> {
        on_peer!(self.peer_ref(session), |engine, local| engine.turn_queue(local));
        if session.is_empty() || session != self.queue.session { Vec::new() } else { self.queue.items.clone() }
    }
    /// The chat whose queue is loaded (or loading).
    pub fn turn_queue_session(&self) -> &str {
        if let Some(session) = self.queue_peer_session() {
            return session;
        }
        &self.queue.session
    }
    pub fn turn_queue_paused(&self) -> bool {
        on_peer!(self.queue_peer_ref(), |engine, _local| engine.turn_queue_paused());
        self.queue.paused
    }
    pub fn turn_queue_loading(&self) -> bool {
        on_peer!(self.queue_peer_ref(), |engine, _local| engine.turn_queue_loading());
        self.queue.loading
    }
    /// The Host's answer to `session`'s last refused Send now, in its own
    /// words ("agent is still working"), or "".
    pub fn turn_queue_refusal(&self, session: &str) -> String {
        on_peer!(self.peer_ref(session), |engine, local| engine.turn_queue_refusal(local));
        if session.is_empty() || session != self.queue.refused_session { String::new() } else { self.queue.refused.clone() }
    }
    /// The Host offers Steer now (`queue_steer`) for `session`'s queue.
    pub fn turn_queue_steer(&self, session: &str) -> bool {
        on_peer!(self.peer_ref(session), |engine, local| engine.turn_queue_steer(local));
        self.queue.steer
    }
    pub(crate) fn queue_server_info(&mut self, info: &Object) {
        let has = info
            .get("capabilities")
            .and_then(|c| c.get("features"))
            .and_then(Value::as_array)
            .is_some_and(|features| features.iter().any(|f| f.as_str() == Some(STEER_FEATURE)));
        let owed = std::mem::take(&mut self.queue.owed);
        if has != self.queue.steer || owed {
            self.queue.steer = has;
            // Its items gain or lose `steerable`: read them again.
            let session = self.queue.session.clone();
            if !session.is_empty() {
                self.reload_local_queue(&session);
            }
        }
    }
    /// No request made on the old connection answers any more.
    pub(crate) fn settle_queue(&mut self) {
        let queue = &mut self.queue;
        let mut chats: Vec<String> = queue.action_sessions.drain().map(|(_, session)| session).collect();
        chats.extend(queue.chip_actions.drain().map(|(_, (session, ..))| session));
        queue.edits.clear();
        queue.deletes.clear();
        queue.sends.clear();
        queue.chains.clear();
        queue.owed |= queue.loading || !chats.is_empty();
        chats.sort_unstable();
        chats.dedup();
        self.changes.extend(chats.into_iter().map(Change::Queue));
    }

    /// Another Host's queue is never this one's, even under the same name.
    pub(crate) fn forget_queue(&mut self) {
        let generation = self.queue.generation + 1;
        let session = std::mem::replace(&mut self.queue, TurnQueue { generation, ..TurnQueue::default() }).session;
        if !session.is_empty() {
            self.changes.push(Change::Queue(session));
        }
    }

    pub fn turn_queue_error(&self) -> &str {
        on_peer!(self.queue_peer_ref(), |engine, _local| engine.turn_queue_error());
        &self.queue.error
    }

    pub fn load_turn_queue(&mut self, session: &str) {
        if session.is_empty() {
            return;
        }
        self.note_queue_host(session);
        on_peer!(self.peer_mut(session), |engine, local| engine.load_turn_queue(local));
        self.reload_local_queue(session);
    }

    // Cache maintenance is local to the engine that issued the request.
    // A late primary reply must never re-route actions on a peer dialog.
    fn reload_local_queue(&mut self, session: &str) {
        if self.queue.session != session {
            self.queue.items.clear();
            self.queue.paused = false;
        }
        self.queue.session = session.to_owned();
        self.queue.loading = true;
        self.queue.error.clear();
        self.queue.generation += 1;
        self.changes.push(Change::Queue(session.to_owned()));
        self.api.get(&format!("turn-queue:{}:{session}", self.queue.generation), "/turn-queue", &[("session", session)]);
    }

    fn queue_action(&mut self, method: &str, path: &str, body: Value) -> Option<String> {
        if self.queue.session.is_empty() {
            return None;
        }
        let tag = format!("queue-action:{}", uuid::Uuid::new_v4());
        self.queue.action_sessions.insert(tag.clone(), self.queue.session.clone());
        // A new action answers the last refusal.
        if self.queue.refused_session == self.queue.session {
            self.queue.refused.clear();
        }
        if path.ends_with("/send") || path.ends_with("/steer") || path.ends_with("/take-over") {
            self.queue.sends.insert(tag.clone());
            self.changes.push(Change::Queue(self.queue.session.clone()));
        }
        match method {
            "PUT" => self.api.put_json(&tag, path, body),
            "DELETE" => self.api.delete(&tag, path),
            _ => self.api.post_json(&tag, path, body, None),
        }
        Some(tag)
    }

    fn queue_item_path(id: &str) -> String {
        format!("/turn-queue/{}", clarp_core::endpoint::percent_encode_segment(id))
    }

    /// True until the Host has answered this message's pending edit.
    pub fn queued_turn_saving(&self, session: &str, queue_id: &str) -> bool {
        on_peer!(self.peer_ref(session), |engine, local| engine.queued_turn_saving(local, queue_id));
        self.queue.edits.iter().any(|(tag, (id, _))| {
            id == queue_id && self.queue.action_sessions.get(tag).is_some_and(|owner| owner == session)
        })
    }

    pub fn update_queued_turn(&mut self, queue_id: &str, text: &str) {
        on_peer!(self.queue_peer_mut(), |engine, _local| engine.update_queued_turn(queue_id, text));
        let text = text.trim();
        if !queue_id.is_empty() && !text.is_empty() && !self.queued_turn_saving(&self.queue.session, queue_id) {
            let mut body = json!({"text": text});
            self.ask_voice(&mut body);
            if let Some(tag) = self.queue_action("PUT", &Self::queue_item_path(queue_id), body) {
                self.queue.edits.insert(tag, (queue_id.to_owned(), text.to_owned()));
                self.changes.push(Change::Queue(self.queue.session.clone()));
            }
        }
    }

    pub fn delete_queued_turn(&mut self, queue_id: &str) {
        on_peer!(self.queue_peer_mut(), |engine, _local| engine.delete_queued_turn(queue_id));
        if !queue_id.is_empty() && !self.queued_turn_saving(&self.queue.session, queue_id) {
            let removed = Removed { words: self.queued_text(queue_id), agents: self.queued_for_agent(queue_id) };
            if let Some(tag) = self.queue_action("DELETE", &Self::queue_item_path(queue_id), Value::Null) {
                self.queue.deletes.insert(tag, removed);
            }
        }
    }

    fn queued_item(&self, queue_id: &str) -> Option<&Object> {
        self.queue
            .items
            .iter()
            .filter_map(Value::as_object)
            .find(|item| json::string(item, "queue_id") == queue_id || json::string(item, "id") == queue_id)
    }

    /// The message waits because an agent had this app send it.
    fn queued_for_agent(&self, queue_id: &str) -> bool {
        self.queued_item(queue_id).is_some_and(|item| {
            self.was_sent_for_agent(&self.queue.session, &format!("u-{}", json::string(item, "client_msg_id")))
        })
    }

    fn queued_text(&self, queue_id: &str) -> String {
        self.queued_item(queue_id)
            .map(|item| item.get("edit_text").and_then(Value::as_str).map(str::to_owned).unwrap_or_else(|| json::string(item, "text")))
            .unwrap_or_default()
    }

    /// A message of `session`'s queue was deleted and can be put back.
    pub fn queued_turn_removed(&self, session: &str) -> bool {
        on_peer!(self.peer_ref(session), |engine, local| engine.queued_turn_removed(local));
        self.queue.removed.as_ref().is_some_and(|(chat, _)| chat == session)
    }

    /// Nothing is left to put back.
    pub fn forget_removed_turn(&mut self, session: &str) {
        on_peer!(self.peer_mut(session), |engine, local| engine.forget_removed_turn(local));
        self.queue.removed = None;
    }

    /// Puts the message deleted last back, behind the others that wait.
    pub fn restore_removed_turn(&mut self, session: &str) {
        on_peer!(self.peer_mut(session), |engine, local| engine.restore_removed_turn(local));
        if let Some((_, removed)) = self.queue.removed.take_if(|(chat, _)| chat == session) {
            let agents = by_agent::acts() || removed.agents;
            by_agent::acting(agents, || self.send_to(&Session::new(session), &removed.words, true));
            self.changes.push(Change::Queue(session.to_owned()));
        }
    }

    /// Sends a queued turn now instead of after the running one. While the
    /// agent works, on a Host that offers it (`queue_steer`), "now" means now:
    /// the message is read into the running turn (`/steer`), or, where it
    /// cannot be, the running turn stops and this message runs
    /// (`/take-over`). `/send`
    /// alone only passes a held queue and is refused while a turn runs. An
    /// idle agent, or a Host without `queue_steer`, sends as before. A step
    /// the Host refuses goes on to the next (`queue_failure`).
    pub fn send_queued_turn(&mut self, queue_id: &str) {
        on_peer!(self.queue_peer_mut(), |engine, _local| engine.send_queued_turn(queue_id));
        if queue_id.is_empty() {
            return;
        }
        let busy = self.roster().find(&self.queue.session).is_some_and(|a| a.busy);
        let first = if !self.queue.steer || !busy {
            Step::Send
        } else if self.queued_steerable(queue_id) {
            Step::Steer
        } else {
            Step::TakeOver
        };
        self.queue_step(queue_id, first, Vec::new());
    }

    /// Reads a waiting message into the running turn now (`queue_steer`);
    /// where the turn cannot take it, it stops and the message runs.
    pub fn steer_queued_turn(&mut self, queue_id: &str) {
        on_peer!(self.queue_peer_mut(), |engine, _local| engine.steer_queued_turn(queue_id));
        if !queue_id.is_empty() {
            self.queue_step(queue_id, Step::Steer, Vec::new());
        }
    }

    /// Stops the running turn and runs this waiting message now
    /// (`queue_steer`); with no turn left to stop it is sent.
    pub fn take_over_queued_turn(&mut self, queue_id: &str) {
        on_peer!(self.queue_peer_mut(), |engine, _local| engine.take_over_queued_turn(queue_id));
        if !queue_id.is_empty() {
            self.queue_step(queue_id, Step::TakeOver, Vec::new());
        }
    }

    /// The loaded item may be read into the running turn: the Host says it
    /// is `steerable`, and it met the busy agent (not `kind: later`).
    fn queued_steerable(&self, queue_id: &str) -> bool {
        self.queue
            .items
            .iter()
            .find(|item| item.get("queue_id").or_else(|| item.get("id")).and_then(Value::as_str) == Some(queue_id))
            .is_some_and(|item| {
                item.get("steerable").and_then(Value::as_bool) == Some(true)
                    && item.get("kind").and_then(Value::as_str).is_none_or(|k| k == "waiting")
            })
    }

    /// Sends one step of Send now. A plain send says whether to speak the
    /// answer as the composer's send does (`synthesize_audio`): a Host that
    /// hears nothing speaks nothing.
    fn queue_step(&mut self, queue_id: &str, step: Step, mut tried: Vec<Step>) {
        if self.queued_turn_saving(&self.queue.session, queue_id) {
            return;
        }
        let (verb, mut body) = match step {
            Step::Steer => ("steer", json!({})),
            Step::TakeOver => ("take-over", json!({})),
            Step::Send => ("send", json!({"synthesize_audio": !self.muted})),
        };
        if step != Step::Send {
            self.ask_voice(&mut body);
        }
        let tag = self.queue_action("POST", &format!("{}/{verb}", Self::queue_item_path(queue_id)), body);
        if let Some(tag) = tag.filter(|_| self.queue.steer) {
            tried.push(step);
            self.queue.chains.insert(tag, Chain { queue_id: queue_id.to_owned(), tried, agents: by_agent::acts() });
        }
    }

    /// Act on the busy chat's chip. A take-over reads the current queue
    /// before choosing its oldest eligible owner message.
    pub fn act_on_queue_chip(&mut self, session: &str, steer_id: Option<&str>) -> bool {
        on_peer!(self.peer_mut(session), |engine, local| engine.act_on_queue_chip(local, steer_id));
        if !self.queue.steer || self.queue.session != session || session.is_empty() {
            return false;
        }
        if self.turn_queue_acting(session) {
            return true;
        }
        if let Some(id) = steer_id {
            if !self.queued_steerable(id) || !self.queue.items.iter().any(|item| clarp_core::queue_line::waiting_owner_id(item) == Some(id)) {
                return false;
            }
            self.post_chip_step(session, id, ChipStep::Steer);
        } else {
            self.read_for_chip_takeover(session);
        }
        true
    }

    fn chip_step(&mut self, session: &str, step: ChipStep) -> String {
        let tag = format!("queue-chip:{}", uuid::Uuid::new_v4());
        self.queue.chip_actions.insert(tag.clone(), (session.to_owned(), step, by_agent::acts()));
        if self.queue.refused_session == session {
            self.queue.refused.clear();
        }
        self.changes.push(Change::Queue(session.to_owned()));
        tag
    }

    fn read_for_chip_takeover(&mut self, session: &str) {
        let tag = self.chip_step(session, ChipStep::ReadForTakeOver);
        self.api.get(&tag, "/turn-queue", &[("session", session)]);
    }

    fn post_chip_step(&mut self, session: &str, id: &str, step: ChipStep) {
        // A fresh take-over read can resolve a different ID from the
        // original click, so check the final target here as well.
        if self.queued_turn_saving(session, id) {
            self.changes.push(Change::Queue(session.to_owned()));
            return;
        }
        let tag = self.chip_step(session, step);
        let verb = if matches!(step, ChipStep::Steer) { "steer" } else { "take-over" };
        let mut body = json!({});
        self.ask_voice(&mut body);
        self.api.post_json(&tag, &format!("{}/{verb}", Self::queue_item_path(id)), body, None);
    }

    fn refresh_after_chip(&mut self, session: &str) {
        if session == self.queue.session {
            self.reload_local_queue(session);
        } else {
            self.changes.push(Change::Queue(session.to_owned()));
        }
    }

    /// A Send now, steer or take-over of `session`'s runs: the line's
    /// action shows it is under way and takes no second press.
    pub fn turn_queue_acting(&self, session: &str) -> bool {
        on_peer!(self.peer_ref(session), |engine, local| engine.turn_queue_acting(local));
        self.queue.chip_actions.values().any(|(chat, ..)| chat == session)
            || self.queue.sends.iter().any(|tag| self.queue.action_sessions.get(tag).is_some_and(|s| s == session))
    }

    /// The next way to send a refused message now, or None when every way
    /// was refused.
    fn next_step(&self, chain: &Chain) -> Option<Step> {
        let steer = self.queued_steerable(&chain.queue_id).then_some(Step::Steer);
        [steer, Some(Step::TakeOver), Some(Step::Send)].into_iter().flatten().find(|step| !chain.tried.contains(step))
    }

    /// An event for the whole engine; the loaded queue follows its chat's
    /// `queue-updated`.
    pub(crate) fn lifecycle_event(&mut self, kind: &str, session: &str) {
        if kind == "queue-updated" && !session.is_empty() && session == self.queue.session {
            let session = session.to_owned();
            self.reload_local_queue(&session);
        }
    }

    pub(crate) fn queue_json(&mut self, tag: &str, object: &Object) -> bool {
        if let Some((session, step, agents)) = self.queue.chip_actions.remove(tag) {
            if matches!(step, ChipStep::ReadForTakeOver)
                && let Some(oldest) = json::array(object, "items").iter().find_map(clarp_core::queue_line::waiting_owner_id)
            {
                by_agent::acting(agents, || self.post_chip_step(&session, oldest, ChipStep::TakeOver));
            } else {
                self.refresh_after_chip(&session);
            }
            return true;
        }
        if let Some(rest) = tag.strip_prefix("turn-queue:") {
            let (generation, session) = rest.split_once(':').unwrap_or((rest, ""));
            if generation.parse::<u64>().ok() != Some(self.queue.generation) || session != self.queue.session {
                return true;
            }
            self.queue.items = json::array(object, "items");
            // Contract 197 publishes a turn-wide flag. A per-item flag, when
            // supplied, overrides it.
            if json::boolean(object, "steerable") {
                for item in &mut self.queue.items {
                    let steerable = clarp_core::queue_line::waiting_owner_id(item).is_some()
                        && item["kind"].as_str().is_none_or(|kind| kind == "waiting");
                    if let Some(fields) = item.as_object_mut() {
                        fields.entry("steerable".to_owned()).or_insert(Value::Bool(steerable));
                    }
                }
            }
            self.queue.paused = json::boolean(object, "paused");
            // The Host's queue is the truth: a count the agent list kept from
            // an older revision follows it (a stale strip never lingers).
            let revision = json::integer(object, "queue_revision").max(json::integer(object, "revision"));
            // A queue read can be the only notice of a change. Publish it
            // to the sidebar even if no queue-updated event reaches us.
            let count = self.queue.items.len() as i32;
            let paused = self.queue.paused;
            self.mutate_roster(|r| r.apply_queue_truth(session, count, paused, revision));
            // Nothing left waiting: nothing left refused.
            if self.queue.items.is_empty() && self.queue.refused_session == session {
                self.queue.refused.clear();
            }
            self.queue.loading = false;
            self.queue.error.clear();
            self.changes.push(Change::Queue(session.to_owned()));
        } else if tag.starts_with("queue-action:") {
            let edit = self.queue.edits.remove(tag);
            let deleted = self.queue.deletes.remove(tag).filter(|removed| !removed.words.trim().is_empty());
            self.queue.sends.remove(tag);
            let session = self.queue.action_sessions.remove(tag).unwrap_or_default();
            self.queue.chains.remove(tag);
            if let Some(removed) = deleted {
                self.queue.removed = Some((session.clone(), removed));
            }
            if !session.is_empty() && session == self.queue.session {
                // Retain the acknowledged baseline even if the following
                // GET fails. Drafts that arrived during the PUT are newer.
                if let Some((id, text)) = edit
                    && let Some(row) = self.queue.items.iter_mut().find(|item| {
                        item.get("queue_id").and_then(Value::as_str).filter(|s| !s.is_empty())
                            .or_else(|| item.get("id").and_then(Value::as_str)) == Some(id.as_str())
                    })
                {
                    row["text"] = Value::String(text);
                    if let Some(saved) = row.as_object_mut() {
                        saved.remove("edit_text");
                        saved.remove("edit_note");
                    }
                }
                self.reload_local_queue(&session);
            }
        } else {
            return false;
        }
        true
    }

    /// A queue failure is the queue's error, not the window's. A Send now
    /// the Host refused because a turn still runs (409) is its refusal, in
    /// the Host's words: the message waits on.
    pub(crate) fn queue_failure(&mut self, tag: &str, message: &str, status: u16) -> bool {
        if let Some((session, step, agents)) = self.queue.chip_actions.remove(tag) {
            let code = clarp_core::endpoint::refusal_code(message);
            match code {
                Some("not_steerable") if matches!(step, ChipStep::Steer) => {
                    by_agent::acting(agents, || self.read_for_chip_takeover(&session));
                }
                Some("no_turn_running" | "not_waiting") => self.refresh_after_chip(&session),
                _ => {
                    self.queue.refused = clarp_core::failure_text::plain(message, status);
                    self.queue.refused_session = session.clone();
                    self.changes.push(Change::Queue(session));
                }
            }
            return true;
        }
        let detail = clarp_core::failure_text::plain(message, status);
        if let Some(rest) = tag.strip_prefix("turn-queue:") {
            if rest.split(':').next().and_then(|g| g.parse::<u64>().ok()) != Some(self.queue.generation) {
                return true;
            }
            self.queue.loading = false;
        } else if tag.starts_with("queue-action:") {
            self.queue.edits.remove(tag);
            self.queue.deletes.remove(tag);
            if self.queue.action_sessions.get(tag) != Some(&self.queue.session) {
                self.queue.action_sessions.remove(tag);
                self.queue.chains.remove(tag);
                self.queue.sends.remove(tag);
                return true;
            }
            // Send now refused (a turn runs after all, it cannot be steered,
            // or it ended meanwhile): the next way of sending it now, until
            // none is left; then it waits on, and says so calmly.
            let chain = self.queue.chains.remove(tag);
            if let Some(chain) = chain.filter(|_| status == 409) {
                self.queue.sends.remove(tag);
                let session = self.queue.action_sessions.remove(tag).unwrap_or_default();
                if let Some(next) = self.next_step(&chain).filter(|_| session == self.queue.session) {
                    by_agent::acting(chain.agents, || self.queue_step(&chain.queue_id, next, chain.tried));
                } else {
                    self.queue.refused = clarp_core::queue_line::STILL_WAITING.to_owned();
                    self.queue.refused_session = session.clone();
                    self.changes.push(Change::Queue(session.clone()));
                    if session == self.queue.session {
                        self.reload_local_queue(&session);
                    }
                }
                return true;
            }
            let session = self.queue.action_sessions.remove(tag).unwrap_or_default();
            // Refused in the Host's words: a turn still runs, the message is
            // not steerable, another sender's, or already gone (404).
            if self.queue.sends.remove(tag) && matches!(status, 404 | 409) {
                let words = message.trim();
                // Without the computer's words, the transport put the status there.
                self.queue.refused = if !words.is_empty() && !words.starts_with(&status.to_string()) {
                    words.to_owned()
                } else if status == 404 {
                    // i18n: chat, line under the waiting messages, after "Not sent now: ": it was sent or removed meanwhile (lowercase)
                    clarp_core::tr!("the message is no longer waiting")
                } else {
                    // i18n: chat, line under the waiting messages, after "Not sent now: " (lowercase)
                    clarp_core::tr!("a turn still runs")
                };
                self.queue.refused_session = session.clone();
                self.changes.push(Change::Queue(session));
                return true;
            }
        } else {
            return false;
        }
        self.queue.error = detail;
        let session = self.queue.session.clone();
        self.changes.push(Change::Queue(session));
        true
    }
}

#[cfg(test)]
mod tests;
