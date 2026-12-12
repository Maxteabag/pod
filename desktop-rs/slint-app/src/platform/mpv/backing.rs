//! Replay larger immutable media without retaining it all in memory.
//!
//! The files are anonymous, scoped to the admitted client, and gone on exit.
//! Only a fully consumed, validated range can mark blocks readable. The
//! registry never waits for disk. A missing block uses the normal Host path.

use std::collections::VecDeque;
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Instant;

use super::cache::Scope;
use super::{CHUNK, SLAB_CACHE_MAX_BYTES};
use clarp_net::{ApiClient, MediaRange};

// Reserve the advertised size before opening the file, even for a sparse seek.
const BUDGET: u64 = 256 << 20;
const SLOTS: usize = 8;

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
    expires: Instant,
    // One writer per asset. Positional reads can run concurrently with it.
    file: OnceLock<File>,
    blocks: Mutex<FileBlocks>,
}

impl Asset {
    fn valid(&self) -> bool {
        self.scope.is_live() && Instant::now() < self.expires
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
            cacheable: true,
            immutable: Some((self.etag.clone(), self.expires)),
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
struct Registry(VecDeque<Arc<Asset>>);

impl Registry {
    fn find(&mut self, scope: &Scope) -> Option<Arc<Asset>> {
        let index = self.0.iter().position(|a| a.scope == *scope)?;
        let asset = self.0.remove(index)?;
        if !asset.valid() {
            return None;
        }
        self.0.push_front(Arc::clone(&asset));
        Some(asset)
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
                return Some(existing);
            }
            self.0.pop_front();
        }
        self.0.retain(|a| a.valid());
        let mut bytes = self.0.iter().map(|a| a.total).sum::<u64>();
        while self.0.len() >= SLOTS || bytes + total > BUDGET {
            bytes -= self.0.pop_back()?.total;
        }
        let asset = Arc::new(Asset {
            scope: scope.clone(),
            total,
            etag: etag.to_owned(),
            expires,
            file: OnceLock::new(),
            blocks: Mutex::new(FileBlocks {
                slots: (0..total.div_ceil(CHUNK)).map(|_| Block::Absent).collect(),
                writes: VecDeque::new(),
                running: false,
            }),
        });
        self.0.push_front(Arc::clone(&asset));
        Some(asset)
    }
}

fn registry() -> std::sync::MutexGuard<'static, Registry> {
    static KEPT: OnceLock<Mutex<Registry>> = OnceLock::new();
    KEPT.get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

pub(super) fn remove(scope: &Scope) {
    registry().0.retain(|entry| &entry.scope != scope);
}

pub(super) fn retire(client: &ApiClient) {
    registry().0.retain(|entry| !entry.scope.belongs_to(client));
}

pub(super) async fn read(scope: &Scope, start: u64, length: u64) -> Option<MediaRange> {
    let asset = registry().find(scope)?;
    if !asset.has(start, length) {
        return None;
    }
    let item = Arc::clone(&asset);
    let result = tokio::task::spawn_blocking(move || item.read(start, length))
        .await
        .ok()??;
    registry()
        .find(scope)
        .filter(|current| Arc::ptr_eq(&asset, current) && current.valid())
        .map(|_| result)
}

/// Post one bounded background write per consumed window. At most the RAM
/// budget can be awaiting storage, including data already evicted from RAM.
pub(super) fn store(
    runtime: &tokio::runtime::Handle,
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
    let Some(asset) = registry().admit(scope, total, &tag.0, tag.1) else {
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

    fn client() -> ApiClient {
        let client = ApiClient::new(tokio::runtime::Handle::current(), |_| {});
        client.set_endpoint("https://fixture.invalid".parse().unwrap(), "fixture");
        client
    }

    #[tokio::test]
    async fn writes_can_be_replayed_but_unrelated_misses_do_not_wait_for_storage() {
        let api = client();
        let scope = Scope::new(&api, "fixture", "/media/clip");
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
        let scope = Scope::new(&api, "fixture", "/media/clip");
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
                .find(&Scope::new(&client(), "fixture", "/media/clip"))
                .is_none()
        );
        api.set_endpoint("https://fixture.invalid".parse().unwrap(), "fixture");
        assert!(
            registry
                .find(&Scope::new(&api, "fixture", "/media/clip"))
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
        let a = Scope::new(&api, "fixture", "/media/one");
        let b = Scope::new(&api, "fixture", "/media/two");
        assert!(registry.admit(&a, BUDGET + 1, "v1", expires).is_none());
        assert!(registry.admit(&a, CHUNK, "v1", expires).is_none());
        assert!(registry.admit(&a, BUDGET, "v1", Instant::now()).is_none());
        registry.admit(&a, BUDGET, "v1", expires).unwrap();
        registry.admit(&b, BUDGET, "v1", expires).unwrap();
        assert!(registry.find(&a).is_none());
        assert!(registry.find(&b).is_some());
    }
}
