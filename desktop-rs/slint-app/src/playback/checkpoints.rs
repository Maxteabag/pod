//! The window owns live resume positions. One writer serializes complete
//! snapshots in order, with only the newest waiting snapshot retained.

use std::cell::RefCell;
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread::{self, JoinHandle};

use clarp_core::video_checkpoint::VideoCheckpointStore;

struct Writer {
    latest: Arc<Mutex<Option<Arc<VideoCheckpointStore>>>>,
    signal: Option<mpsc::SyncSender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Writer {
    fn start() -> Option<Self> {
        let (tx, rx) = mpsc::sync_channel(1);
        let latest = Arc::new(Mutex::new(None::<Arc<VideoCheckpointStore>>));
        let slot = Arc::clone(&latest);
        let thread = thread::Builder::new()
            .name("video-checkpoints".into())
            .spawn(move || {
                while rx.recv().is_ok() {
                    let next = slot.lock().unwrap_or_else(PoisonError::into_inner).take();
                    if let Some(snapshot) = next {
                        snapshot.persist();
                    }
                }
            })
            .ok()?;
        Some(Self {
            latest,
            signal: Some(tx),
            thread: Some(thread),
        })
    }

    fn submit(&self, snapshot: &Arc<VideoCheckpointStore>) -> bool {
        let Some(signal) = self.signal.as_ref() else {
            return false;
        };
        *self.latest.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(snapshot));
        match signal.try_send(()) {
            Ok(()) | Err(mpsc::TrySendError::Full(())) => true,
            Err(mpsc::TrySendError::Disconnected(())) => false,
        }
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        // A normal application exit drains the last accepted write. Closing
        // an individual player never has to wait for storage.
        self.signal.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub(super) struct Checkpoints {
    store: Arc<VideoCheckpointStore>,
    dirty: bool,
    writer: Option<Writer>,
}

impl Checkpoints {
    fn new(store: VideoCheckpointStore) -> Self {
        Self {
            store: Arc::new(store),
            dirty: false,
            writer: None,
        }
    }

    pub(super) fn resume_position(&self, key: &str) -> Option<f64> {
        self.store.resume_position(key)
    }

    pub(super) fn record(&mut self, key: &str, position: f64, duration: f64, now: i64) -> bool {
        self.dirty |= Arc::make_mut(&mut self.store).record(key, position, duration, now);
        self.dirty
    }

    pub(super) fn record_seek(&mut self, key: &str, position: f64, duration: f64, now: i64) -> bool {
        self.dirty |= Arc::make_mut(&mut self.store).record_seek(key, position, duration, now);
        self.dirty
    }

    pub(super) fn clear(&mut self, key: &str) -> bool {
        self.dirty |= Arc::make_mut(&mut self.store).clear(key);
        self.dirty
    }

    pub(super) fn persist(&mut self) {
        if !self.dirty || self.store.path().is_none() {
            return;
        }
        if self.writer.is_none() {
            self.writer = Writer::start();
        }
        if !self
            .writer
            .as_ref()
            .is_some_and(|worker| worker.submit(&self.store))
        {
            self.writer = None;
            self.store.persist();
        }
        self.dirty = false;
    }
}

thread_local! {
    static CHECKPOINTS: RefCell<Option<Checkpoints>> = const { RefCell::new(None) };
}

pub(super) fn load() -> VideoCheckpointStore {
    VideoCheckpointStore::default_path().map_or_else(
        VideoCheckpointStore::in_memory,
        VideoCheckpointStore::load_or_create,
    )
}

/// A late background read must never displace edits made since it began.
pub(super) fn prime(store: VideoCheckpointStore) {
    CHECKPOINTS.with(|slot| {
        slot.borrow_mut()
            .get_or_insert_with(|| Checkpoints::new(store));
    });
}

pub(super) fn with_checkpoints<R>(act: impl FnOnce(&mut Checkpoints) -> R) -> R {
    CHECKPOINTS.with(|slot| {
        act(slot
            .borrow_mut()
            .get_or_insert_with(|| Checkpoints::new(load())))
    })
}

/// The application exits through process::exit, which skips TLS destructors.
pub(super) fn drain() {
    let state = CHECKPOINTS.with(|slot| slot.borrow_mut().take());
    if let Some(mut state) = state {
        state.persist();
        drop(state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_preload_does_not_overwrite_a_newer_checkpoint_and_shutdown_drains_it() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("video.json");
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let old = VideoCheckpointStore::load_or_create(path.clone());
                prime(old.clone());
                with_checkpoints(|store| {
                    store.record("v", 42.0, 240.0, 3);
                });
                prime(old);
                drain();
            });
        });
        let saved = VideoCheckpointStore::load_or_create(path);
        assert_eq!(saved.resume_position("v"), Some(42.0));
    }

    #[test]
    fn a_newer_pause_and_clear_win_over_queued_positions() {
        let dir = std::env::temp_dir().join(format!("video-save-{}", uuid::Uuid::new_v4()));
        let path = dir.join("resume.json");
        {
            let mut state = Checkpoints::new(VideoCheckpointStore::load_or_create(path.clone()));
            for i in 2..128 {
                state.record("a", i as f64, 200.0, i);
                state.record("b", i as f64, 200.0, i);
                state.persist();
            }
            assert_eq!(state.resume_position("a"), Some(127.0));
            state.clear("a");
            state.persist();
            state.record("b", 43.0, 200.0, 129);
            // Closing on the last observed position must still flush a
            // changed in-memory sample that never crossed the 3 s interval.
            assert!(state.record("b", 43.0, 200.0, 130));
            state.persist();
        }
        let restored = VideoCheckpointStore::load_or_create(path);
        assert_eq!(restored.resume_position("a"), None);
        assert_eq!(restored.resume_position("b"), Some(43.0));
        std::fs::remove_dir_all(dir).expect("test folder");
    }
}
