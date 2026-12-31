//! How a room is left. The library blocks the thread on which it does that, and now and then it does
//! not come back from it, in version 0.15.0. The runtime is no help then. A thread of it that hangs
//! may be the one that looks at the time for all others, and no program ends before it does.
use livekit::Room;
use std::sync::mpsc;
use std::time::Duration;
use std::{process, thread};
use tokio::runtime::Handle;
use tokio::sync::{oneshot, Notify};

/// How long anybody waits for it.
const PATIENCE: Duration = Duration::from_secs(3);

/// The library has the same threads for all rooms of a program.
static HANGS: Notify = Notify::const_new();

/// Leaves this room, and lets go of what came from it. `false`: the library did not come back from
/// that, and nobody knows what of it still works.
pub async fn leave(room: Room, rest: impl Send + 'static) -> bool {
    let runtime = Handle::current();
    let leaving = move || {
        let _ = runtime.block_on(room.close());
        drop((rest, room));
    };
    let has_left = apart(leaving, PATIENCE).await;
    if !has_left {
        HANGS.notify_one();
    }
    has_left
}

/// Waits until a room could not be left.
pub async fn library_hangs() {
    HANGS.notified().await;
}

/// Ends the program after this time, whatever hangs in it.
pub fn end_after(limit: Duration, code: i32) {
    thread::spawn(move || {
        thread::sleep(limit);
        process::exit(code);
    });
}

/// Does this on a thread that is none of the runtime. `false`: it takes longer than this, and nobody
/// waits for it.
async fn apart(work: impl FnOnce() + Send + 'static, limit: Duration) -> bool {
    let (done, is_done) = mpsc::channel();
    let (tell, told) = oneshot::channel();
    thread::spawn(move || {
        work();
        let _ = done.send(());
    });
    thread::spawn(move || tell.send(is_done.recv_timeout(limit).is_ok()));
    told.await.unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;
    use tokio::runtime::Builder;

    #[test]
    fn nobody_waits_for_a_library_that_does_not_come_back() {
        let mut runtime = Builder::new_multi_thread();
        let runtime = runtime.worker_threads(1).enable_all().build();
        let runtime = runtime.expect("there is a runtime");
        let begun = Instant::now();
        let hangs = || thread::sleep(Duration::from_secs(20));
        // Its only thread hangs as well, as when it lets go of a sound that comes from the library.
        runtime.spawn(async move { hangs() });
        assert!(!runtime.block_on(apart(hangs, Duration::from_millis(100))));
        assert!(runtime.block_on(apart(|| {}, Duration::from_secs(10))));
        assert!(begun.elapsed() < Duration::from_secs(10));
        runtime.shutdown_background();
    }
}
