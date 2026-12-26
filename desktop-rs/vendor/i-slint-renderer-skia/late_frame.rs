//! A frame the window system does not hand out in time.
//!
//! While a display is off or a window is not composited, no buffer comes
//! back and acquiring the next frame blocks until its timeout, a second.
//! Drawing again at once would then keep the UI thread blocked for as long
//! as that lasts. After the first timeout the frame is awaited on a thread
//! of its own instead, and the UI thread is woken once when it is there.

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::thread::JoinHandle;

struct Waiting<T> {
    frame: Receiver<T>,
    cancelled: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

pub(crate) enum Late<T> {
    /// Nothing is awaited: acquire as usual.
    No,
    /// Still awaited: there is nothing to draw into.
    Awaited,
    Here(T),
}

pub(crate) struct LateFrame<T>(RefCell<Option<Waiting<T>>>);

impl<T> Default for LateFrame<T> {
    fn default() -> Self {
        Self(RefCell::new(None))
    }
}

impl<T: Send + 'static> LateFrame<T> {
    /// Awaits a frame on its own thread: `acquire` blocks for a bounded time
    /// and returns `None` when that ran out; `wake` runs on that thread once
    /// the frame can be taken. False when no thread could be started.
    pub(crate) fn wait(
        &self,
        mut acquire: impl FnMut() -> Option<T> + Send + 'static,
        wake: impl FnOnce() + Send + 'static,
    ) -> bool {
        self.stop();
        let (sender, frame) = channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let stopped = cancelled.clone();
        let thread = std::thread::Builder::new().name("late-frame".into()).spawn(move || {
            while !stopped.load(Ordering::Acquire) {
                if let Some(frame) = acquire() {
                    if sender.send(frame).is_ok() && !stopped.load(Ordering::Acquire) {
                        wake();
                    }
                    return;
                }
            }
        });
        let Ok(thread) = thread else { return false };
        *self.0.borrow_mut() = Some(Waiting { frame, cancelled, thread });
        true
    }

    /// Never blocks.
    pub(crate) fn take(&self) -> Late<T> {
        let mut waiting = self.0.borrow_mut();
        let Some(current) = waiting.as_ref() else { return Late::No };
        match current.frame.try_recv() {
            Ok(frame) => {
                *waiting = None;
                Late::Here(frame)
            }
            Err(TryRecvError::Empty) => Late::Awaited,
            // The thread ended with no frame: acquire as usual again.
            Err(TryRecvError::Disconnected) => {
                *waiting = None;
                Late::No
            }
        }
    }

    /// Ends the wait and gives back a frame that came meanwhile. A surface
    /// may be reconfigured or dropped only after this: it blocks until the
    /// acquire under way returns.
    pub(crate) fn stop(&self) {
        let Some(waiting) = self.0.borrow_mut().take() else { return };
        waiting.cancelled.store(true, Ordering::Release);
        let _ = waiting.thread.join();
    }
}

impl<T> Drop for LateFrame<T> {
    fn drop(&mut self) {
        if let Some(waiting) = self.0.get_mut().take() {
            waiting.cancelled.store(true, Ordering::Release);
            let _ = waiting.thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicUsize;
    use std::time::{Duration, Instant};

    const TIMEOUT: Duration = Duration::from_millis(50);

    /// A swapchain with no frame free until `release` sends one.
    fn swapchain<T: Send + 'static>() -> (std::sync::mpsc::Sender<T>, impl FnMut() -> Option<T> + Send + 'static) {
        let (release, frames) = channel();
        let frames = Mutex::new(frames);
        (release, move || frames.lock().unwrap().recv_timeout(TIMEOUT).ok())
    }

    #[test]
    fn a_withheld_frame_never_blocks_the_caller_and_wakes_it_once() {
        let late = LateFrame::default();
        assert!(matches!(late.take(), Late::No));
        let (release, acquire) = swapchain();
        let (woken, wakes) = channel();
        assert!(late.wait(acquire, move || woken.send(()).unwrap()));
        let began = Instant::now();
        let mut longest = Duration::ZERO;
        while began.elapsed() < TIMEOUT * 5 {
            let asked = Instant::now();
            assert!(matches!(late.take(), Late::Awaited));
            longest = longest.max(asked.elapsed());
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(longest < TIMEOUT, "asking took {longest:?}");
        assert!(wakes.try_recv().is_err(), "nothing to draw yet");
        release.send(7).unwrap();
        wakes.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(late.take(), Late::Here(7)));
        assert!(matches!(late.take(), Late::No), "the next frame is acquired as usual");
        assert!(wakes.try_recv().is_err());
    }

    /// Counts the frames alive: one left over would make the surface refuse
    /// to be configured.
    struct Frame(Arc<AtomicUsize>);
    impl Drop for Frame {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn stopping_ends_the_wait_and_gives_a_frame_back() {
        for came in [false, true] {
            for dropped in [false, true] {
                let alive = Arc::new(AtomicUsize::new(0));
                let late = LateFrame::default();
                let (release, acquire) = swapchain();
                let (woken, wakes) = channel();
                assert!(late.wait(acquire, move || {
                    let _ = woken.send(());
                }));
                if came {
                    alive.fetch_add(1, Ordering::SeqCst);
                    release.send(Frame(alive.clone())).unwrap();
                    wakes.recv_timeout(Duration::from_secs(5)).unwrap();
                }
                if dropped {
                    drop(late);
                } else {
                    late.stop();
                    assert!(matches!(late.take(), Late::No));
                }
                assert_eq!(alive.load(Ordering::SeqCst), 0);
                assert!(release.send(Frame(alive.clone())).is_err(), "the thread has ended");
                alive.store(0, Ordering::SeqCst);
            }
        }
    }

    #[test]
    fn a_thread_that_ends_without_a_frame_lets_the_caller_acquire_again() {
        let late = LateFrame::<u8>::default();
        assert!(late.wait(|| panic!("the device was lost"), || {}));
        let began = Instant::now();
        while matches!(late.take(), Late::Awaited) {
            assert!(began.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(matches!(late.take(), Late::No));
    }
}
