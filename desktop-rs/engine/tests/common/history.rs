//! The versions of an artifact, asked for as a window does: the test is its
//! UI thread, and answers arrive on others.
#![allow(dead_code)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use clarp_engine::history::{History, Outcome, Shown, Versions};
use clarp_net::history::HistorySource;

pub struct Panel {
    pub history: History,
    _runtime: tokio::runtime::Runtime,
}

impl Panel {
    pub fn new() -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        Self { history: History::new(runtime.handle().clone(), || {}), _runtime: runtime }
    }

    /// With the newest versions of what `source` keeps.
    pub fn of(source: Arc<dyn HistorySource>) -> Self {
        let mut panel = Self::new();
        panel.history.open(source);
        panel.until("the versions are there", |open| !open.reading);
        panel
    }

    pub fn versions(&self) -> &Versions {
        self.history.versions().unwrap()
    }

    pub fn until(&mut self, what: &str, done: impl Fn(&Versions) -> bool) {
        let started = Instant::now();
        while !done(self.versions()) {
            assert!(started.elapsed() < Duration::from_secs(10), "timed out: {what}");
            std::thread::sleep(Duration::from_millis(2));
            self.history.pump();
        }
    }

    /// What there is to tell the person, once.
    pub fn told(&mut self) -> Outcome {
        self.until("something is told", |open| open.outcome.is_some());
        self.history.take_outcome().unwrap()
    }

    pub fn numbers(&self) -> Vec<u64> {
        self.versions().page.versions.iter().map(|version| version.number).collect()
    }

    pub fn shown(&self) -> Option<&Shown> {
        self.versions().shown.as_ref()
    }

    /// Asks for version `number`, and waits until it is there or is refused.
    pub fn looks_at(&mut self, number: u64, name: &str) -> &Shown {
        self.history.look_at(number, name);
        self.until("the version", |open| open.shown.as_ref().is_some_and(|shown| shown.row.is_some() || shown.problem.is_some()));
        self.shown().unwrap()
    }
}
