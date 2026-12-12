//! Replay larger immutable media without retaining it all in memory.
//!
//! The files are anonymous, scoped to the admitted client, and gone on exit.
//! Only a fully consumed, validated range can mark blocks readable. The
//! registry never waits for disk. A missing block uses the normal Host path.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Instant;

use super::cache::Scope;
use super::{CHUNK, SLAB_CACHE_MAX_BYTES};
use clarp_net::{ApiClient, MediaRange};

// Reserve the advertised size before opening the file, even for a sparse seek.
const BUDGET: u64 = 256 << 20;
const SLOTS: usize = 8;

#[derive(Default)]
struct FileBlocks {
    handle: Option<File>,
    present: Vec<bool>,
}

struct Asset {
    scope: Scope,
    total: u64,
    etag: String,
    expires: Instant,
    blocks: Mutex<FileBlocks>,
}

impl Asset {
    fn valid(&self) -> bool {
        self.scope.is_live() && Instant::now() < self.expires
    }

    fn read(&self, start: u64, length: u64) -> Option<MediaRange> {
        if start >= self.total || length == 0 || length > CHUNK * 2 || !self.valid() {
            return None;
        }
        let end = start.checked_add(length)?.min(self.total);
        let first = (start / CHUNK) as usize;
        let last = ((end - 1) / CHUNK) as usize;
        let mut state = self.blocks.lock().ok()?;
        if !state.present.get(first..=last)?.iter().all(|v| *v) {
            return None;
        }
        let mut bytes = vec![0; (end - start) as usize];
        let file = state.handle.as_mut()?;
        if file
            .seek(SeekFrom::Start(start))
            .and_then(|_| file.read_exact(&mut bytes))
            .is_err()
        {
            state.present[first..=last].fill(false);
            return None;
        }
        Some(MediaRange {
            start,
            bytes,
            total: Some(self.total),
            cacheable: true,
            immutable: Some((self.etag.clone(), self.expires)),
        })
    }

    fn put(&self, index: u64, bytes: &[u8]) {
        let Some(start) = index.checked_mul(CHUNK) else {
            return;
        };
        if start >= self.total
            || bytes.len() as u64 != CHUNK.min(self.total - start)
            || !self.valid()
        {
            return;
        }
        let Ok(mut state) = self.blocks.lock() else {
            return;
        };
        if state.present.get(index as usize) == Some(&true) {
            return;
        }
        if state.handle.is_none() {
            let Ok(file) = tempfile::tempfile() else {
                return;
            };
            state.handle = Some(file);
            state
                .present
                .resize(self.total.div_ceil(CHUNK) as usize, false);
        }
        if let Some(file) = state.handle.as_mut()
            && file
                .seek(SeekFrom::Start(start))
                .and_then(|_| file.write_all(bytes))
                .is_ok()
        {
            state.present[index as usize] = true;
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
            blocks: Mutex::default(),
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
    // The normal forward miss should go straight to the Host. A worker
    // handoff for every never-written offset delays each cold prefetch.
    if let Ok(state) = asset.blocks.try_lock() {
        let first = (start / CHUNK) as usize;
        let last = (start.checked_add(length)?.min(asset.total).checked_sub(1)? / CHUNK) as usize;
        if !state.present.get(first..=last)?.iter().all(|v| *v) {
            return None;
        }
    }
    let item = Arc::clone(&asset);
    let result = tokio::task::spawn_blocking(move || item.read(start, length))
        .await
        .ok()??;
    registry()
        .find(scope)
        .filter(|current| Arc::ptr_eq(&asset, current))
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
    static WRITES: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(SLAB_CACHE_MAX_BYTES);
    let cost = head.capacity() + tail.as_ref().map_or(0, |v| v.capacity());
    let Ok(permit) = WRITES.try_acquire_many(cost as u32) else {
        return;
    };
    let Some(asset) = registry().admit(scope, total, &tag.0, tag.1) else {
        return;
    };
    // A replay from disk must not queue another write of its own bytes.
    if let Ok(state) = asset.blocks.try_lock()
        && state.present.get(first as usize) == Some(&true)
        && (tail.is_none() || state.present.get(first as usize + 1) == Some(&true))
    {
        return;
    }
    let _write = runtime.spawn_blocking(move || {
        let _permit = permit;
        asset.put(first, &head);
        if let Some(tail) = tail {
            asset.put(first + 1, &tail);
        }
    });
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
