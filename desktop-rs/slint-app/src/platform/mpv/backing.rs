//! Replay larger immutable media without retaining it all in memory.
//!
//! The files are anonymous, scoped to the admitted client, and gone on exit.
//! Only a fully consumed, validated range can mark blocks readable. The
//! registry never waits for disk. A missing block uses the normal Host path.

use std::collections::VecDeque;
use std::fs::File;
#[cfg(unix)]
use std::os::unix::fs::FileExt;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Instant;

use super::cache::Scope;
use super::{CHUNK, SLAB_CACHE_MAX_BYTES};
use clarp_net::{MediaClient, MediaRange};
use tokio::runtime::Handle;

// Reserve the advertised size before opening the file, even for a sparse seek.
const BUDGET: u64 = 256 << 20;
const SLOTS: usize = 8;

#[cfg(unix)]
type CacheFile = File;
#[cfg(not(unix))]
type CacheFile = CursorFile;

// Platforms without FileExt's exact positional operations share a cursor.
// Lock only this asset for one block on a disk worker. Readers of queued
// blocks and all other files remain independent.
#[cfg(any(test, not(unix)))]
struct CursorFile(Mutex<File>);

#[cfg(any(test, not(unix)))]
impl CursorFile {
    fn read_exact_at(&self, bytes: &mut [u8], at: u64) -> std::io::Result<()> {
        use std::io::{Read, Seek, SeekFrom};
        let mut file = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        file.seek(SeekFrom::Start(at))?;
        file.read_exact(bytes)
    }

    fn write_all_at(&self, bytes: &[u8], at: u64) -> std::io::Result<()> {
        use std::io::{Seek, SeekFrom, Write};
        let mut file = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        file.seek(SeekFrom::Start(at))?;
        file.write_all(bytes)
    }
}

enum Block {
    Absent,
    // A validated response can be replayed while its write is pending.
    Writing(Arc<Vec<u8>>),
    Stored,
}

struct Write {
    index: usize,
    _permit: tokio::sync::SemaphorePermit<'static>,
}

struct FileBlocks {
    slots: Vec<Block>,
    writes: VecDeque<Write>,
    running: bool,
}

struct Asset {
    scope: Scope,
    total: u64,
    etag: String,
    expires: Mutex<Instant>,
    // One writer per asset. Positional reads can run concurrently on Unix.
    file: OnceLock<CacheFile>,
    blocks: Mutex<FileBlocks>,
}

impl Asset {
    fn deadline(&self) -> Instant {
        *self.expires.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn valid(&self) -> bool {
        self.scope.is_live() && Instant::now() < self.deadline()
    }

    fn range(&self, start: u64, length: u64) -> Option<(usize, usize, u64)> {
        if start >= self.total || length == 0 || length > CHUNK * 2 || !self.valid() {
            return None;
        }
        let end = start.checked_add(length)?.min(self.total);
        Some(((start / CHUNK) as usize, ((end - 1) / CHUNK) as usize, end))
    }

    fn has(&self, start: u64, length: u64) -> bool {
        let Some((first, last, _)) = self.range(start, length) else {
            return false;
        };
        let Ok(state) = self.blocks.lock() else {
            return false;
        };
        state.slots[first..=last]
            .iter()
            .all(|b| !matches!(b, Block::Absent))
    }

    fn read(&self, start: u64, length: u64) -> Option<MediaRange> {
        let (first, last, end) = self.range(start, length)?;
        let mut bytes = Vec::with_capacity((end - start) as usize);
        for index in first..=last {
            let base = index as u64 * CHUNK;
            let from = base.max(start);
            let to = (base + CHUNK).min(end);
            let pending = match &self.blocks.lock().ok()?.slots[index] {
                Block::Absent => return None,
                Block::Writing(chunk) => Some(chunk.clone()),
                Block::Stored => None,
            };
            if let Some(chunk) = pending {
                bytes.extend_from_slice(&chunk[(from - base) as usize..(to - base) as usize]);
            } else {
                let offset = bytes.len();
                bytes.resize(offset + (to - from) as usize, 0);
                if self
                    .file
                    .get()?
                    .read_exact_at(&mut bytes[offset..], from)
                    .is_err()
                {
                    self.blocks.lock().ok()?.slots[index] = Block::Absent;
                    return None;
                }
            }
        }
        Some(MediaRange {
            start,
            bytes,
            total: Some(self.total),
            content_type: None,
            validator: Some(self.etag.clone()),
            fresh_until: Some(self.deadline()),
            disk: true,
        })
    }

    fn enqueue(&self, index: usize, bytes: Arc<Vec<u8>>) -> bool {
        static WRITES: tokio::sync::Semaphore =
            tokio::sync::Semaphore::const_new(SLAB_CACHE_MAX_BYTES);
        let Some(start) = (index as u64).checked_mul(CHUNK) else {
            return false;
        };
        if start >= self.total
            || bytes.len() as u64 != CHUNK.min(self.total - start)
            || !self.valid()
        {
            return false;
        }
        let Ok(mut state) = self.blocks.lock() else {
            return false;
        };
        if !matches!(state.slots[index], Block::Absent) {
            return false;
        }
        let Ok(cost) = u32::try_from(bytes.capacity()) else {
            return false;
        };
        let Ok(permit) = WRITES.try_acquire_many(cost) else {
            return false;
        };
        state.slots[index] = Block::Writing(bytes);
        state.writes.push_back(Write {
            index,
            _permit: permit,
        });
        !std::mem::replace(&mut state.running, true)
    }

    /// Never hold the index lock across file creation, read or write. A cold
    /// prefetch can go straight to the Host even if storage is saturated.
    fn drain(&self) {
        loop {
            let (job, bytes) = {
                let mut state = self.blocks.lock().unwrap_or_else(PoisonError::into_inner);
                let Some(job) = state.writes.pop_front() else {
                    state.running = false;
                    return;
                };
                let Block::Writing(bytes) = &state.slots[job.index] else {
                    continue;
                };
                (job, bytes.clone())
            };
            if self.valid()
                && self.file.get().is_none()
                && let Ok(file) = tempfile::tempfile()
            {
                #[cfg(not(unix))]
                let file = CursorFile(Mutex::new(file));
                let _ = self.file.set(file);
            }
            let written = self.valid()
                && self.file.get().is_some_and(|file| {
                    file.write_all_at(&bytes, job.index as u64 * CHUNK).is_ok()
                });
            let mut state = self.blocks.lock().unwrap_or_else(PoisonError::into_inner);
            state.slots[job.index] = if written {
                Block::Stored
            } else {
                Block::Absent
            };
        }
    }

    #[cfg(test)]
    fn put(&self, index: usize, bytes: &[u8]) {
        if self.enqueue(index, Arc::new(bytes.to_vec())) {
            self.drain();
        }
    }
}

#[derive(Default)]
struct Registry {
    entries: VecDeque<Arc<Asset>>,
    retired: Vec<Arc<Asset>>,
}

impl Registry {
    fn find(&mut self, scope: &Scope) -> Option<Arc<Asset>> {
        let index = self.entries.iter().position(|a| a.scope == *scope)?;
        let asset = self.entries.remove(index)?;
        if !asset.valid() {
            self.retired.push(asset);
            return None;
        }
        self.entries.push_front(Arc::clone(&asset));
        Some(asset)
    }

    fn discard(&mut self, mut remove: impl FnMut(&Asset) -> bool) {
        for i in (0..self.entries.len()).rev() {
            if remove(&self.entries[i]) {
                self.retired
                    .push(self.entries.remove(i).expect("known entry"));
            }
        }
    }

    fn admit(
        &mut self,
        scope: &Scope,
        total: u64,
        etag: &str,
        expires: Instant,
    ) -> Option<Arc<Asset>> {
        if total <= SLAB_CACHE_MAX_BYTES as u64
            || total > BUDGET
            || !scope.is_live()
            || expires <= Instant::now()
        {
            return None;
        }
        if let Some(existing) = self.find(scope) {
            if existing.total == total && existing.etag == etag {
                let mut deadline = existing
                    .expires
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                *deadline = expires.min(*deadline);
                drop(deadline);
                return Some(existing);
            }
            self.retired.push(self.entries.pop_front()?);
        }
        self.discard(|entry| !entry.valid());
        let mut bytes = self.entries.iter().map(|a| a.total).sum::<u64>();
        while self.entries.len() >= SLOTS || bytes + total > BUDGET {
            let old = self.entries.pop_back()?;
            bytes -= old.total;
            self.retired.push(old);
        }
        let asset = Arc::new(Asset {
            scope: scope.clone(),
            total,
            etag: etag.to_owned(),
            expires: Mutex::new(expires),
            file: OnceLock::new(),
            blocks: Mutex::new(FileBlocks {
                slots: (0..total.div_ceil(CHUNK)).map(|_| Block::Absent).collect(),
                writes: VecDeque::new(),
                running: false,
            }),
        });
        self.entries.push_front(Arc::clone(&asset));
        Some(asset)
    }
}

/// An anonymous file releases its storage on the last close, which can
/// take longer than the next network request. Remove visibility under the
/// lock, but return that storage on a worker.
fn with_registry<T>(runtime: &Handle, act: impl FnOnce(&mut Registry) -> T) -> T {
    static KEPT: OnceLock<Mutex<Registry>> = OnceLock::new();
    let (answer, retired) = {
        let mut registry = KEPT
            .get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let answer = act(&mut registry);
        (answer, std::mem::take(&mut registry.retired))
    };
    if !retired.is_empty() {
        runtime.spawn_blocking(move || drop(retired));
    }
    answer
}

pub(super) fn remove(runtime: &Handle, scope: &Scope) {
    with_registry(runtime, |registry| {
        registry.discard(|entry| &entry.scope == scope)
    });
}

pub(super) fn retire(runtime: &Handle, client: &MediaClient) {
    with_registry(runtime, |registry| {
        registry.discard(|entry| entry.scope.belongs_to(client))
    });
}

pub(super) async fn read(scope: &Scope, start: u64, length: u64) -> Option<MediaRange> {
    let runtime = Handle::current();
    let asset = with_registry(&runtime, |registry| registry.find(scope))?;
    if !asset.has(start, length) {
        return None;
    }
    let item = Arc::clone(&asset);
    let mut result = tokio::task::spawn_blocking(move || item.read(start, length))
        .await
        .ok()??;
    with_registry(&runtime, |registry| registry.find(scope))
        .filter(|current| Arc::ptr_eq(&asset, current) && current.valid())
        .map(|current| {
            result.fresh_until = Some(current.deadline());
            result
        })
}

/// Post one bounded background write per consumed window. At most the RAM
/// budget can be awaiting storage, including data already evicted from RAM.
pub(super) fn store(
    runtime: &Handle,
    scope: &Scope,
    total: u64,
    tag: &(String, Instant),
    first: u64,
    head: Arc<Vec<u8>>,
    tail: Option<Arc<Vec<u8>>>,
) {
    if total <= SLAB_CACHE_MAX_BYTES as u64 || total > BUDGET {
        return;
    }
    let Some(asset) = with_registry(runtime, |registry| {
        registry.admit(scope, total, &tag.0, tag.1)
    }) else {
        return;
    };
    let mut start = asset.enqueue(first as usize, head);
    if let Some(tail) = tail {
        start |= asset.enqueue(first as usize + 1, tail);
    }
    if start {
        runtime.spawn_blocking(move || asset.drain());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn cursor_backing_reads_the_exact_offset_across_concurrent_writes_and_rewinds() {
        let file = CursorFile(Mutex::new(tempfile::tempfile().unwrap()));
        std::thread::scope(|scope| {
            for index in 0_u8..4 {
                let file = &file;
                scope.spawn(move || {
                    let offset = u64::from(index) * 1024;
                    file.write_all_at(&[index; 1024], offset).unwrap();
                    for start in [911, 7, 128, 0] {
                        let mut bytes = [0; 100];
                        file.read_exact_at(&mut bytes, offset + start).unwrap();
                        assert_eq!(bytes, [index; 100]);
                    }
                });
            }
        });
        assert!(file.read_exact_at(&mut [0; 2], 4095).is_err());
    }

    fn client() -> clarp_net::ApiClient {
        let client = clarp_net::ApiClient::new(tokio::runtime::Handle::current(), |_| {});
        client.set_endpoint("https://fixture.invalid".parse().unwrap(), "fixture");
        client
    }

    #[tokio::test]
    async fn a_shorter_lifetime_applies_to_every_range_in_the_same_file() {
        let api = client();
        let scope = Scope::new(&api.clone().into(), "fixture", "/media/clip");
        let mut registry = Registry::default();
        let long = Instant::now() + Duration::from_secs(60);
        let short = long - Duration::from_secs(30);
        let entry = registry.admit(&scope, BUDGET, "a", long).unwrap();
        entry.put(0, &vec![3; CHUNK as usize]);
        registry.admit(&scope, BUDGET, "a", short).unwrap();
        registry.admit(&scope, BUDGET, "a", long).unwrap();
        assert_eq!(entry.read(0, 8).unwrap().fresh_until, Some(short));
        *entry.expires.lock().unwrap() = Instant::now();
        assert!(registry.find(&scope).is_none());
    }

    #[tokio::test]
    async fn retired_files_are_invisible_before_their_last_reference_is_released() {
        let api = client();
        let scope = Scope::new(&api.clone().into(), "fixture", "/media/old");
        let mut registry = Registry::default();
        let expires = Instant::now() + Duration::from_secs(30);
        let held = registry.admit(&scope, BUDGET, "v1", expires).unwrap();
        held.put(0, &vec![5; CHUNK as usize]);
        registry.discard(|entry| entry.scope.belongs_to(&api.clone().into()));
        assert!(registry.find(&scope).is_none());
        assert!(Arc::ptr_eq(&held, &registry.retired[0]));
        let next = registry.admit(&scope, BUDGET, "v2", expires).unwrap();
        assert!(next.read(0, 6).is_none());
        assert!(
            registry
                .find(&scope)
                .is_some_and(|entry| Arc::ptr_eq(&entry, &next))
        );
    }

    #[tokio::test]
    async fn writes_can_be_replayed_but_unrelated_misses_do_not_wait_for_storage() {
        let api = client();
        let scope = Scope::new(&api.clone().into(), "fixture", "/media/clip");
        let mut registry = Registry::default();
        let expires = Instant::now() + Duration::from_secs(30);
        let total = CHUNK * 40 + 71;
        let entry = registry.admit(&scope, total, "v1", expires).unwrap();
        assert!(entry.enqueue(39, Arc::new(vec![17; CHUNK as usize])));
        assert!(!entry.enqueue(40, Arc::new(vec![4; 71])));
        assert!(!entry.enqueue(39, Arc::new(vec![5; CHUNK as usize])));
        assert!(!entry.has(0, CHUNK * 2));
        assert!(!entry.has(38 * CHUNK, CHUNK * 2));
        let start = 40 * CHUNK - 3;
        assert!(entry.has(start, 80));
        assert!(entry.file.get().is_none());
        let prior = entry.read(start, 80).unwrap();
        entry.drain();
        let after = entry.read(start, 80).unwrap();
        assert_eq!(prior.bytes, after.bytes);
        assert_eq!(prior.bytes, [&[17u8; 3][..], &[4; 71][..]].concat());
        assert!(!entry.has(total, CHUNK));
        assert!(!entry.has(u64::MAX, u64::MAX));
    }

    #[tokio::test]
    async fn partial_fills_and_replaced_clients_cannot_supply_a_replay() {
        let api = client();
        let scope = Scope::new(&api.clone().into(), "fixture", "/media/clip");
        let mut registry = Registry::default();
        let expires = Instant::now() + Duration::from_secs(30);
        let total = CHUNK * 40 + 71;
        let entry = registry.admit(&scope, total, "v1", expires).unwrap();
        entry.put(39, &vec![17; CHUNK as usize]);
        let start = 40 * CHUNK - 3;
        assert!(entry.read(start, 80).is_none());
        entry.put(40, &[4; 70]);
        assert!(entry.read(start, 80).is_none());
        entry.put(40, &[4; 71]);
        let part = entry.read(start, 80).unwrap();
        assert_eq!(part.total, Some(total));
        assert_eq!(part.bytes, [&[17u8; 3][..], &[4; 71][..]].concat());
        assert!(entry.read(0, 16).is_none());
        let second = registry.admit(&scope, total, "v2", expires).unwrap();
        assert!(second.read(start, 80).is_none());
        assert!(
            registry
                .find(&Scope::new(&client().into(), "fixture", "/media/clip"))
                .is_none()
        );
        api.set_endpoint("https://fixture.invalid".parse().unwrap(), "fixture");
        assert!(
            registry
                .find(&Scope::new(&api.clone().into(), "fixture", "/media/clip"))
                .is_none()
        );
        drop(api);
        assert!(registry.find(&scope).is_none());
    }

    #[tokio::test]
    async fn sparse_files_reserve_their_total_length_and_expired_media_is_skipped() {
        let api = client();
        let expires = Instant::now() + Duration::from_secs(30);
        let mut registry = Registry::default();
        let a = Scope::new(&api.clone().into(), "fixture", "/media/one");
        let b = Scope::new(&api.clone().into(), "fixture", "/media/two");
        assert!(registry.admit(&a, BUDGET + 1, "v1", expires).is_none());
        assert!(registry.admit(&a, CHUNK, "v1", expires).is_none());
        assert!(registry.admit(&a, BUDGET, "v1", Instant::now()).is_none());
        registry.admit(&a, BUDGET, "v1", expires).unwrap();
        registry.admit(&b, BUDGET, "v1", expires).unwrap();
        assert!(registry.find(&a).is_none());
        assert!(registry.find(&b).is_some());
    }
}
