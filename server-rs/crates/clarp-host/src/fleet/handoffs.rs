//! A parent prompt or helper report spans two writers. Remember the intent
//! before dispatch. Only a fresh message commits its receipt in the recipient
//! log. Apply the roster change and forget the intent in one fleet write.
//! Recovery never resends a message or replays an external notification.

use super::{AGENTS, Ask, Fleet, FleetHandle, Member, Unavailable};
use clarp_actor::{Marks, Sent, TraceTaken};
use clarp_kernel::conversation::Message;
use clarp_kernel::journal::kind;
use clarp_kernel::turn::{Admission, Origin};
use clarp_ports::kv::Write;
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

pub(super) const TABLE: &str = "helper-handoffs";

pub(super) struct Pair {
    helper: String,
    parent: String,
    report: bool,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Pending {
    key: String,
    parent: String,
    report: bool,
    helper_turn: Option<u64>,
}

pub(super) struct Ticket {
    helper: String,
    key: String,
    // Only the original live completion may announce a fresh report.
    notify_parent: Option<String>,
}

fn unavailable(error: impl std::fmt::Display) -> Unavailable {
    Unavailable::new(format!("helper handoff: {error}"))
}

impl FleetHandle {
    fn pair(&self, message: &Message, target: &Member) -> Option<Pair> {
        let Origin::Agent { agent_id } = &message.origin else {
            return None;
        };
        let directory = self.directory();
        let sender = &directory.by_id(agent_id)?.record;
        let target = &target.record;
        let report = sender.parent_agent_id.as_ref() == Some(&target.agent_id);
        let (helper, parent) = if report {
            (sender, target)
        } else {
            (target, sender)
        };
        (helper.is_helper() && helper.parent_agent_id.as_ref() == Some(&parent.agent_id)).then(
            || Pair {
                helper: helper.agent_id.clone(),
                parent: parent.agent_id.clone(),
                report,
            },
        )
    }

    pub(crate) async fn send_with_handoff(
        &self,
        target: &Member,
        message: Message,
        admission: Admission,
        proof: Option<serde_json::Value>,
        mut marks: Marks,
        busy: crate::agent::Busy,
    ) -> Result<Result<Sent, TraceTaken>, Unavailable> {
        let Some(pair) = self.pair(&message, target) else {
            return target
                .agent
                .send_while_busy(message, admission, proof, marks, busy)
                .await;
        };
        let agent = target.agent.clone();
        let fleet = self.clone();
        // Dropping the HTTP connection must not cancel the second half of
        // an accepted send. A process exit falls back to the durable receipt.
        tokio::spawn(async move {
            let ticket = fleet
                .ask(|answer| Ask::PrepareHandoff { pair, answer })
                .await?;
            marks.helper_receipt = Some(ticket.key.clone());
            let sent = agent
                .send_while_busy(message, admission, proof, marks, busy)
                .await;
            let accepted = match &sent {
                Ok(Ok(result)) => Some(!result.duplicate),
                Ok(Err(_)) => Some(false),
                // The agent may have committed before reporting a storage error.
                Err(_) => None,
            };
            fleet
                .ask(|answer| Ask::FinishHandoff {
                    ticket,
                    accepted,
                    answer,
                })
                .await?;
            sent
        })
        .await
        .map_err(unavailable)?
    }
}

pub(super) fn interrupted(rows: Vec<(String, Vec<Pending>)>) -> Vec<Ticket> {
    rows.into_iter()
        .flat_map(|(helper, notes)| {
            notes.into_iter().rev().map(move |note| Ticket {
                helper: helper.clone(),
                key: note.key,
                notify_parent: None,
            })
        })
        .collect()
}

fn pending_write(helper: &str, notes: &[Pending]) -> Result<Write, Unavailable> {
    let value = if notes.is_empty() {
        None
    } else {
        Some(serde_json::to_vec(notes).map_err(unavailable)?)
    };
    Ok((TABLE.into(), helper.to_owned(), value))
}

impl Fleet {
    fn pending_handoffs(&self, helper: &str) -> Result<Vec<Pending>, Unavailable> {
        self.store
            .get(TABLE, helper)
            .map_err(unavailable)?
            .map(|bytes| serde_json::from_slice(&bytes).map_err(unavailable))
            .transpose()
            .map(Option::unwrap_or_default)
    }

    fn helper_index(&self, helper: &str, parent: &str) -> Option<usize> {
        self.members.iter().position(|m| {
            m.record.agent_id == helper
                && m.record.is_helper()
                && m.record.parent_agent_id.as_deref() == Some(parent)
        })
    }

    pub(super) fn prepare_handoff(&mut self, pair: Pair) -> Result<Ticket, Unavailable> {
        let at = self
            .helper_index(&pair.helper, &pair.parent)
            .ok_or_else(|| unavailable("helper relationship changed"))?;
        let helper = &self.members[at].agent;
        helper.accepting_work()?;
        let view = helper.view();
        let helper_turn = view
            .status
            .live
            .as_ref()
            .map(|live| live.turn.0)
            .or_else(|| view.status.last.as_ref().map(|last| last.id.0));
        let mut notes = self.pending_handoffs(&pair.helper)?;
        let key = format!("helper-handoff-{}", crate::ids::hex(16));
        let notify_parent = pair.report.then(|| pair.parent.clone());
        notes.push(Pending {
            key: key.clone(),
            parent: pair.parent,
            report: pair.report,
            helper_turn,
        });
        self.store
            .put_together(&[pending_write(&pair.helper, &notes)?])
            .map_err(unavailable)?;
        Ok(Ticket {
            helper: pair.helper,
            key,
            notify_parent,
        })
    }

    fn received(&self, helper: &str, note: &Pending) -> Result<bool, Unavailable> {
        let recipient = if note.report { &note.parent } else { helper };
        // Never use an unvalidated stored ID as a directory name.
        let member = self
            .members
            .iter()
            .find(|m| m.record.agent_id == recipient)
            .ok_or_else(|| unavailable("recipient is not open"))?;
        let dir = self
            .works
            .config
            .data_dir
            .join("agents")
            .join(&member.record.agent_id);
        let log = self
            .works
            .engine
            .read_committed(&dir, self.works.codecs.clone())
            .map_err(unavailable)?;
        Ok(log
            .find(&note.key)
            .map_err(unavailable)?
            .is_some_and(|item| item.kind == kind::HELPER_RECEIPT))
    }

    pub(super) fn finish_handoff(
        &mut self,
        ticket: Ticket,
        accepted: Option<bool>,
    ) -> Result<(), Unavailable> {
        let result = self.apply_handoff(&ticket, accepted);
        if result.is_err() {
            self.unfinished_handoffs.push(ticket);
        } else if accepted == Some(true)
            && let Some(parent) = &ticket.notify_parent
            && self.helper_index(&ticket.helper, parent).is_some()
        {
            // A newer prompt may have settled first. That supersedes the
            // roster transition but the original report still arrived.
            self.helper_reported(&ticket.helper, parent);
        }
        result
    }

    pub(super) fn retry_handoffs(&mut self) {
        for ticket in std::mem::take(&mut self.unfinished_handoffs) {
            if let Err(error) = self.finish_handoff(ticket, None) {
                self.works.log.unkept("helper handoff", &error.0);
            }
        }
    }

    fn apply_handoff(
        &mut self,
        ticket: &Ticket,
        accepted: Option<bool>,
    ) -> Result<(), Unavailable> {
        let mut notes = self.pending_handoffs(&ticket.helper)?;
        let Some(index) = notes.iter().position(|note| note.key == ticket.key) else {
            return Ok(());
        };
        let note = notes.remove(index);
        let gone = self.gone.contains_key(&ticket.helper) || self.gone.contains_key(&note.parent);
        if !gone
            && accepted != Some(false)
            && [&ticket.helper, &note.parent].iter().any(|id| {
                !self
                    .members
                    .iter()
                    .any(|member| &member.record.agent_id == *id)
            })
        {
            // A held agent may reappear on a later boot. Missing from the
            // roster is not evidence that its message never committed.
            return Err(unavailable("waiting for both agents to open"));
        }
        let at = self
            .helper_index(&ticket.helper, &note.parent)
            .filter(|_| !gone);
        let confirmed = match accepted {
            Some(known) => known,
            None => at.is_some() && self.received(&ticket.helper, &note)?,
        };
        let Some(at) = at.filter(|_| confirmed) else {
            return self
                .store
                .put_together(&[pending_write(&ticket.helper, &notes)?])
                .map_err(unavailable);
        };
        // A delayed completion must not undo a newer confirmed handoff. A
        // duplicate or refusal, on the other hand, only consumes its own ticket.
        notes.drain(..index);
        let mut writes = vec![pending_write(&ticket.helper, &notes)?];
        let event = if note.report {
            "reported"
        } else {
            "parent_prompted"
        };
        let change = self
            .helper_change(at, event, note.helper_turn)
            .map(|(record, _)| record);
        if let Some(record) = &change {
            let bytes = serde_json::to_vec(record).map_err(unavailable)?;
            writes.push((AGENTS.into(), ticket.helper.clone(), Some(bytes)));
        }
        self.store.put_together(&writes).map_err(unavailable)?;
        if let Some(record) = change {
            let before = self.directory.borrow().clone();
            let session = record.session.clone();
            let (took, _) = oneshot::channel();
            self.replaced(at, record, took);
            self.announce_helper_state(&before, &session);
        }
        Ok(())
    }
}
