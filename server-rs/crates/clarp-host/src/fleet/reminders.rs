//! Durable decision timers and silent clears. The current
//! artifact, privacy rules and device registration supply the actual push.

use super::{Ask, Fleet, FleetHandle};
use crate::agent::Unavailable;
use crate::pusher::{Order, Read, Reminder};
use std::collections::HashMap;

pub(super) const TABLE: &str = "push-reminder";
pub(super) const KEPT: crate::kept::Kind = crate::kept::Kind::table(
    TABLE,
    crate::kept::Policy::Rows,
    crate::kept::Key::Plain,
    crate::kept::fits::<Reminder>,
);

pub(super) const CLEARS: &str = "push-clear";
pub(super) const CLEAR_KEPT: crate::kept::Kind = crate::kept::Kind::table(
    CLEARS,
    crate::kept::Policy::Rows,
    crate::kept::Key::Plain,
    crate::kept::fits::<Reminder>,
);

fn table(item: &Reminder) -> &'static str {
    if item.clear.is_some() { CLEARS } else { TABLE }
}

fn save(
    writes: &mut Vec<clarp_ports::kv::Write>,
    item: Reminder,
) -> Result<(String, Reminder), Unavailable> {
    let key = crate::ids::hex(16);
    let bytes = serde_json::to_vec(&item).map_err(|e| Unavailable::new(e.to_string()))?;
    writes.push((table(&item).to_owned(), key.clone(), Some(bytes)));
    Ok((key, item))
}

#[derive(Default)]
pub(super) struct Reminders {
    pending: HashMap<String, (Reminder, Option<tokio::task::AbortHandle>)>,
}

impl Reminders {
    pub(super) fn open(
        rows: Vec<(String, Reminder)>,
        works: &super::Works,
        members: &[std::sync::Arc<super::Member>],
    ) -> Self {
        let mut this = Self::default();
        for (key, reminder) in rows {
            let agent = if reminder.clear.is_none() {
                members
                    .iter()
                    .find(|m| m.record.agent_id == reminder.agent_id)
                    .map(|m| m.agent.clone())
            } else {
                None
            };
            let timer = works.pusher.arm(
                &works.runtime,
                key.clone(),
                &reminder,
                works.clock.now_ms(),
                agent,
            );
            this.pending.insert(key, (reminder, timer));
        }
        this
    }

    pub(super) fn read_writes(
        &self,
        read: &Read,
        through: Option<&super::chat_cursor::Stamp>,
        writes: &mut Vec<clarp_ports::kv::Write>,
    ) -> Vec<String> {
        let mut cancelled = Vec::new();
        for (key, (reminder, _)) in &self.pending {
            if reminder.agent_id != read.agent_id {
                continue;
            }
            let covered = match &reminder.clear {
                Some(older) => {
                    older.decision_id.is_empty()
                        && older.order_epoch == read.order_epoch
                        && older.order <= read.order
                }
                None => through.is_none_or(|s| s.covers(&reminder.issued)),
            };
            if covered {
                writes.push((table(reminder).into(), key.clone(), None));
                cancelled.push(key.clone());
            }
        }
        cancelled
    }

    pub(super) fn read(&mut self, cancelled: Vec<String>) {
        for key in cancelled {
            if let Some((_, Some(timer))) = self.pending.remove(&key) {
                timer.abort();
            }
        }
    }
}

impl FleetHandle {
    pub(crate) async fn defer_delivery(
        &self,
        reminder: Reminder,
        order: Order,
    ) -> Result<(), Unavailable> {
        self.defer_deliveries(vec![reminder], order).await
    }

    pub(crate) async fn defer_deliveries(
        &self,
        reminders: Vec<Reminder>,
        order: Order,
    ) -> Result<(), Unavailable> {
        self.ask(|answer| Ask::DeferDelivery {
            reminders,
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
    /// Store a receipt and the recipients that still need it in one
    /// transaction. The clear has no preview, raw token or grant.
    pub(super) fn clear_writes(
        &self,
        read: &Read,
        writes: &mut Vec<clarp_ports::kv::Write>,
    ) -> Result<Vec<(String, Reminder)>, Unavailable> {
        let directory = self.directory.borrow();
        let now = self.now_ms();
        directory
            .push
            .alert_routes()
            .filter(|row| row.platform == "ios" || row.provider == "fcm")
            .filter(|row| directory.can_receive(&row.principal))
            .map(|row| save(writes, Reminder::first_clear(read, now, row)))
            .collect()
    }

    /// Publish the keys only after the whole delivery list is durable.
    /// A read and this insert run on the same writer. A send that had
    /// already begun before the read cannot put the reminder back.
    pub(super) fn defer_deliveries(
        &mut self,
        reminders: Vec<Reminder>,
        order: Order,
    ) -> Result<(), Unavailable> {
        let mut writes = Vec::with_capacity(reminders.len());
        let mut accepted = Vec::with_capacity(reminders.len());
        for mut reminder in reminders {
            reminder.issued = reminder.issued.on_boot(self.chat_boot);
            if self
                .cursors
                .get(&reminder.agent_id)
                .is_some_and(|row| match &reminder.clear {
                    Some(read) => row.supersedes(read),
                    None => row.opened_since(order) || row.covers_issue(&reminder.issued),
                })
            {
                continue;
            }
            accepted.push(save(&mut writes, reminder)?);
        }
        if writes.is_empty() {
            return Ok(());
        }
        self.store
            .put_together(&writes)
            .map_err(|e| Unavailable::new(e.to_string()))?;
        self.arm_saved(accepted);
        Ok(())
    }

    pub(super) fn arm_saved(&mut self, accepted: Vec<(String, Reminder)>) {
        for (key, reminder) in accepted {
            let timer = self.works.pusher.arm(
                &self.works.runtime,
                key.clone(),
                &reminder,
                self.now_ms(),
                None,
            );
            self.reminders.pending.insert(key, (reminder, timer));
        }
    }

    /// Claim before network admission. A crash after this point leaves the
    /// result unknown, which cannot authorize a duplicate delivery.
    pub(super) fn take_reminder(&mut self, key: &str) -> Result<Option<Reminder>, Unavailable> {
        let Some((reminder, timer)) = self.reminders.pending.get_mut(key) else {
            return Ok(None);
        };
        let now = self.works.clock.now_ms();
        // Do not consume a durable delivery on an unreadable view. A
        // concurrent read can still cancel this key while the actor opens.
        if reminder.clear.is_none()
            && reminder.expires_at.is_none_or(|until| until > now)
            && let Some(member) = self.directory.borrow().by_id(&reminder.agent_id)
            && member.agent.books_if_loaded().is_none()
        {
            reminder.retry_claim(now);
            *timer = self.works.pusher.arm(
                &self.works.runtime,
                key.to_owned(),
                reminder,
                now,
                Some(member.agent.clone()),
            );
            return Ok(None);
        }
        match self.store.delete(table(reminder), key) {
            Ok(claimed) => {
                // A missing key cannot authorize a send, including after
                // a write whose result the store could not confirm.
                let pending = self.reminders.pending.remove(key);
                Ok(pending.filter(|_| claimed).map(|(reminder, _)| reminder))
            }
            Err(error) => {
                reminder.retry_claim(now);
                *timer =
                    self.works
                        .pusher
                        .arm(&self.works.runtime, key.to_owned(), reminder, now, None);
                Err(Unavailable::new(error.to_string()))
            }
        }
    }
}
