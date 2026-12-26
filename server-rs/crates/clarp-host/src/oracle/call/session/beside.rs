//! What a call asks of the store or an agent at every tick, beside the talk: either can stand
//! still for many seconds on a slow disk, and the call's one task, which carries the sound both
//! ways and hears the phone hang up, must not stand still with it.

use std::future::Future;
use std::time::Duration;

use tokio::task::JoinHandle;

/// How long a tick waits for its answer. An answer comes at once but where something is slow.
const WAITS: Duration = Duration::from_millis(250);

/// One question at a time, asked on a task of its own.
pub(super) struct Beside<T> {
    asked: Option<JoinHandle<T>>,
    /// How many ticks the question that is out was looked at without an answer.
    looks: u8,
    /// The last answer was slow: the next question is not waited for, only looked at.
    slow: bool,
}

impl<T> Default for Beside<T> {
    fn default() -> Self {
        Self {
            asked: None,
            looks: 0,
            slow: false,
        }
    }
}

impl<T: Send + 'static> Beside<T> {
    /// Whether no question is out: the next answer is to one that is asked then.
    pub(super) fn is_idle(&self) -> bool {
        self.asked.is_none()
    }

    /// The answer to the question that is out, or to `ask` where none is. `None`: it has not
    /// come yet, and a later tick looks again.
    pub(super) async fn answer<F>(&mut self, ask: impl FnOnce() -> F) -> Option<T>
    where
        F: Future<Output = T> + Send + 'static,
    {
        let waits = self.asked.is_none() && !self.slow;
        let mut asked = self.asked.take().unwrap_or_else(|| tokio::spawn(ask()));
        let answer = if waits {
            tokio::time::timeout(WAITS, &mut asked).await.ok()
        } else if asked.is_finished() {
            Some((&mut asked).await)
        } else {
            None
        };
        let Some(answer) = answer else {
            // One that was waited for in vain is slow already.
            self.looks = self.looks.saturating_add(if waits { 2 } else { 1 });
            self.asked = Some(asked);
            return None;
        };
        self.slow = self.looks > 1;
        self.looks = 0;
        answer.ok()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use tokio::sync::oneshot;
    use tokio::time::Instant;

    #[tokio::test]
    async fn a_slow_answer_is_waited_for_once_and_taken_when_it_comes() {
        let mut beside = Beside::default();
        assert_eq!(beside.answer(|| async { 1 }).await, Some(1), "at once");

        let (release, held) = oneshot::channel::<()>();
        let slow = beside.answer(|| async move {
            held.await.unwrap();
            2
        });
        assert_eq!(slow.await, None);
        assert!(!beside.is_idle());
        // Later ticks only look, and ask nothing new.
        let began = Instant::now();
        for _ in 0..20 {
            assert_eq!(beside.answer(|| async { 3 }).await, None);
        }
        assert!(began.elapsed() < WAITS, "none of them waited");
        release.send(()).unwrap();
        let answer = loop {
            tokio::task::yield_now().await;
            if let Some(answer) = beside.answer(|| async { 3 }).await {
                break answer;
            }
        };
        assert_eq!(answer, 2, "the answer to what was asked");

        // The next is not waited for. Once one was there at the next tick, they are again.
        assert_eq!(beside.answer(|| async { 4 }).await, None);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(beside.answer(|| async { 5 }).await, Some(4));
        assert_eq!(beside.answer(|| async { 6 }).await, Some(6));
    }
}
