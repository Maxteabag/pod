//! A pending question may outlive both its loaded agent and this Host process.
//! Keep just its addresses, deadline and (while an answer is being written)
//! the original dismissal recipients. The agent book decides what happened.

use super::{Ask, Fleet, FleetHandle, reminders, shelf};
use crate::agent::Unavailable;
use crate::pusher::{Read, Reminder};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, mpsc};
use std::time::Duration;

pub(crate) const TABLE: &str = "decision-owner";

#[derive(Clone, Serialize, Deserialize)]
struct Card {
    agent_id: String,
    session: String,
    artifact_id: String,
    connector: Option<[u8; 32]>,
    due: Option<i64>,
    // A held answer has already dismissed the banner. Its owner is still
    // needed for Undo until the end of the hold.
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
    Recover,
}

pub(crate) enum Lookup {
    Artifact(String),
    Connector(String),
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
            answer: Some(answer),
        })
        .await
    }

    pub(crate) async fn decision_agents(&self, lookup: Lookup) -> Result<Vec<String>, Unavailable> {
        self.ask(|answer| Ask::DecisionAgents { lookup, answer })
            .await
    }
}

#[derive(Default)]
pub(super) struct Pending {
    cards: HashMap<String, Card>,
    due: BTreeSet<(i64, String)>,
    recovering: HashSet<String>,
}

impl Pending {
    pub(super) fn open(fleet: &Fleet, tx: &Arc<mpsc::Sender<Ask>>) -> Result<Self, String> {
        let mut index = Self::default();
        for (id, data) in fleet.kept(TABLE, None).map_err(|e| e.0)? {
            let Ok(mut card) = serde_json::from_slice::<Card>(&data) else {
                continue;
            };
            if fleet.gone.contains_key(&card.agent_id) {
                card.due = Some(fleet.now_ms());
            }
            // Leave all other archived agents dormant. Only an interrupted
            // action needs its authoritative answer checked on startup.
            if card.closing.is_some()
                && let Some(member) = fleet.directory.borrow().by_id(&card.agent_id)
            {
                index.recovering.insert(id.clone());
                let agent = member.agent.clone();
                let agent_id = card.agent_id.clone();
                let id = id.clone();
                let tx = Arc::downgrade(tx);
                fleet.works.runtime.spawn(async move {
                    if agent.queue().await.is_ok()
                        && let Some(tx) = tx.upgrade()
                    {
                        let _ = tx.send(Ask::DecisionStep {
                            agent_id,
                            id,
                            step: Step::Recover,
                            answer: None,
                        });
                    }
                });
            }
            index.insert(id, card);
        }
        Ok(index)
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
        if step == Step::Recover && !self.recovering.remove(id) {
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
        let prior = self.cards.get_mut(id);
        if prior.as_ref().is_some_and(|card| {
            card.agent_id != agent_id || card.artifact_id != artifact.artifact_id
        }) {
            return Err(Unavailable::new("decision owner changed".into()));
        }
        let now = fleet.now_ms();
        let pending = decision.status == "pending" && decision.expires_at.is_none_or(|at| at > now);
        if !pending && step != Step::BeforeAction {
            let Some(previous) = prior else {
                return Ok(());
            };
            let held = decision
                .undo_until()
                .filter(|until| *until > now)
                .map(|until| {
                    let mut card = previous.clone();
                    card.held = true;
                    card.due = Some(until);
                    card.closing = None;
                    card.actions = 0;
                    card
                });
            return self.store(fleet, id, held, true);
        }
        if !pending && !prior.as_ref().is_some_and(|card| card.held) {
            return Ok(());
        }
        if let Some(previous) = prior {
            match step {
                Step::BeforeAction if previous.closing.is_some() => {
                    previous.actions = previous.actions.saturating_add(1);
                    self.recovering.remove(id);
                    return Ok(());
                }
                Step::AfterAction if previous.actions > 1 => {
                    previous.actions -= 1;
                    return Ok(());
                }
                Step::Asked => return Ok(()),
                _ => {}
            }
        }
        let mut card = Card {
            agent_id: agent_id.into(),
            session: member.record.session.clone(),
            artifact_id: artifact.artifact_id.clone(),
            connector: artifact
                .payload
                .get("oauth_connector")
                .and_then(|v| v.as_str())
                .map(|s| Sha256::digest(s.as_bytes()).into()),
            due: if pending {
                decision.expires_at
            } else {
                decision.undo_until()
            },
            held: !pending,
            closing: None,
            actions: 0,
        };
        if step == Step::BeforeAction {
            card.closing = Some(Reminder::clears(&directory, &card.read(id), now));
            card.actions = 1;
        }
        self.store(fleet, id, Some(card), false)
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
        self.recovering.remove(id);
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
