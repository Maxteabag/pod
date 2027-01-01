//! An engine for tests. It does what the test says, and notes what it was
//! asked for.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::{Ask, Begin, CallEngine, Heard, Picture, Wake, Whose};

/// The test's side: all engines that were begun, one after the other.
#[derive(Clone, Default)]
pub struct Stage(Arc<Mutex<Inner>>);

#[derive(Default)]
struct Inner {
    /// What each engine was asked for.
    asked: Vec<Vec<Ask>>,
    /// What the newest one has to say.
    says: VecDeque<Heard>,
    pictures: [Option<Picture>; 2],
    wake: Option<Wake>,
    /// There is no process to be had.
    broken: bool,
}

struct Fake {
    stage: Stage,
    number: usize,
}

impl Stage {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What the app begins its engines with.
    pub fn begin(&self) -> Begin {
        let stage = self.clone();
        Box::new(move |wake| {
            let mut inner = stage.inner();
            if inner.broken {
                return None;
            }
            inner.asked.push(Vec::new());
            inner.says.clear();
            inner.pictures = [None, None];
            inner.wake = Some(wake);
            let number = inner.asked.len() - 1;
            Some(Box::new(Fake { stage: stage.clone(), number }))
        })
    }

    pub fn break_down(&self, broken: bool) {
        self.inner().broken = broken;
    }

    /// The newest engine says this.
    pub fn say(&self, heard: Heard) {
        let wake = {
            let mut inner = self.inner();
            inner.says.push_back(heard);
            inner.wake.clone()
        };
        if let Some(wake) = wake {
            wake();
        }
    }

    pub fn show(&self, whose: Whose, picture: Picture) {
        let wake = {
            let mut inner = self.inner();
            inner.pictures[whose as usize] = Some(picture);
            inner.wake.clone()
        };
        if let Some(wake) = wake {
            wake();
        }
    }

    /// How many engines were begun.
    pub fn engines(&self) -> usize {
        self.inner().asked.len()
    }

    /// What the newest engine was asked for so far.
    pub fn asked(&self) -> Vec<Ask> {
        self.inner().asked.last().cloned().unwrap_or_default()
    }

    /// Whether every engine but the newest was told to leave. Nobody is ever
    /// in two calls.
    pub fn is_tidy(&self) -> bool {
        let inner = self.inner();
        let old = inner.asked.len().saturating_sub(1);
        inner.asked[..old].iter().all(|asked| asked.last() == Some(&Ask::Leave))
    }
}

impl CallEngine for Fake {
    fn ask(&mut self, what: Ask) {
        self.stage.inner().asked[self.number].push(what);
    }

    fn next(&mut self) -> Option<Heard> {
        let mut inner = self.stage.inner();
        if inner.asked.len() != self.number + 1 { None } else { inner.says.pop_front() }
    }

    fn picture(&mut self, whose: Whose) -> Option<Picture> {
        let mut inner = self.stage.inner();
        if inner.asked.len() != self.number + 1 { None } else { inner.pictures[whose as usize].take() }
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        let mut inner = self.stage.inner();
        let asked = &mut inner.asked[self.number];
        if asked.last() != Some(&Ask::Leave) {
            asked.push(Ask::Leave);
        }
    }
}
