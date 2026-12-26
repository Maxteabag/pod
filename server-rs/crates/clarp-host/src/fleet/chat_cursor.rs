//! The fleet orders chat notifications, selections and explicit reads on one writer.
//! The public counts survive a Host restart. Alert dismissal still uses the process
//! epoch and order so a late popup cannot close an unrelated notification.

use super::{AgentRecord, Amend, Ask, Fleet, FleetHandle};
use crate::agent::Unavailable;
use crate::pusher::{self, Read, TurnDone};
use clarp_push::ChatCursor;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::{Arc, OnceLock, Weak, mpsc};

pub(super) const TABLE: &str = "chat-cursor";
pub(super) const KEPT: crate::kept::Kind = crate::kept::Kind::table(
    TABLE,
    crate::kept::Policy::Rows,
    crate::kept::Key::Plain,
    crate::kept::fits::<Stored>,
);

/// Only the cursor is public. Preserve the original receipt across a restart so
/// a repeated auto-read cannot clear a newer card in the new process epoch.
#[derive(Default, Clone, Serialize, Deserialize)]
pub(crate) struct Stored {
    #[serde(flatten)]
    pub(crate) cursor: ChatCursor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    receipt: Option<Stamp>,
    #[serde(default)]
    read_at_ms: Option<i64>,
    #[serde(default)]
    notice: Option<Stamp>,
    #[serde(default)]
    message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    message_revision: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Stamp {
    epoch: String,
    order: pusher::Order,
    // The writer gives each new process a rank after all surviving
    // positions. This is private to the database. Phone popup orders
    // are still comparable only within their original random epoch.
    #[serde(default)]
    boot: u64,
}

impl Stamp {
    pub(crate) fn current(order: pusher::Order) -> Self {
        Self {
            epoch: pusher::order_epoch().to_owned(),
            order,
            boot: 0,
        }
    }

    pub(crate) fn for_clear(read: &Read) -> Self {
        Self {
            epoch: read.order_epoch.clone(),
            order: read.order,
            boot: 0,
        }
    }

    pub(super) fn on_boot(mut self, boot: u64) -> Self {
        if self.epoch == pusher::order_epoch() {
            self.boot = boot;
        }
        self
    }

    /// When it was observed, by the Host's clock.
    pub(crate) fn at_ms(&self) -> i64 {
        self.order.at_ms
    }

    pub(crate) fn in_this_process(&self) -> Option<pusher::Order> {
        (self.epoch == pusher::order_epoch()).then_some(self.order)
    }

    pub(crate) fn covers(&self, other: &Self) -> bool {
        if self.epoch == other.epoch {
            self.order >= other.order
        } else {
            self.boot > other.boot
        }
    }
}

/// A crash can leave the newest process represented by just one timer,
/// just one receipt, or just one unread reply. Include all three before
/// arming timers. A restart without any new positions needs no write.
pub(super) fn next_boot<'a>(
    cursors: impl Iterator<Item = &'a Stored>,
    reminders: impl Iterator<Item = &'a Stamp>,
) -> u64 {
    cursors
        .flat_map(|row| row.notice.iter().chain(row.receipt.iter()))
        .chain(reminders)
        .map(|stamp| stamp.boot)
        .max()
        .unwrap_or_default()
        .saturating_add(1)
}

impl Stored {
    pub(crate) fn source(&self) -> Option<String> {
        self.message_id.clone()
    }

    pub(crate) fn source_revision(&self) -> Option<u64> {
        self.message_id.as_ref().and(self.message_revision)
    }

    /// Wall-clock timestamp (ms) of the last observed chat read, if any.
    pub(crate) fn last_read_at_ms(&self) -> Option<i64> {
        self.read_at_ms
            .or_else(|| self.receipt.as_ref().map(|stamp| stamp.order.at_ms))
    }

    pub(crate) fn opened_since(&self, order: pusher::Order) -> bool {
        self.receipt
            .as_ref()
            .is_some_and(|receipt| receipt.epoch == pusher::order_epoch() && receipt.order >= order)
    }

    /// Different popup epochs and individual decisions need their own
    /// dismissal even when the chat counters have already converged.
    pub(crate) fn supersedes(&self, clear: &Read) -> bool {
        clear.decision_id.is_empty()
            && self
                .receipt
                .as_ref()
                .is_some_and(|stamp| stamp.epoch == clear.order_epoch && stamp.order > clear.order)
    }

    pub(crate) fn covers_issue(&self, issue: &Stamp) -> bool {
        self.receipt.as_ref().is_some_and(|read| read.covers(issue))
    }
}

/// Agents never wait for the fleet here. The fleet may itself be waiting for an
/// agent to finish a command. A weak sender lets shutdown close the mailbox.
#[derive(Default)]
pub(crate) struct Publisher(OnceLock<Weak<mpsc::Sender<Ask>>>);

impl Publisher {
    pub(super) fn attach(&self, tx: &Arc<mpsc::Sender<Ask>>) -> Result<(), String> {
        self.0
            .set(Arc::downgrade(tx))
            .map_err(|_| "chat notification writer already attached".into())
    }

    pub(crate) fn send(&self, event: Value, push: Option<TurnDone>) {
        self.notice(event, push, true);
    }

    /// The same for words the Host wrote of its own accord (a proactive tap): told as any
    /// other, while a snooze the user set outlasts them.
    pub(crate) fn send_keeping_snooze(&self, event: Value, push: Option<TurnDone>) {
        self.notice(event, push, false);
    }

    fn notice(&self, event: Value, push: Option<TurnDone>, ends_snooze: bool) {
        let sent = self.0.get().and_then(Weak::upgrade).is_some_and(|tx| {
            tx.send(Ask::ChatNotice {
                event,
                push: push.map(Box::new),
                ends_snooze,
            })
            .is_ok()
        });
        if !sent {
            eprintln!("clarp-host: chat notification writer unavailable");
        }
    }
}

pub(crate) struct Expected {
    pub agent_id: String,
    /// Absent only for an explicit Mark Read on this agent's notification.
    pub latest: Option<u64>,
}

pub(crate) enum Receipt {
    Unknown,
    Changed,
    Read(Value),
}

impl FleetHandle {
    pub(crate) async fn chat_read(
        &self,
        session: String,
        expected: Option<Expected>,
    ) -> Result<Receipt, Unavailable> {
        self.ask(|answer| Ask::ChatRead {
            session,
            expected,
            answer,
        })
        .await
    }
}

impl Fleet {
    fn cursor(&self, id: &str) -> Result<ChatCursor, Unavailable> {
        if self.works.left_out.is_left_out(TABLE, id) {
            return Err(Unavailable::new("unreadable chat cursor".to_owned()));
        }
        Ok(self
            .cursors
            .get(id)
            .map(|row| row.cursor)
            .unwrap_or_default())
    }

    /// Publish the roster before the event so even a conditional snapshot fetched
    /// immediately in response to a notification contains the same or newer count.
    fn increment(
        &mut self,
        id: &str,
        order: pusher::Order,
        message_id: Option<&str>,
        message_revision: Option<u64>,
    ) -> Result<ChatCursor, Unavailable> {
        let mut cursor = self.cursor(id)?;
        cursor.latest = cursor
            .latest
            .checked_add(1)
            .ok_or_else(|| Unavailable::new("chat cursor overflow".to_owned()))?;
        let row = Stored {
            cursor,
            notice: Some(Stamp::current(order).on_boot(self.chat_boot)),
            message_id: message_id.filter(|id| !id.is_empty()).map(str::to_owned),
            message_revision,
            ..self.cursors.get(id).cloned().unwrap_or_default()
        };
        let stored = serde_json::to_vec(&row).map_err(|e| Unavailable::new(e.to_string()))?;
        self.store
            .put(TABLE, id, &stored)
            .map_err(|e| Unavailable::new(e.to_string()))?;
        Arc::make_mut(&mut self.cursors).insert(id.to_owned(), row);
        self.publish();
        Ok(cursor)
    }

    pub(super) fn chat_notice(
        &mut self,
        mut event: Value,
        mut push: Option<Box<TurnDone>>,
        ends_snooze: bool,
    ) {
        let Some(session) = event["session"].as_str() else {
            return;
        };
        let Some(member) = self.directory.borrow().by_session(session).cloned() else {
            return;
        };
        let record = &member.record;
        if event["agent_id"] != record.agent_id || record.is_quiet() {
            return;
        }
        let now = self.now_ms();
        let snoozed = record.active_snoozed_until(now).is_some();
        // Count the exact reply that the fleet publishes, even when the
        // agent's transcript view is still on the previous revision.
        let order = pusher::observe_order(self.works.clock.as_ref());
        let silent = record.muted || record.is_helper() || snoozed || event["muted"] == true;
        if silent {
            for field in ["alert", "push", "badge", "unread"] {
                event[field] = json!(false);
            }
            push = None;
        } else if event["unread"] == true {
            let revision = event["chat_cursor_message_revision"].as_u64();
            match self.increment(
                &record.agent_id,
                order,
                event["chat_cursor_message_id"]
                    .as_str()
                    .or_else(|| event["source_message_id"].as_str()),
                revision,
            ) {
                Ok(cursor) => {
                    event["chat_cursor"] = json!(cursor);
                    if let Some(done) = &mut push {
                        done.extra.insert("chat_cursor".into(), json!(cursor));
                        if let Some(revision) = revision {
                            done.extra
                                .insert("chat_cursor_message_revision".into(), json!(revision));
                        }
                        if let Some(id) = event["chat_cursor_message_id"].as_str() {
                            done.extra
                                .insert("chat_cursor_message_id".into(), json!(id));
                        }
                    }
                }
                // A storage failure must not suppress an alert. Omit the cursor
                // rather than publish a number that could be reused on restart.
                Err(why) => self.works.log.unkept(TABLE, &why.0),
            }
        }
        // Failures with alerts turned off are ordered too (chat-unread).
        pusher::stamp_order_event(order, &mut event);
        let wakes = ends_snooze && snoozed && event["event"] != "failed";
        self.works.hub.publish(event, now);
        if let Some(mut done) = push {
            done.order = order;
            self.works.pusher.turn_done(*done);
        } else if !silent {
            self.works.pusher.refresh_badge();
        }
        // The message that ends a snooze is itself silent. No queued event
        // can wake a replacement snooze after this writer processes it.
        if wakes && let Err(why) = self.amend(&record.session, Amend::Snooze(None), false) {
            self.works.log.unkept("snooze", &why.0);
        }
    }

    pub(super) fn chat_read(
        &mut self,
        session: &str,
        expected: Option<&Expected>,
    ) -> Result<Receipt, Unavailable> {
        let Some(member) = self.directory.borrow().named(session).cloned() else {
            return Ok(Receipt::Unknown);
        };
        let record = &member.record;
        if expected.is_some_and(|guard| guard.agent_id != record.agent_id) {
            return Ok(Receipt::Changed);
        }
        let observed = expected.and_then(|guard| guard.latest);
        if let Some(latest) = observed
            && self.cursor(&record.agent_id)?.latest != latest
        {
            return Ok(Receipt::Changed);
        }
        // Several devices may automatically acknowledge the same visible
        // end. A repeat must not cover a later question or page phones twice.
        if observed.is_some()
            && let Some(row) = self.cursors.get(&record.agent_id)
            && row.cursor.latest == row.cursor.read_through
            && let Some(stamp) = &row.receipt
        {
            let mut event = crate::notify_settings::chat_read_event(
                record,
                row.read_at_ms.unwrap_or(stamp.order.at_ms),
            );
            stamp.order.stamp_boundary(&stamp.epoch, &mut event);
            event["chat_cursor"] = json!(row.cursor);
            return Ok(Receipt::Read(event));
        }
        // A later decision does not advance the unread counter. A guarded
        // read dismisses popups through the observed reply, never through
        // the time this HTTP request happened to reach the writer.
        let through = if observed.is_some() {
            let Some(stamp) = self
                .cursors
                .get(&record.agent_id)
                .and_then(|r| r.notice.clone())
            else {
                return Ok(Receipt::Changed);
            };
            Some(stamp)
        } else {
            None
        };
        let event = crate::notify_settings::chat_read_event(record, self.now_ms());
        self.read_receipt(record, event, false, through)
            .map(Receipt::Read)
    }

    /// A focus and its read must reach storage together. No failed write
    /// advances the in-memory cursor or emits a read on any device.
    pub(super) fn read_receipt(
        &mut self,
        record: &AgentRecord,
        mut event: Value,
        select: bool,
        through: Option<Stamp>,
    ) -> Result<Value, Unavailable> {
        let id = &record.agent_id;
        let cursor = self.cursor(id)?;
        let after = ChatCursor {
            read_through: cursor.latest,
            ..cursor
        };
        let mut writes = Vec::new();
        let automatic = through.is_some();
        let stamp = through.unwrap_or_else(|| {
            Stamp::current(pusher::observe_order(self.works.clock.as_ref())).on_boot(self.chat_boot)
        });
        let order = stamp.order;
        let read = Read {
            order,
            order_epoch: stamp.epoch.clone(),
            session: record.session.clone(),
            agent_id: id.clone(),
            chat_cursor: Some(after),
            decision_id: String::new(),
        };
        let cancelled = self
            .reminders
            .read_writes(&read, automatic.then_some(&stamp), &mut writes);
        let pending = self.clear_writes(&read, &mut writes)?;
        let row = Stored {
            cursor: after,
            receipt: Some(stamp.clone()),
            read_at_ms: event["at_ms"].as_i64(),
            ..Stored::default()
        };
        let stored = serde_json::to_vec(&row).map_err(|e| Unavailable::new(e.to_string()))?;
        writes.push((TABLE.to_owned(), id.clone(), Some(stored)));
        if select && self.focus.as_ref() != Some(id) {
            writes.push((
                super::SETTINGS.to_owned(),
                super::FOCUS.to_owned(),
                Some(id.as_bytes().to_vec()),
            ));
        }
        self.store
            .put_together(&writes)
            .map_err(|e| Unavailable::new(e.to_string()))?;
        Arc::make_mut(&mut self.cursors).insert(id.clone(), row);
        if select {
            self.focus = Some(id.clone());
        }
        self.reminders.read(cancelled);
        self.publish();
        order.stamp_boundary(&stamp.epoch, &mut event);
        event["chat_cursor"] = json!(after);
        self.works.hub.publish(event.clone(), self.now_ms());
        self.works.pusher.observe_read(read);
        self.arm_saved(pending);
        Ok(event)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn cursor_storage_preserves_the_stamp_without_exposing_it_to_roster_rows() {
        let old: Stored = serde_json::from_value(json!({"latest":7,"read_through":5})).unwrap();
        assert!(old.receipt.is_none());
        let position = json!({"latest":7,"read_through":7});
        let order = pusher::Order::new(1000, 6);
        let mut row = Stored {
            cursor: serde_json::from_value(position.clone()).unwrap(),
            receipt: Some(Stamp {
                epoch: pusher::order_epoch().into(),
                order,
                boot: 1,
            }),
            ..Stored::default()
        };
        let bytes = serde_json::to_vec(&row).unwrap();
        row = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(json!(row.cursor), position);
        assert!(row.opened_since(order));
        assert!(!row.opened_since(pusher::Order::new(1000, 7)));
        row.receipt.as_mut().unwrap().epoch = "prior-process".into();
        assert!(!row.opened_since(order));
        assert!(serde_json::from_value::<Stored>(json!({"latest":1,"read_through":2})).is_err());
    }

    #[test]
    fn only_an_older_clear_in_the_same_popup_epoch_can_be_retired_by_a_chat_read() {
        let mut pending = Read {
            order: pusher::Order::new(400, 3),
            order_epoch: pusher::order_epoch().into(),
            ..Read::default()
        };
        let row = Stored {
            receipt: Some(Stamp::current(pusher::Order::new(400, 4)).on_boot(3)),
            ..Stored::default()
        };
        assert!(row.supersedes(&pending));
        pending.decision_id = "another-card".into();
        assert!(!row.supersedes(&pending));
        pending.decision_id.clear();
        pending.order_epoch = "an-earlier-process".into();
        assert!(!row.supersedes(&pending));
        pending.order_epoch = pusher::order_epoch().into();
        pending.order = pusher::Order::new(400, 4);
        assert!(!row.supersedes(&pending));
    }

    #[test]
    fn a_read_keeps_its_place_between_questions_across_processes_and_clock_changes() {
        let old = Stamp {
            epoch: "first".into(),
            order: pusher::Order::new(8000, 5),
            boot: 4,
        };
        let recent = Stamp {
            epoch: "second".into(),
            order: pusher::Order::new(1000, 1),
            boot: 5,
        };
        let mut row = Stored {
            receipt: Some(old.clone()),
            notice: Some(recent.clone()),
            ..Stored::default()
        };
        assert_eq!(next_boot([&row].into_iter(), std::iter::empty()), 6);
        row.notice = None;
        assert_eq!(next_boot([&row].into_iter(), std::iter::empty()), 5);
        assert_eq!(next_boot([&row].into_iter(), [&recent].into_iter()), 6);
        assert!(recent.covers(&old));
        assert!(!old.covers(&recent));
        assert!(!old.clone().on_boot(6).covers(&recent));
        let current = Stamp::current(pusher::Order::new(0, 0)).on_boot(6);
        assert!(current.covers(&recent));
        assert!(!recent.covers(&current));
        // Separate old epochs have no recorded order before this upgrade.
        let mut legacy = serde_json::to_value(&old).unwrap();
        legacy.as_object_mut().unwrap().remove("boot");
        let restored: Stamp = serde_json::from_value(legacy).unwrap();
        assert_eq!(restored.boot, 0);
        assert!(!restored.covers(&Stamp::current(pusher::Order::new(0, 0))));
    }
}
