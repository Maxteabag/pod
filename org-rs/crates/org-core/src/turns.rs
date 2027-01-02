//! Turns to do what only one may do at a time.
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use tokio::sync::{Mutex as Place, OwnedMutexGuard};

/// Those who want to do the same have their turn one after the other, in the order in which they
/// came. Nobody waits for somebody who wants to do something else.
#[derive(Default)]
pub struct Turns(Mutex<BTreeMap<String, Weak<Place<()>>>>);

/// It is over when this is dropped.
pub type Turn = OwnedMutexGuard<()>;

impl Turns {
    pub const fn new() -> Self {
        Self(Mutex::new(BTreeMap::new()))
    }

    pub async fn wait(&self, what: &str) -> Turn {
        self.place(what).lock_owned().await
    }

    fn place(&self, what: &str) -> Arc<Place<()>> {
        let mut places = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        // Nothing stays of what nobody does any more, and nobody waits for.
        places.retain(|_, place| place.strong_count() > 0);
        let place = places.get(what).and_then(Weak::upgrade);
        let place = place.unwrap_or_default();
        places.insert(what.to_string(), Arc::downgrade(&place));
        place
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::FutureExt as _;

    #[test]
    fn only_those_who_want_the_same_wait_and_nothing_stays_of_it() {
        let turns = Turns::new();
        let at_once = |what: &str| turns.wait(what).now_or_never();
        let everything: Vec<_> = (0..1000).map(|n| n.to_string()).collect();
        let held: Vec<_> = everything.iter().map(|what| at_once(what)).collect();
        assert!(held.iter().all(Option::is_some));
        let mut next = Box::pin(turns.wait("7"));
        assert!(next.as_mut().now_or_never().is_none());
        drop(held);
        // The one who came first has it, and not somebody who comes just now.
        assert!(at_once("7").is_none());
        drop(next.now_or_never().unwrap());
        drop(at_once("7").unwrap());
        assert_eq!(turns.0.lock().unwrap().len(), 1);
    }
}
