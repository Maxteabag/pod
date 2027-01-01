//! Work that takes long, or much of the memory. Each kind of it has a thread of its own and is done
//! there one after the other: those who want something else do not wait for it, and a small machine
//! has only one piece of it in its memory. What that gives back may be kept for the thread that had
//! it, and the next one has the same thread.
use crate::ApiError;
use std::fmt::Display;
use std::io;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Mutex, PoisonError};
use std::thread;
use tokio::sync::oneshot;

type Work = Box<dyn FnOnce() + Send>;

/// The thread for one kind of work.
pub struct Aside {
    name: &'static str,
    worker: Mutex<Option<Sender<Work>>>,
}

impl Aside {
    pub const fn new(name: &'static str) -> Self {
        Self {
            name,
            worker: Mutex::new(None),
        }
    }

    /// Does this when it is its turn. Nothing is begun for somebody who has gone by then.
    pub async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, ApiError> {
        let (answer, answered) = oneshot::channel();
        let work = move || {
            if !answer.is_closed() {
                let _ = answer.send(work());
            }
        };
        let failed = |err: &dyn Display| ApiError::internal(format!("{}: {err}", self.name));
        let begun = self.worker()?.send(Box::new(work));
        begun.map_err(|err| failed(&err))?;
        answered.await.map_err(|err| failed(&err))
    }

    fn worker(&self) -> io::Result<Sender<Work>> {
        let mut worker = self.worker.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(worker) = &*worker {
            return Ok(worker.clone());
        }
        let (sender, work) = channel::<Work>();
        let all = move || {
            for one in work {
                // Whatever is wrong with one of them, the next one has its turn.
                let _ = catch_unwind(AssertUnwindSafe(one));
            }
        };
        thread::Builder::new().name(self.name.into()).spawn(all)?;
        Ok(worker.insert(sender).clone())
    }
}
