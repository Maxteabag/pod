//! What a gateway turn waits for: the head of an answer, and its lines. Both are read on a
//! thread of their own, so that a Stop ends the turn at once, and not when the model next says
//! something, which one that is thinking, or a connection that is gone, may not do for long.

use std::io::{self, BufRead as _, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

/// How often a turn that waits looks for its Stop.
const LOOK: Duration = Duration::from_millis(100);
/// How long an answer under way may say nothing before its connection is taken to be gone.
const SILENT_MOST: Duration = Duration::from_secs(5 * 60);

fn stopped(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        return Err("gateway turn cancelled".to_string());
    }
    Ok(())
}

/// What `work` gives, unless the turn is stopped first: then its thread ends by itself, with the
/// limits of the request it made.
pub(super) fn unless_stopped<T: Send + 'static>(
    cancel: &AtomicBool,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    let (done, waits) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("gateway-request".into())
        .spawn(move || {
            let _ = done.send(work());
        })
        .map_err(|error| format!("could not spawn gateway thread: {error}"))?;
    loop {
        stopped(cancel)?;
        match waits.recv_timeout(LOOK) {
            Ok(done) => return Ok(done),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                return Err("gateway request ended without an answer".to_string());
            }
        }
    }
}

/// The lines of an answer, as they come.
pub(super) struct Lines {
    said: mpsc::Receiver<Option<io::Result<String>>>,
    silent_most: Duration,
}

impl Lines {
    pub(super) fn of(answer: impl Read + Send + 'static) -> Result<Self, String> {
        Self::within(answer, SILENT_MOST)
    }

    fn within(answer: impl Read + Send + 'static, silent_most: Duration) -> Result<Self, String> {
        // A few lines ahead and no more: a turn that is slow to take them holds the model back.
        let (say, said) = mpsc::sync_channel(64);
        std::thread::Builder::new()
            .name("gateway-answer".into())
            .spawn(move || {
                for line in io::BufReader::new(answer).lines() {
                    let failed = line.is_err();
                    if say.send(Some(line)).is_err() || failed {
                        return;
                    }
                }
                let _ = say.send(None);
            })
            .map_err(|error| format!("could not spawn gateway thread: {error}"))?;
        Ok(Self { said, silent_most })
    }

    /// The next line; `None` at the end of the answer.
    pub(super) fn next(&self, cancel: &AtomicBool) -> Result<Option<String>, String> {
        let since = Instant::now();
        loop {
            stopped(cancel)?;
            match self.said.recv_timeout(LOOK) {
                Ok(line) => {
                    let line = line.transpose();
                    return line.map_err(|error| format!("gateway stream read error: {error}"));
                }
                Err(RecvTimeoutError::Timeout) if since.elapsed() < self.silent_most => {}
                Err(RecvTimeoutError::Timeout) => {
                    let secs = self.silent_most.as_secs();
                    return Err(format!("gateway stream said nothing for {secs} s"));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err("gateway stream ended without a word".to_string());
                }
            }
        }
    }
}

/// The first `most` bytes of an answer that is read as one text, and why it broke off where it
/// did. The outer error: the turn was stopped.
pub(super) fn text(
    answer: impl Read + Send + 'static,
    most: u64,
    cancel: &AtomicBool,
) -> Result<(String, Option<String>), String> {
    let lines = Lines::of(answer.take(most))?;
    let mut said = String::new();
    loop {
        match lines.next(cancel) {
            Ok(Some(line)) => {
                said.push_str(&line);
                said.push('\n');
            }
            Ok(None) => return Ok((said, None)),
            Err(why) => {
                stopped(cancel)?;
                return Ok((said, Some(why)));
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// An answer that says its first words and then nothing, without an end.
    struct Stuck(io::Cursor<&'static [u8]>, mpsc::Receiver<()>);

    impl Read for Stuck {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            match self.0.read(buffer)? {
                0 => {
                    let _ = self.1.recv();
                    Ok(0)
                }
                read => Ok(read),
            }
        }
    }

    #[test]
    fn a_stop_ends_the_wait_for_an_answer_and_for_its_next_line() {
        let cancel = Arc::new(AtomicBool::new(false));
        let (over, waits) = mpsc::channel();
        let lines = Lines::of(Stuck(io::Cursor::new(&b"data: one\n"[..]), waits)).unwrap();
        assert_eq!(lines.next(&cancel).unwrap().unwrap(), "data: one");
        let stop = cancel.clone();
        let stops = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            stop.store(true, Ordering::Release);
        });
        assert_eq!(lines.next(&cancel).unwrap_err(), "gateway turn cancelled");
        stops.join().unwrap();

        let (_never, waits) = mpsc::channel::<()>();
        let asked = unless_stopped(&cancel, move || waits.recv());
        assert_eq!(asked.unwrap_err(), "gateway turn cancelled");
        let (_never, waits) = mpsc::channel();
        let read = text(Stuck(io::Cursor::new(&b"{"[..]), waits), 9, &cancel);
        assert_eq!(read.unwrap_err(), "gateway turn cancelled");
        drop(over);
    }

    #[test]
    fn an_answer_that_goes_silent_fails_and_one_that_ends_ends() {
        let cancel = AtomicBool::new(false);
        let (over, waits) = mpsc::channel();
        let answer = Stuck(io::Cursor::new(&b""[..]), waits);
        let lines = Lines::within(answer, Duration::from_millis(50)).unwrap();
        assert!(lines.next(&cancel).unwrap_err().contains("said nothing"));
        drop(over);

        let lines = Lines::of(io::Cursor::new(b"a\nb")).unwrap();
        assert_eq!(lines.next(&cancel).unwrap().as_deref(), Some("a"));
        assert_eq!(lines.next(&cancel).unwrap().as_deref(), Some("b"));
        assert_eq!(lines.next(&cancel).unwrap(), None);
        assert_eq!(unless_stopped(&cancel, || 7), Ok(7));
        let read = text(io::Cursor::new(b"{\n1}"), 3, &cancel).unwrap();
        assert_eq!(read, ("{\n1\n".to_string(), None));
    }
}
