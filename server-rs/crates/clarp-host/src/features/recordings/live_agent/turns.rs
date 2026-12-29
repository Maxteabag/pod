//! Whose turn it is to be read. Words come faster than a model reads them, so one reading runs for
//! a recording at a time, and the next takes the newest words for every pause that waits.
use super::super::{Answer, disk};
use super::judge::{Conversation, Moment, Role};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// By recording.
#[derive(Default)]
pub(in super::super) struct Turns(Mutex<HashMap<String, Arc<Turn>>>);

#[derive(Default)]
struct Newest {
    /// How many pauses arrived.
    pauses: u64,
    /// What the last of them brought, until it is taken.
    moment: Option<Moment>,
    /// Its unsettled words, which stay until the next pause.
    unsettled: String,
}

#[derive(Default)]
pub(super) struct Turn {
    newest: Mutex<Newest>,
    /// Held while the model reads.
    pub read: tokio::sync::Mutex<Read>,
    listens: tokio::sync::Mutex<Kept>,
    acts: tokio::sync::Mutex<Kept>,
}

/// The last reading of a recording.
#[derive(Default)]
pub(super) struct Read {
    /// The number of the last pause it took in.
    pub pauses: u64,
    /// The unsettled words that were read last, by either model.
    pub unsettled: String,
    /// How far the model that acts had read when it was last asked: the last segment, and the
    /// unsettled words after it. The one that listens is told.
    pub acted: Option<(Option<u32>, String)>,
    /// Why the model did not answer, where it did not.
    pub failed: Option<String>,
}

/// A model that is kept at hand.
#[derive(Default)]
pub(super) struct Kept {
    pub conversation: Option<Conversation>,
    /// When one was last begun, whatever came of it.
    pub begun: Option<Instant>,
}

impl Turns {
    pub(super) fn of(&self, id: &str) -> Answer<Arc<Turn>> {
        let mut turns = self.0.lock().map_err(disk)?;
        Ok(turns.entry(id.to_owned()).or_default().clone())
    }

    /// The words of a recording that have not settled, as its last pause had them.
    pub(super) fn unsettled(&self, id: &str) -> Answer<String> {
        let turns = self.0.lock().map_err(disk)?;
        let Some(turn) = turns.get(id) else {
            return Ok(String::new());
        };
        Ok(turn.newest.lock().map_err(disk)?.unsettled.clone())
    }

    pub(in super::super) fn forget(&self, id: &str) -> Answer<()> {
        self.0.lock().map_err(disk)?.remove(id);
        Ok(())
    }
}

impl Turn {
    /// Held while that model answers, or reads what it is shown first.
    pub(super) fn kept(&self, role: Role) -> &tokio::sync::Mutex<Kept> {
        match role {
            Role::Listens => &self.listens,
            Role::Acts => &self.acts,
        }
    }

    /// Takes in what a pause brought, and gives the pause its number.
    pub(super) fn arrived(&self, moment: Moment) -> Answer<u64> {
        let mut newest = self.newest.lock().map_err(disk)?;
        newest.pauses += 1;
        newest.unsettled.clone_from(&moment.unsettled);
        newest.moment = Some(moment);
        Ok(newest.pauses)
    }

    /// The newest pause, where none was taken since it arrived.
    pub(super) fn newest(&self) -> Answer<Option<(u64, Moment)>> {
        let mut newest = self.newest.lock().map_err(disk)?;
        let number = newest.pauses;
        Ok(newest.moment.take().map(|moment| (number, moment)))
    }
}
