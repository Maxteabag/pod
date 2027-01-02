//! What the person wants in a call. They can say so before they are in it, and
//! while something for it takes its time: whoever mutes themselves is heard by
//! nobody from then on.

use std::pin::pin;

use tokio::sync::mpsc::UnboundedReceiver;

use crate::Ask;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Wishes {
    pub muted: bool,
    /// Whether they hear anything.
    pub speaker: bool,
    pub camera: bool,
}

impl Wishes {
    /// False once they want to leave, or when nobody asks any more.
    fn take(&mut self, ask: Option<Ask>) -> bool {
        match ask {
            Some(Ask::Mute(on)) => self.muted = on,
            Some(Ask::Speaker(on)) => self.speaker = on,
            Some(Ask::Camera(on)) => self.camera = on,
            // That is what is being done.
            Some(Ask::Join { .. }) => {}
            Some(Ask::Leave) | None => return false,
        }
        true
    }

    /// Waits for `work`, and takes in what they want meanwhile. `heard` does
    /// it at once, and what they said before comes first. None when they
    /// leave.
    pub async fn during<T>(&mut self, asks: &mut UnboundedReceiver<Ask>, work: impl Future<Output = T>, heard: impl Fn(Self)) -> Option<T> {
        let mut work = pin!(work);
        loop {
            tokio::select! {
                biased;
                ask = asks.recv() => {
                    if !self.take(ask) {
                        return None;
                    }
                    heard(*self);
                }
                done = &mut work => return Some(done),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::future::{pending, ready};

    use tokio::sync::mpsc::unbounded_channel;
    use tokio::sync::oneshot;

    use super::*;

    /// What came of `work`, and what they want then. They began unmuted and
    /// without the camera.
    fn during<T>(asks: &mut UnboundedReceiver<Ask>, work: impl Future<Output = T>, heard: impl Fn(Wishes)) -> (Option<T>, Wishes) {
        let mut wishes = Wishes { muted: false, speaker: true, camera: false };
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        (runtime.block_on(wishes.during(asks, work, heard)), wishes)
    }

    #[test]
    fn what_was_said_before_comes_before_what_is_done() {
        let (say, mut asks) = unbounded_channel();
        for ask in [Ask::Camera(true), Ask::Mute(true)] {
            say.send(ask).unwrap();
        }
        let wishes = Wishes { muted: true, speaker: true, camera: true };
        assert_eq!(during(&mut asks, ready(7), |_| {}), (Some(7), wishes));
    }

    /// The microphone is on its way to the others, which can take a while.
    #[test]
    fn whoever_mutes_themselves_does_not_wait_for_it() {
        let (say, mut asks) = unbounded_channel();
        let (finish, work) = oneshot::channel();
        // It is done only after they were heard.
        let (finish, heard) = (RefCell::new(Some(finish)), RefCell::new(Vec::new()));
        say.send(Ask::Mute(true)).unwrap();
        let (done, _) = during(&mut asks, work, |now| {
            heard.borrow_mut().push(now.muted);
            let _ = finish.take().map(|finish| finish.send(()));
        });
        assert_eq!((done, heard.into_inner()), (Some(Ok(())), vec![true]));
    }

    #[test]
    fn whoever_leaves_waits_for_nothing() {
        let (say, mut asks) = unbounded_channel();
        say.send(Ask::Leave).unwrap();
        assert!(during(&mut asks, pending::<()>(), |_| {}).0.is_none());
        // The app is gone.
        drop(say);
        assert!(during(&mut asks, pending::<()>(), |_| {}).0.is_none());
    }
}
