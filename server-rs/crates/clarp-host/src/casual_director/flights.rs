//! The user's messages the front desk has not dealt with yet, in the order they were sent.
//!
//! What the user writes while nothing is decided about their last words belongs with those: the
//! messages are judged together, as one, and get one answer. Two judgements at once would be two
//! answers that know nothing of each other.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use clarp_kernel::conversation::Message;
use tokio::sync::Notify;

/// Messages that are judged together, oldest first.
struct Group {
    messages: Vec<Message>,
    /// Nothing is chosen for them yet: what the user writes now joins them.
    undecided: bool,
}

#[derive(Default)]
struct Open {
    next: u64,
    by_agent: HashMap<String, BTreeMap<u64, Group>>,
}

impl Open {
    /// Takes out the messages nothing is decided about, oldest first: those that stand behind
    /// all that is. One before a later choice keeps its place.
    fn gather(&mut self, agent_id: &str) -> Vec<Message> {
        let Some(groups) = self.by_agent.get_mut(agent_id) else {
            return Vec::new();
        };
        let chosen = groups.iter().rev().find(|(_, group)| !group.undecided);
        let behind = chosen.map_or(0, |(place, _)| place + 1);
        groups
            .split_off(&behind)
            .into_values()
            .flat_map(|group| group.messages)
            .collect()
    }
}

#[derive(Default)]
pub(super) struct Flights {
    open: Mutex<Open>,
    changed: Notify,
}

/// Messages while the front desk deals with them. Dropped, they are dealt with.
pub(super) struct Flight {
    flights: Arc<Flights>,
    agent_id: String,
    place: u64,
}

impl Flights {
    fn open(&self) -> MutexGuard<'_, Open> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The flight of a new message, which takes along those nothing is decided about.
    pub(super) fn enter(self: &Arc<Self>, agent_id: &str, message: Message) -> Flight {
        let mut open = self.open();
        let mut messages = open.gather(agent_id);
        messages.push(message);
        self.fly(open, agent_id, messages, true)
    }

    /// The flight of all messages nothing is decided about, which nobody will judge any more.
    pub(super) fn let_go(self: &Arc<Self>, agent_id: &str) -> Option<Flight> {
        let mut open = self.open();
        let messages = open.gather(agent_id);
        (!messages.is_empty()).then(|| self.fly(open, agent_id, messages, false))
    }

    fn fly(
        self: &Arc<Self>,
        mut open: MutexGuard<'_, Open>,
        agent_id: &str,
        messages: Vec<Message>,
        undecided: bool,
    ) -> Flight {
        let place = open.next;
        open.next += 1;
        let groups = open.by_agent.entry(agent_id.to_owned()).or_default();
        groups.insert(
            place,
            Group {
                messages,
                undecided,
            },
        );
        drop(open);
        self.changed.notify_waiters();
        Flight {
            flights: Arc::clone(self),
            agent_id: agent_id.to_owned(),
            place,
        }
    }

    /// Whether this message is being dealt with.
    pub(super) fn has(&self, agent_id: &str, message_id: &str) -> bool {
        let open = self.open();
        let mut groups = open.by_agent.get(agent_id).into_iter().flatten();
        groups.any(|(_, group)| group.messages.iter().any(|one| one.id == message_id))
    }

    /// Waits until nothing of the user's is being dealt with.
    pub(super) async fn all_landed(&self, agent_id: &str) {
        self.until(|| !self.any(agent_id)).await;
    }

    pub(super) fn any(&self, agent_id: &str) -> bool {
        self.open().by_agent.contains_key(agent_id)
    }

    /// Waits until `over` says so. It is asked again each time a flight changes.
    async fn until(&self, over: impl Fn() -> bool) {
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if over() {
                return;
            }
            changed.await;
        }
    }
}

impl Flight {
    fn with<T>(&self, of: impl FnOnce(&mut BTreeMap<u64, Group>) -> T) -> Option<T> {
        let mut open = self.flights.open();
        open.by_agent.get_mut(&self.agent_id).map(of)
    }

    /// The messages to judge, oldest first. `None`: a later message took them along, and its
    /// flight deals with them.
    pub(super) fn messages(&self) -> Option<Vec<Message>> {
        self.with(|groups| Some(groups.get(&self.place)?.messages.clone()))
            .flatten()
    }

    /// Waits until these are no longer the messages that were judged, of which there were so
    /// many.
    pub(super) async fn outgrown(&self, judged: usize) {
        let grown = || self.messages().is_none_or(|now| now.len() != judged);
        self.flights.until(grown).await;
    }

    /// Something is chosen for these messages, and what comes later is judged by itself.
    /// `false`: they are no longer those that were judged.
    pub(super) fn choose(&self, judged: usize) -> bool {
        let chosen = self.with(|groups| {
            let group = groups.get_mut(&self.place)?;
            let same = group.messages.len() == judged;
            group.undecided &= !same;
            Some(same)
        });
        chosen.flatten().unwrap_or(false)
    }

    /// Whether something is chosen already for words the user sent after these.
    pub(super) fn is_overtaken(&self) -> bool {
        let chosen = self.with(|groups| {
            let mut later = groups.range(self.place + 1..);
            later.any(|(_, later)| !later.undecided)
        });
        chosen.unwrap_or(false)
    }

    /// What was chosen could not be done, and nothing is chosen again. Messages that came
    /// right after and are not decided about take these along.
    pub(super) fn choose_again(&self) {
        self.with(|groups| {
            let Some(mut group) = groups.remove(&self.place) else {
                return;
            };
            let next = groups.range_mut(self.place..).map(|(_, next)| next).next();
            if let Some(later) = next.filter(|next| next.undecided) {
                later.messages.splice(0..0, group.messages);
            } else {
                group.undecided = true;
                groups.insert(self.place, group);
            }
        });
        self.flights.changed.notify_waiters();
    }

    /// The messages are dealt with: what was sent after them need not wait any more. Also what
    /// dropping the flight does.
    pub(super) fn land(&self) {
        let mut open = self.flights.open();
        if let Some(groups) = open.by_agent.get_mut(&self.agent_id) {
            groups.remove(&self.place);
            if groups.is_empty() {
                open.by_agent.remove(&self.agent_id);
            }
        }
        drop(open);
        self.flights.changed.notify_waiters();
    }

    /// Whether this message was sent before and is not dealt with yet.
    pub(super) fn waits_for(&self, message_id: &str) -> bool {
        self.earlier()
            .iter()
            .any(|earlier| earlier.id == message_id)
    }

    /// What the user sent before these messages and is not dealt with yet, oldest first.
    pub(super) fn earlier(&self) -> Vec<Message> {
        self.with(|groups| {
            let earlier = groups.range(..self.place);
            earlier
                .flat_map(|(_, group)| group.messages.clone())
                .collect()
        })
        .unwrap_or_default()
    }

    /// Waits until all that was sent before these messages is dealt with. Nothing sent later is
    /// waited for, so two flights never wait for each other.
    pub(super) async fn earlier_landed(&self) {
        self.flights.until(|| self.earlier().is_empty()).await;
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

    fn ids(messages: &[Message]) -> Vec<&str> {
        messages.iter().map(|message| message.id.as_str()).collect()
    }

    #[tokio::test]
    async fn a_message_waits_for_what_was_decided_before_it_and_for_nothing_else() {
        let flights = Arc::new(Flights::default());
        let first = flights.enter("shop", sent("u-1"));
        assert!(first.choose(1));
        let second = flights.enter("shop", sent("u-2"));
        let other = flights.enter("bakery", sent("u-3"));
        first.earlier_landed().await;
        other.earlier_landed().await;
        assert_eq!(second.earlier(), [sent("u-1")]);
        assert!(second.waits_for("u-1") && !second.waits_for("u-2"));

        let waits = tokio::spawn(async move { second.earlier_landed().await });
        tokio::task::yield_now().await;
        assert!(!waits.is_finished());
        first.land();
        waits.await.unwrap();
        assert!(!flights.any("shop") && flights.any("bakery"));
    }

    #[tokio::test]
    async fn what_is_written_before_a_choice_is_judged_with_what_came_before_it() {
        let flights = Arc::new(Flights::default());
        let first = flights.enter("shop", sent("u-1"));
        let second = flights.enter("shop", sent("u-2"));
        first.outgrown(1).await;
        assert!(first.messages().is_none(), "the later flight has it");
        assert!(!first.choose(1), "so nothing is chosen for it here");
        drop(first);
        let third = flights.enter("shop", sent("u-3"));
        assert!(second.messages().is_none());
        assert_eq!(ids(&third.messages().unwrap()), ["u-1", "u-2", "u-3"]);
        assert!(!third.choose(2), "a choice about fewer messages is none");
        assert!(third.choose(3));

        // Chosen, they are not taken along; not done after all, they join what came meanwhile.
        let fourth = flights.enter("shop", sent("u-4"));
        assert_eq!(ids(&fourth.messages().unwrap()), ["u-4"]);
        third.choose_again();
        assert!(third.messages().is_none());
        fourth.outgrown(1).await;
        assert_eq!(
            ids(&fourth.messages().unwrap()),
            ["u-1", "u-2", "u-3", "u-4"]
        );
        fourth.choose_again();
        assert_eq!(fourth.messages().unwrap().len(), 4, "nobody else has them");
        drop((third, fourth));
        assert!(!flights.any("shop"));
    }

    #[tokio::test]
    async fn words_that_are_open_again_never_move_behind_later_ones() {
        let flights = Arc::new(Flights::default());
        let first = flights.enter("shop", sent("u-1"));
        assert!(first.choose(1));
        let second = flights.enter("shop", sent("u-2"));
        assert!(second.choose(1) && first.is_overtaken());
        first.choose_again();
        let third = flights.enter("shop", sent("u-3"));
        assert_eq!(ids(&first.messages().unwrap()), ["u-1"]);
        assert_eq!(ids(&third.earlier()), ["u-1", "u-2"]);
        assert!(!third.is_overtaken());

        // Nobody judges any more: the last word goes, and only once those before it have.
        let gone = flights.let_go("shop").unwrap();
        assert!(third.messages().is_none() && flights.has("shop", "u-3"));
        assert_eq!(ids(&gone.messages().unwrap()), ["u-3"]);
        assert!(flights.let_go("shop").is_none(), "u-1 goes before u-2");
        drop((first, second, third, gone));
        flights.all_landed("shop").await;
    }
}
