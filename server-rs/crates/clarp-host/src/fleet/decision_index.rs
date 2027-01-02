//! A pending question may outlive both its loaded agent and this Host process.
//! Keep just its addresses, deadline and (while an answer is being written)
//! the original dismissal recipients. The agent book decides what happened.

use super::{Ask, Fleet, FleetHandle, reminders, shelf};
use crate::agent::Unavailable;
use crate::pusher::{Read, Reminder};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Weak, mpsc};
use std::time::Duration;

pub(crate) const TABLE: &str = "decision-owner";

#[derive(Clone, Serialize, Deserialize)]
struct Card {
    agent_id: String,
    session: String,
    artifact_id: String,
    // Nothing where an older Host wrote this down.
    #[serde(skip_serializing_if = "Option::is_none")]
    asked_at: Option<i64>,
    connector: Option<[u8; 32]>,
    due: Option<i64>,
    // A held answer has already dismissed the banner. Its owner is still
    // needed while the answer waits in the queue, even after the hold.
    // Only the original question expiry puts a hard limit on Undo.
    held: bool,
    // A crash between the agent commit and the fleet commit leaves this
    // marker. A question which is still pending must never send these clears.
    #[serde(skip_serializing_if = "Option::is_none")]
    closing: Option<Vec<Reminder>>,
    // A refused action may finish while another is still in the agent queue.
    // Only the last refusal may discard the prepared recipients.
    #[serde(skip)]
    actions: usize,
}

impl Card {
    /// The last caller to finish observes the authoritative decision after
    /// all the operations that shared this preparation.
    fn shares_preparation(&mut self, step: Step) -> bool {
        match step {
            Step::BeforeAction if self.closing.is_some() => {
                self.actions = self.actions.saturating_add(1);
                true
            }
            Step::AfterAction if self.actions > 1 => {
                self.actions -= 1;
                true
            }
            _ => false,
        }
    }

    fn read(&self, id: &str) -> Read {
        Read {
            agent_id: self.agent_id.clone(),
            session: self.session.clone(),
            decision_id: id.to_owned(),
            ..Default::default()
        }
    }
}

/// Older records contained only the immutable agent id.
pub(crate) fn owner(value: &[u8]) -> Option<String> {
    if value.starts_with(b"{") {
        serde_json::from_slice::<Card>(value)
            .ok()
            .map(|row| row.agent_id)
    } else {
        std::str::from_utf8(value).ok().map(str::to_owned)
    }
}

pub(crate) fn valid(value: &[u8]) -> bool {
    owner(value).is_some_and(|id| !id.is_empty())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    Asked,
    BeforeAction,
    AfterAction,
    Recover(u64),
}

pub(crate) enum Lookup {
    Artifact(String),
    Connector(String),
}

/// A question that waits for its answer.
pub(crate) struct OpenQuestion {
    pub agent_id: String,
    pub artifact_id: String,
    /// `None`: an older Host wrote it down.
    pub asked_at: Option<i64>,
}

impl FleetHandle {
    pub(crate) async fn decision_step(
        &self,
        agent_id: &str,
        id: &str,
        step: Step,
    ) -> Result<(), Unavailable> {
        self.ask(|answer| Ask::DecisionStep {
            agent_id: agent_id.to_owned(),
            id: id.to_owned(),
            step,
            answer,
        })
        .await
    }

    pub(crate) async fn decision_agents(&self, lookup: Lookup) -> Result<Vec<String>, Unavailable> {
        self.ask(|answer| Ask::DecisionAgents { lookup, answer })
            .await
    }

    /// Every question that waits for its answer, those of agents that lie closed included.
    pub(crate) async fn open_questions(&self) -> Result<Vec<OpenQuestion>, Unavailable> {
        self.ask(|answer| Ask::OpenQuestions { answer }).await
    }
}

#[derive(Default)]
pub(super) struct Pending {
    cards: HashMap<String, Card>,
    due: BTreeSet<(i64, String)>,
    tx: Weak<mpsc::Sender<Ask>>,
    serial: u64,
    recovering: HashMap<String, (u64, tokio::task::AbortHandle)>,
}

impl Pending {
    pub(super) fn open(fleet: &Fleet, tx: &Arc<mpsc::Sender<Ask>>) -> Result<Self, String> {
        let mut index = Self {
            tx: Arc::downgrade(tx),
            ..Default::default()
        };
        for (id, data) in fleet.kept(TABLE, None).map_err(|e| e.0)? {
            let Ok(mut card) = serde_json::from_slice::<Card>(&data) else {
                continue;
            };
            if fleet.gone.contains_key(&card.agent_id) {
                card.due = Some(fleet.now_ms());
            }
            // Leave all other archived agents dormant. Only an interrupted
            // action needs its authoritative answer checked on startup.
            let interrupted = card.closing.is_some();
            index.insert(id.clone(), card);
            if interrupted {
                index.recover(fleet, &id);
            }
        }
        Ok(index)
    }

    /// Only the local read and storage transaction are retried here. The
    /// immutable recovery number fences a completion that was in flight when
    /// a newer action or a deletion cancelled the original check.
    pub(super) fn recover(&mut self, fleet: &Fleet, id: &str) {
        if self.recovering.contains_key(id) {
            return;
        }
        let Some(card) = self.cards.get_mut(id).filter(|c| c.closing.is_some()) else {
            return;
        };
        let directory = fleet.directory.borrow();
        let Some(member) = directory.by_id(&card.agent_id) else {
            return;
        };
        let agent = member.agent.clone();
        let agent_id = card.agent_id.clone();
        card.actions = 0;
        self.serial = self.serial.wrapping_add(1);
        let serial = self.serial;
        let weak = self.tx.clone();
        let key = id.to_owned();
        let handle = fleet.works.runtime.spawn(async move {
            let mut delay = 1;
            loop {
                if weak.strong_count() == 0 {
                    return;
                }
                if agent.queue().await.is_ok() {
                    let Some(tx) = weak.upgrade() else { return };
                    let (answer, reply) = tokio::sync::oneshot::channel();
                    if tx
                        .send(Ask::DecisionStep {
                            agent_id: agent_id.clone(),
                            id: key.clone(),
                            step: Step::Recover(serial),
                            answer,
                        })
                        .is_err()
                    {
                        return;
                    }
                    drop(tx);
                    if !matches!(reply.await, Ok(Err(_))) {
                        return;
                    }
                }
                tokio::time::sleep(Duration::from_secs(delay)).await;
                delay = (delay * 2).min(60);
            }
        });
        self.recovering
            .insert(id.to_owned(), (serial, handle.abort_handle()));
    }

    fn cancel_recovery(&mut self, id: &str) {
        if let Some((_, handle)) = self.recovering.remove(id) {
            handle.abort();
        }
    }

    /// An answer with Undo can still be taken out of a busy agent's queue
    /// after the hold. Only retire it once it has been delivered and there
    /// is no waiting turn. Never wake a dormant agent for this housekeeping.
    pub(super) fn prune_delivered(&mut self, fleet: &mut Fleet) {
        let finished: Vec<_> = {
            let directory = fleet.directory.borrow();
            self.cards
                .iter()
                .filter_map(|(id, card)| {
                    if !card.held || card.closing.is_some() {
                        return None;
                    }
                    let view = directory.by_id(&card.agent_id)?.agent.view();
                    if view.glanced
                        || view.broken.is_some()
                        || view.status.queue_depth != 0
                        || !view.status.waiting.is_empty()
                    {
                        return None;
                    }
                    let decision = view.books.artifacts.of_decision(id)?.decision.as_ref()?;
                    (decision.status != "pending"
                        && decision.delivery.as_ref()?.status == "delivered")
                        .then(|| id.clone())
                })
                .collect()
        };
        for id in finished {
            if let Err(why) = self.store(fleet, &id, None, false) {
                fleet.works.log.unkept(TABLE, &why.0);
                break;
            }
        }
    }

    fn insert(&mut self, id: String, card: Card) {
        if let Some(at) = card.due {
            self.due.insert((at, id.clone()));
        }
        self.cards.insert(id, card);
    }

    pub(super) fn agents(&self, lookup: &Lookup) -> Vec<String> {
        let connector = match lookup {
            Lookup::Connector(id) => Some(<[u8; 32]>::from(Sha256::digest(id.as_bytes()))),
            _ => None,
        };
        self.cards
            .values()
            .filter(|card| match lookup {
                Lookup::Artifact(id) => &card.artifact_id == id,
                Lookup::Connector(_) => !card.held && card.connector == connector,
            })
            .map(|card| card.agent_id.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    pub(super) fn open_questions(&self) -> Vec<OpenQuestion> {
        let open = self.cards.values().filter(|card| !card.held);
        open.map(|card| OpenQuestion {
            agent_id: card.agent_id.clone(),
            artifact_id: card.artifact_id.clone(),
            asked_at: card.asked_at,
        })
        .collect()
    }

    pub(super) fn wait(&self, now: i64, fallback: Duration) -> Duration {
        self.due.first().map_or(fallback, |(at, _)| {
            fallback.min(Duration::from_millis(at.saturating_sub(now).max(0) as u64))
        })
    }

    pub(super) fn removed(&mut self, fleet: &mut Fleet, session: &str) {
        let now = fleet.now_ms();
        for (id, card) in &mut self.cards {
            if card.session == session && fleet.gone.contains_key(&card.agent_id) {
                if let Some(at) = card.due.replace(now) {
                    self.due.remove(&(at, id.clone()));
                }
                self.due.insert((now, id.clone()));
            }
        }
        self.expire(fleet);
    }

    pub(super) fn expire(&mut self, fleet: &mut Fleet) {
        let now = fleet.now_ms();
        while self.due.first().is_some_and(|(at, _)| *at <= now) {
            let Some((_, id)) = self.due.pop_first() else {
                break;
            };
            if self
                .cards
                .get(&id)
                .and_then(|card| card.due)
                .is_some_and(|at| at <= now)
                && let Err(why) = self.store(fleet, &id, None, true)
            {
                fleet.works.log.unkept(TABLE, &why.0);
                self.due.insert((now.saturating_add(1000), id));
                break;
            }
        }
    }

    pub(super) fn update(
        &mut self,
        fleet: &mut Fleet,
        agent_id: &str,
        id: &str,
        step: Step,
    ) -> Result<(), Unavailable> {
        // A normal action which has overtaken the startup check owns the
        // completion. Never replace its prepared recipients from a stale read.
        if let Step::Recover(serial) = step
            && self
                .recovering
                .get(id)
                .is_none_or(|(active, _)| *active != serial)
        {
            return Ok(());
        }
        // Count every completed action on the original owner, even if the
        // actor could not reopen its book for this caller. Only the last
        // completion may reconcile the book or start recovery.
        if step == Step::AfterAction
            && let Some(previous) = self.cards.get_mut(id)
            && previous.agent_id == agent_id
            && previous.shares_preparation(step)
        {
            return Ok(());
        }
        let directory = fleet.directory.borrow().clone();
        let Some(member) = directory.by_id(agent_id) else {
            return Ok(());
        };
        let Some(books) = member.agent.books_if_loaded() else {
            return Err(Unavailable::new("decision book unavailable".into()));
        };
        let Some(artifact) = books.artifacts.of_decision(id) else {
            return Ok(());
        };
        let Some(decision) = artifact.decision.as_ref() else {
            return Ok(());
        };
        let mut prior = self.cards.get_mut(id);
        if prior.as_ref().is_some_and(|card| {
            card.agent_id != agent_id || card.artifact_id != artifact.artifact_id
        }) {
            return Err(Unavailable::new("decision owner changed".into()));
        }
        if let Some(previous) = prior.as_deref_mut() {
            if step == Step::Asked {
                return Ok(());
            }
            if step == Step::BeforeAction && previous.shares_preparation(step) {
                self.cancel_recovery(id);
                return Ok(());
            }
        }
        let now = fleet.now_ms();
        let expired = decision.expires_at.is_some_and(|at| at <= now);
        let pending = decision.status == "pending" && !expired;
        if !pending && step != Step::BeforeAction {
            let Some(previous) = prior else { return Ok(()) };
            let can_undo = !expired
                && decision
                    .delivery
                    .as_ref()
                    .is_some_and(|d| d.hold_until.is_some());
            let held = can_undo.then(|| {
                let mut card = previous.clone();
                card.held = true;
                card.due = decision.expires_at;
                card.closing = None;
                card.actions = 0;
                card
            });
            return self.store(fleet, id, held, true);
        }
        if !pending && !prior.as_ref().is_some_and(|card| card.held) {
            return Ok(());
        }
        let asked_at = match &prior {
            Some(card) => card.asked_at,
            None => (step == Step::Asked).then_some(now),
        };
        let mut card = Card {
            agent_id: agent_id.into(),
            session: member.record.session.clone(),
            artifact_id: artifact.artifact_id.clone(),
            asked_at,
            connector: artifact
                .payload
                .get("oauth_connector")
                .and_then(|v| v.as_str())
                .map(|s| Sha256::digest(s.as_bytes()).into()),
            due: decision.expires_at,
            held: !pending,
            closing: None,
            actions: 0,
        };
        if step == Step::BeforeAction {
            card.closing = Some(Reminder::clears(&directory, &card.read(id), now));
            card.actions = 1;
        }
        let dismiss = step != Step::BeforeAction
            && decision.active_snooze(now).is_some()
            && prior.as_ref().is_some_and(|card| card.closing.is_some());
        self.store(fleet, id, Some(card), dismiss)
    }

    /// Retiring the lookup and committing every still-owed clear is one
    /// fleet transaction. Only publish after it has reached storage.
    fn store(
        &mut self,
        fleet: &mut Fleet,
        id: &str,
        next: Option<Card>,
        dismiss: bool,
    ) -> Result<(), Unavailable> {
        let encoded = next
            .as_ref()
            .map(serde_json::to_vec)
            .transpose()
            .map_err(|e| Unavailable::new(e.to_string()))?;
        let mut writes = vec![(shelf(TABLE), id.to_owned(), encoded)];
        let old = self.cards.get(id);
        let mut saved = Vec::new();
        let mut boundary = None;
        if let Some(card) = old.filter(|c| dismiss && !c.held) {
            let read = card.read(id);
            if let Some(targets) = &card.closing {
                for item in targets {
                    saved.push(reminders::save(&mut writes, item.clone())?);
                }
            } else {
                saved = fleet.clear_writes(&read, &mut writes)?;
            }
            boundary = Some(read);
        }
        fleet
            .store
            .put_together(&writes)
            .map_err(|e| Unavailable::new(e.to_string()))?;
        if let Some(at) = old.and_then(|card| card.due) {
            self.due.remove(&(at, id.to_owned()));
        }
        self.cards.remove(id);
        self.cancel_recovery(id);
        if let Some(card) = next {
            self.insert(id.to_owned(), card)
        }
        if let Some(read) = boundary {
            fleet.works.pusher.observe_read(read);
            fleet.arm_saved(saved);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held() -> Card {
        Card {
            agent_id: "first".into(),
            session: "reed".into(),
            artifact_id: "card".into(),
            asked_at: None,
            connector: None,
            due: None,
            held: true,
            closing: Some(Vec::new()),
            actions: 1,
        }
    }

    #[test]
    fn an_earlier_undo_refusal_keeps_the_concurrent_preparation() -> Result<(), serde_json::Error> {
        let mut card = held();
        assert!(card.shares_preparation(Step::BeforeAction));
        assert!(card.shares_preparation(Step::AfterAction));
        assert_eq!(card.actions, 1);
        let bytes = serde_json::to_vec(&card)?;
        let mut recovered: Card = serde_json::from_slice(&bytes)?;
        assert!(recovered.held && recovered.closing.is_some());
        assert_eq!(recovered.actions, 0);
        assert!(!recovered.shares_preparation(Step::Recover(1)));
        assert!(!card.shares_preparation(Step::AfterAction));
        assert_eq!(owner(&bytes).as_deref(), Some("first"));
        assert_eq!(owner(b"first").as_deref(), Some("first"));
        assert!(!valid(b"{"));
        Ok(())
    }

    #[test]
    fn an_open_question_and_a_held_answer_have_different_list_membership() {
        let mut index = Pending::default();
        let mut card = held();
        card.connector = Some(Sha256::digest(b"lab-only").into());
        index.insert("a".into(), card.clone());
        let by_card = Lookup::Artifact("card".into());
        let approvals = Lookup::Connector("lab-only".into());
        assert_eq!(index.agents(&by_card), ["first"]);
        assert!(index.agents(&approvals).is_empty());
        assert!(index.open_questions().is_empty());
        card.held = false;
        card.closing = None;
        card.actions = 0;
        card.due = Some(6500);
        index.insert("a".into(), card.clone());
        card.artifact_id = "second".into();
        card.asked_at = Some(4000);
        index.insert("b".into(), card);
        assert_eq!(index.agents(&approvals), ["first"]);
        let mut open: Vec<_> = index.open_questions();
        open.sort_by_key(|one| one.asked_at);
        let open: Vec<_> = open
            .iter()
            .map(|one| (one.artifact_id.as_str(), one.asked_at))
            .collect();
        assert_eq!(open, [("card", None), ("second", Some(4000))]);
        assert!(
            index
                .agents(&Lookup::Connector("different".into()))
                .is_empty()
        );
        assert!(index.agents(&Lookup::Artifact("unknown".into())).is_empty());
        assert_eq!(
            index.wait(5000, Duration::from_secs(60)),
            Duration::from_millis(1500)
        );
        assert_eq!(index.wait(6500, Duration::from_secs(60)), Duration::ZERO);
    }
}
