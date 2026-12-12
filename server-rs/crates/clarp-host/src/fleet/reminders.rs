//! Durable decision timers. Store only delivery coordinates. The current
//! artifact, privacy rules and device registration supply the actual push.

use super::{Ask, Fleet, FleetHandle};
use crate::agent::Unavailable;
use crate::pusher::{Order, Reminder};
use std::collections::HashMap;

pub(super) const TABLE: &str = "push-reminder";
pub(super) const KEPT: crate::kept::Kind = crate::kept::Kind::table(
    TABLE,
    crate::kept::Policy::Rows,
    crate::kept::Key::Plain,
    crate::kept::fits::<Reminder>,
);

#[derive(Default)]
pub(super) struct Reminders {
    pending: HashMap<String, Reminder>,
    // A read can commit while an earlier attempt is waiting on the relay.
    // No such attempt survives a restart, so these orders are process-local.
    reads: HashMap<String, Order>,
}

impl Reminders {
    pub(super) fn open(
        rows: Vec<(String, Reminder)>,
        works: &super::Works,
        members: &[std::sync::Arc<super::Member>],
    ) -> Self {
        let mut this = Self::default();
        for (key, reminder) in rows {
            let agent = members
                .iter()
                .find(|m| m.record.agent_id == reminder.agent_id)
                .map(|m| m.agent.clone());
            works.pusher.arm(
                &works.runtime,
                key.clone(),
                reminder.due_ms,
                works.clock.now_ms(),
                agent,
            );
            this.pending.insert(key, reminder);
        }
        this
    }

    pub(super) fn read_writes(&self, agent: &str, writes: &mut Vec<clarp_ports::kv::Write>) {
        for (key, reminder) in &self.pending {
            if reminder.agent_id == agent {
                writes.push((TABLE.into(), key.clone(), None));
            }
        }
    }

    pub(super) fn last_read(&self, agent: &str) -> Option<Order> {
        self.reads.get(agent).copied()
    }

    pub(super) fn read(&mut self, agent: &str, order: Order) {
        self.pending
            .retain(|_, reminder| reminder.agent_id != agent);
        self.reads.insert(agent.into(), order);
    }
}

impl FleetHandle {
    pub(crate) async fn defer_decision(
        &self,
        reminder: Reminder,
        order: Order,
    ) -> Result<(), Unavailable> {
        self.ask(|answer| Ask::DeferDecision {
            reminder,
            order,
            answer,
        })
        .await
    }

    pub(crate) async fn take_reminder(&self, key: String) -> Result<Option<Reminder>, Unavailable> {
        self.ask(|answer| Ask::TakeReminder { key, answer }).await
    }
}

impl Fleet {
    pub(super) fn defer_decision(
        &mut self,
        reminder: Reminder,
        order: Order,
    ) -> Result<(), Unavailable> {
        if self
            .reminders
            .reads
            .get(&reminder.agent_id)
            .is_some_and(|seen| *seen >= order)
        {
            return Ok(());
        }
        let key = crate::ids::hex(16);
        let bytes = serde_json::to_vec(&reminder).map_err(|e| Unavailable::new(e.to_string()))?;
        self.store
            .put(TABLE, &key, &bytes)
            .map_err(|e| Unavailable::new(e.to_string()))?;
        let due = reminder.due_ms;
        self.reminders.pending.insert(key.clone(), reminder);
        self.works
            .pusher
            .arm(&self.works.runtime, key, due, self.now_ms(), None);
        Ok(())
    }

    /// Claim before network admission. A crash after this point leaves the
    /// result unknown, which cannot authorize a duplicate delivery.
    pub(super) fn take_reminder(&mut self, key: &str) -> Result<Option<Reminder>, Unavailable> {
        if !self.reminders.pending.contains_key(key) {
            return Ok(None);
        }
        if !self
            .store
            .delete(TABLE, key)
            .map_err(|e| Unavailable::new(e.to_string()))?
        {
            return Ok(None);
        }
        Ok(self.reminders.pending.remove(key))
    }
}
