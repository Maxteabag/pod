//! The sheet where somebody says who can read an artifact, asked as a window
//! does: the test is its UI thread, and answers arrive on others.
#![allow(dead_code)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use clarp_core::org_client::SharingChange;
use clarp_engine::sharing::{Open, Outcome, Place, Readers};
use clarp_net::sharing::SharingSource;

pub struct Desk {
    pub readers: Readers,
    _runtime: tokio::runtime::Runtime,
}

impl Desk {
    pub fn new() -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        Self { readers: Readers::new(runtime.handle().clone(), || {}), _runtime: runtime }
    }

    /// With who can read what `source` knows, once that was read.
    pub fn of(place: Place, source: Arc<dyn SharingSource>) -> Self {
        let mut desk = Self::new();
        desk.readers.open(place, source);
        desk.until("it was read", |open| !open.reading);
        desk
    }

    pub fn open(&self) -> &Open {
        self.readers.sheet().unwrap()
    }

    pub fn until(&mut self, what: &str, done: impl Fn(&Open) -> bool) {
        let started = Instant::now();
        while !done(self.open()) {
            assert!(started.elapsed() < Duration::from_secs(10), "timed out: {what}");
            std::thread::sleep(Duration::from_millis(2));
            self.readers.pump();
        }
    }

    /// What there is to tell the person, once.
    pub fn told(&mut self) -> Outcome {
        self.until("something is told", |open| open.outcome.is_some());
        self.readers.take_outcome().unwrap()
    }

    pub fn writes(&mut self, change: SharingChange) -> Outcome {
        self.readers.write(change);
        self.told()
    }

    /// Counts the changes of who can read it. None: nobody else can.
    pub fn number(&self) -> Option<u64> {
        self.open().now.as_ref().map(|now| now.revision)
    }
}
