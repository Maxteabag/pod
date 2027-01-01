//! Answers for something that lives on the UI thread and is about one thing at
//! a time. They arrive on other threads, call the UI's `wake` and are taken in
//! by whoever asked. An answer about what was there before is dropped.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use tokio::runtime::Handle;

type Take<T> = Box<dyn FnOnce(&mut T) + Send>;

pub(crate) struct Answers<T> {
    runtime: Handle,
    wake: Arc<dyn Fn() + Send + Sync>,
    sender: Sender<(u64, Take<T>)>,
    arrived: Receiver<(u64, Take<T>)>,
    /// What an answer has to be about.
    turn: u64,
}

impl<T: 'static> Answers<T> {
    pub fn new(runtime: Handle, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (sender, arrived) = channel();
        Self { runtime, wake: Arc::new(wake), sender, arrived, turn: 0 }
    }

    /// It is about something else from now on.
    pub fn turn(&mut self) {
        self.turn += 1;
    }

    /// The next that has arrived and is still wanted.
    pub fn next(&mut self) -> Option<Take<T>> {
        loop {
            let (turn, take) = self.arrived.try_recv().ok()?;
            if turn == self.turn {
                return Some(take);
            }
        }
    }

    pub fn ask<A: Send + 'static>(
        &self,
        answer: impl Future<Output = A> + Send + 'static,
        take: impl FnOnce(&mut T, A) + Send + 'static,
    ) {
        let (turn, sender, wake) = (self.turn, self.sender.clone(), self.wake.clone());
        self.runtime.spawn(async move {
            let answer = answer.await;
            if sender.send((turn, Box::new(move |asked| take(asked, answer)))).is_ok() {
                wake();
            }
        });
    }
}
