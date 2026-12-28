//! Whose turn it is to be read. Words come faster than a model reads them, so one reading runs for
//! a recording at a time, and the next takes the newest words for every pause that waits.
use super::super::{Answer, disk};
use super::judge::{Conversation, Moment};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// By recording.
#[derive(Default)]
pub(in super::super) struct Turns(Mutex<HashMap<String, Arc<Turn>>>);

#[derive(Default)]
pub(super) struct Turn {
    /// How many pauses arrived, and what the last of them brought, until it is taken.
    newest: Mutex<(u64, Option<Moment>)>,
    /// Held while the model reads.
    pub read: tokio::sync::Mutex<Read>,
}

/// The last reading of a recording.
#[derive(Default)]
pub(super) struct Read {
    /// The number of the last pause it took in.
    pub pauses: u64,
    /// The unsettled words that were read last, by either model. They are kept nowhere else.
    pub unsettled: String,
    /// How far the model that acts had read when it was last asked: the last segment, and the
    /// unsettled words after it. The one that listens is told.
    pub acted: Option<(Option<u32>, String)>,
    /// Why the model did not answer, where it did not.
    pub failed: Option<String>,
    /// The model that acts, where it is kept at hand.
    pub conversation: Option<Conversation>,
    /// When one was last begun, whatever came of it.
    pub begun: Option<Instant>,
}

impl Turns {
    pub(super) fn of(&self, id: &str) -> Answer<Arc<Turn>> {
        let mut turns = self.0.lock().map_err(disk)?;
        Ok(turns.entry(id.to_owned()).or_default().clone())
    }

    pub(in super::super) fn forget(&self, id: &str) -> Answer<()> {
        self.0.lock().map_err(disk)?.remove(id);
        Ok(())
    }
}

impl Turn {
    /// Takes in what a pause brought, and gives the pause its number.
    pub(super) fn arrived(&self, moment: Moment) -> Answer<u64> {
        let mut newest = self.newest.lock().map_err(disk)?;
        *newest = (newest.0 + 1, Some(moment));
        Ok(newest.0)
    }

    /// The newest pause, where none was taken since it arrived.
    pub(super) fn newest(&self) -> Answer<Option<(u64, Moment)>> {
        let mut newest = self.newest.lock().map_err(disk)?;
        let number = newest.0;
        Ok(newest.1.take().map(|moment| (number, moment)))
    }
}
