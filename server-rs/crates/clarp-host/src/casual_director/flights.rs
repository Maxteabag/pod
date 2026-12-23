//! The user's messages the front desk has not dealt with yet, in the order they were sent.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, PoisonError};

use clarp_kernel::conversation::Message;
use tokio::sync::Notify;

#[derive(Default)]
struct Open {
    next: u64,
    by_agent: HashMap<String, BTreeMap<u64, Message>>,
}

#[derive(Default)]
pub(super) struct Flights {
    open: Mutex<Open>,
    landed: Notify,
}

/// One message while the front desk deals with it. Dropped, it is dealt with.
pub(super) struct Flight {
    flights: Arc<Flights>,
    agent_id: String,
    place: u64,
    pub(super) message: Message,
}

impl Flights {
    pub(super) fn enter(self: &Arc<Self>, agent_id: &str, message: Message) -> Flight {
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        let place = open.next;
        open.next += 1;
        open.by_agent
            .entry(agent_id.to_owned())
            .or_default()
            .insert(place, message.clone());
        Flight {
            flights: Arc::clone(self),
            agent_id: agent_id.to_owned(),
            place,
            message,
        }
    }

    pub(super) fn any(&self, agent_id: &str) -> bool {
        self.open
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .by_agent
            .contains_key(agent_id)
    }
}

impl Flight {
    /// The message is dealt with: what was sent after it need not wait any more. Also what
    /// dropping the flight does.
    pub(super) fn land(&self) {
        let mut open = self
            .flights
            .open
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(sent) = open.by_agent.get_mut(&self.agent_id) {
            sent.remove(&self.place);
            if sent.is_empty() {
                open.by_agent.remove(&self.agent_id);
            }
        }
        drop(open);
        self.flights.landed.notify_waiters();
    }

    /// Whether this message was sent before and is not dealt with yet.
    pub(super) fn waits_for(&self, message_id: &str) -> bool {
        self.earlier()
            .iter()
            .any(|earlier| earlier.id == message_id)
    }

    /// What the user sent before this message and is not dealt with yet, oldest first.
    pub(super) fn earlier(&self) -> Vec<Message> {
        let open = self
            .flights
            .open
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        open.by_agent
            .get(&self.agent_id)
            .into_iter()
            .flat_map(|sent| sent.range(..self.place))
            .map(|(_, message)| message.clone())
            .collect()
    }

    /// Waits until all that was sent before this message is dealt with. Nothing sent later is
    /// waited for, so two messages never wait for each other.
    pub(super) async fn earlier_landed(&self) {
        loop {
            let landed = self.flights.landed.notified();
            tokio::pin!(landed);
            landed.as_mut().enable();
            if self.earlier().is_empty() {
                return;
            }
            landed.await;
        }
    }
}

impl Drop for Flight {
    fn drop(&mut self) {
        self.land();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn sent(id: &str) -> Message {
        Message {
            id: id.into(),
            ..Message::default()
        }
    }

    #[tokio::test]
    async fn a_message_waits_for_what_was_sent_before_it_and_for_nothing_else() {
        let flights = Arc::new(Flights::default());
        let first = flights.enter("shop", sent("u-1"));
        let second = flights.enter("shop", sent("u-2"));
        let other = flights.enter("bakery", sent("u-3"));
        first.earlier_landed().await;
        other.earlier_landed().await;
        assert_eq!(second.earlier(), [sent("u-1")]);

        let waits = tokio::spawn(async move {
            second.earlier_landed().await;
            second.message.id.clone()
        });
        tokio::task::yield_now().await;
        assert!(!waits.is_finished());
        first.land();
        assert_eq!(waits.await.unwrap(), "u-2");
        assert!(!flights.any("shop") && flights.any("bakery"));

        // Landed, it is nobody's to hand over any more, and dropping it takes no other along.
        let third = flights.enter("shop", sent("u-4"));
        let fourth = flights.enter("shop", sent("u-5"));
        assert!(fourth.waits_for("u-4") && !fourth.waits_for("u-5"));
        third.land();
        assert!(!fourth.waits_for("u-4"));
        drop((first, third));
        assert!(flights.any("shop"));
    }
}
