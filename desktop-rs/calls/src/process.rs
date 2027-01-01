//! The process that has the media library, seen from the app.

use std::io::{BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use super::wire::{Frame, read_frame};
use super::{Ask, CallEngine, Heard, Out, Picture, Wake, Whose};

/// How long it may take to leave a call. Then the process is ended.
pub const PATIENCE: Duration = Duration::from_secs(3);

/// The newest picture of each of the two, until somebody looks at it. One that
/// nobody saw gives way to the next.
#[derive(Default)]
struct Newest([Option<Picture>; 2]);

pub struct Process {
    child: Option<Child>,
    asks: Option<ChildStdin>,
    heard: Receiver<Heard>,
    newest: Arc<Mutex<Newest>>,
    /// It said that it is out, or it is gone.
    out: bool,
}

impl Process {
    /// Starts `program`, which talks as [`Ask`] and [`Heard`] are written.
    pub fn start(mut program: Command, wake: Wake) -> Option<Self> {
        // What the library complains about names addresses, so nobody reads it.
        let mut child = program.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
        let (asks, mut told) = (child.stdin.take()?, BufReader::with_capacity(1 << 20, child.stdout.take()?));
        let (tell, heard) = channel();
        let newest = Arc::new(Mutex::new(Newest::default()));
        let to = newest.clone();
        std::thread::spawn(move || {
            let (mut was_in, mut is_out) = (false, false);
            while let Ok(frame) = read_frame(&mut told) {
                match frame {
                    Frame::Heard(heard) => {
                        was_in |= heard == Heard::In;
                        is_out |= matches!(heard, Heard::Out(_));
                        if tell.send(heard).is_err() {
                            return;
                        }
                    }
                    Frame::Picture(whose, picture) => {
                        let mut newest = to.lock().unwrap_or_else(PoisonError::into_inner);
                        if newest.0[whose as usize].replace(picture).is_some() {
                            // Nobody has looked since the last one.
                            continue;
                        }
                    }
                    Frame::Other => continue,
                }
                wake();
            }
            // It did not say good-bye.
            let why = if was_in { Out::Lost } else { Out::Failed };
            if !is_out && tell.send(Heard::Out(why)).is_ok() {
                wake();
            }
        });
        Some(Self { child: Some(child), asks: Some(asks), heard, newest, out: false })
    }

    /// Which process it is, until it was told to leave.
    pub fn id(&self) -> Option<u32> {
        self.child.as_ref().map(Child::id)
    }

    /// Lets it leave, and ends it if it does not.
    fn leave(&mut self) {
        let Some(mut child) = self.child.take() else { return };
        // That nobody asks any more also tells it to leave.
        drop(self.asks.take());
        std::thread::spawn(move || {
            let until = Instant::now() + PATIENCE;
            while Instant::now() < until {
                if !matches!(child.try_wait(), Ok(None)) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            let _ = child.kill();
            let _ = child.wait();
        });
    }
}

impl CallEngine for Process {
    fn ask(&mut self, what: Ask) {
        if let Some(asks) = &mut self.asks {
            // One that is gone says so itself.
            let _ = asks.write_all(what.line().as_bytes()).and_then(|()| asks.flush());
        }
        if what == Ask::Leave {
            self.leave();
        }
    }

    fn next(&mut self) -> Option<Heard> {
        if self.out {
            return None;
        }
        let heard = self.heard.try_recv().ok()?;
        self.out = matches!(heard, Heard::Out(_));
        Some(heard)
    }

    fn picture(&mut self, whose: Whose) -> Option<Picture> {
        self.newest.lock().unwrap_or_else(PoisonError::into_inner).0[whose as usize].take()
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.leave();
    }
}
