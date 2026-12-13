use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};

use axum::body::Bytes;
use clarp_ports::blobs::Blobs;

use super::{
    HEAD_SLAB_BYTES, META_CACHE_MAX_ENTRIES, SLAB_CACHE_MAX_BYTES, SLAB_CACHE_MAX_ENTRIES,
    TAIL_SLAB_BYTES,
};
use crate::hub::Hub;

/// Monotonic counter incremented on every gallery deletion so cached asset metadata immediately
/// falls back to the gallery writer and returns exact `410 Gone` responses.
pub(super) static MEDIA_DELETE_EPOCH: AtomicU64 = AtomicU64::new(0);

static MEDIA_READ_CACHE: OnceLock<Mutex<MediaReadCache>> = OnceLock::new();

// A pressure test must not evict concurrent tests' streams.
#[cfg(test)]
tokio::task_local! {
    pub(super) static TEST_CACHE: &'static Mutex<MediaReadCache>;
}

pub(super) fn media_cache() -> &'static Mutex<MediaReadCache> {
    #[cfg(test)]
    if let Ok(cache) = TEST_CACHE.try_with(|cache| *cache) {
        return cache;
    }
    MEDIA_READ_CACHE.get_or_init(|| Mutex::new(MediaReadCache::default()))
}

pub(super) fn app_scope(hub: &Arc<Hub>) -> usize {
    Arc::as_ptr(hub).addr()
}

/// Invalidates cached metadata for a deleted asset and advances the deletion epoch so any
/// subsequent `GET`/`HEAD` returns `410 Gone` immediately.
pub(crate) fn on_media_deleted(asset_id: &str) {
    MEDIA_DELETE_EPOCH.fetch_add(1, Ordering::Release);
    let mut cache = media_cache().lock().unwrap_or_else(PoisonError::into_inner);
    cache.evict_asset_id(asset_id);
}

#[derive(Clone)]
pub(super) struct CachedAssetMeta {
    pub(super) hub: Weak<Hub>,
    pub(super) blob: String,
    pub(super) response: Arc<super::serve::AssetHeaders>,
    pub(super) total: u64,
    pub(super) blobs: Arc<dyn Blobs>,
    pub(super) tombstones: crate::gallery::Tombstones,
    pub(super) generation: u64,
    pub(super) delete_epoch: u64,
    pub(super) disk_path: Option<PathBuf>,
    pub(super) last_used: u64,
}

impl CachedAssetMeta {
    pub(super) fn from_target(
        hub: &Arc<Hub>,
        target: crate::gallery::StreamTarget,
        delete_epoch: u64,
        disk_path: Option<PathBuf>,
    ) -> Self {
        Self {
            hub: Arc::downgrade(hub),
            blob: target.blob,
            response: super::serve::AssetHeaders::new(
                &target.image.asset.mime_type,
                target.image.asset.sha256,
                target.total,
            ),
            total: target.total,
            blobs: target.blobs,
            tombstones: target.tombstones,
            generation: target.generation,
            delete_epoch,
            disk_path,
            last_used: 0,
        }
    }
}

pub(super) enum CachedRange {
    Slab(Bytes),
    Window(VecDeque<Bytes>),
}

struct CachedSlabs {
    hub: Weak<Hub>,
    total: u64,
    head: Option<Bytes>,
    tail_offset: u64,
    tail: Option<Bytes>,
    recent: super::seek::Recent,
    last_used: u64,
}

impl CachedSlabs {
    fn start_bytes(&self) -> usize {
        self.head.as_ref().map_or(0, Bytes::len) + self.tail.as_ref().map_or(0, Bytes::len)
    }

    fn bytes_len(&self) -> usize {
        self.start_bytes() + self.recent.bytes()
    }

    fn slice(&self, first: u64, length: u64) -> Option<Bytes> {
        if length == 0 {
            return Some(Bytes::new());
        }
        let end = first.checked_add(length)?;
        if let Some(head) = &self.head
            && end <= head.len() as u64
        {
            let start = usize::try_from(first).ok()?;
            let stop = usize::try_from(end).ok()?;
            return Some(head.slice(start..stop));
        }
        if let Some(tail) = &self.tail {
            let tail_end = self.tail_offset.checked_add(tail.len() as u64)?;
            if first >= self.tail_offset && end <= tail_end {
                let start = usize::try_from(first - self.tail_offset).ok()?;
                let stop = usize::try_from(end - self.tail_offset).ok()?;
                return Some(tail.slice(start..stop));
            }
        }
        None
    }
}

#[derive(Default)]
pub(super) struct MediaReadCache {
    tick: u64,
    meta: HashMap<(usize, String), CachedAssetMeta>,
    imports: HashMap<(usize, String), usize>,
    pub(super) import_epoch: u64,
    slabs: HashMap<(usize, String), CachedSlabs>,
    pub(super) slab_bytes: usize,
}

/// An owned import can replace a named-only record without changing the blob.
/// Invalidate before enqueueing. After cancellation or timeout the same gallery
/// writer still orders a subsequent lookup behind any write already in progress.
pub(super) struct OwnedImport {
    cache: &'static Mutex<MediaReadCache>,
    key: (usize, String),
}

impl OwnedImport {
    pub(super) fn begin(hub: &Arc<Hub>, id: &str) -> Self {
        let cache = media_cache();
        let key = (app_scope(hub), id.to_owned());
        let mut state = cache.lock().unwrap_or_else(PoisonError::into_inner);
        state.meta.remove(&key);
        *state.imports.entry(key.clone()).or_default() += 1;
        Self { cache, key }
    }
}

impl Drop for OwnedImport {
    fn drop(&mut self) {
        let mut state = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = state.imports.get_mut(&self.key) {
            *count -= 1;
            if *count == 0 {
                state.imports.remove(&self.key);
                state.import_epoch = state.import_epoch.wrapping_add(1);
            }
        }
    }
}

pub(super) struct HeadTailSlabs {
    pub(super) total: u64,
    pub(super) head: Option<Bytes>,
    pub(super) tail_offset: u64,
    pub(super) tail: Option<Bytes>,
}

impl MediaReadCache {
    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.wrapping_add(1);
        self.tick
    }

    pub(super) fn get_meta(&mut self, hub: &Arc<Hub>, asset_id: &str) -> Option<CachedAssetMeta> {
        self.get_meta_at_epoch(hub, asset_id, MEDIA_DELETE_EPOCH.load(Ordering::Acquire))
    }

    pub(super) fn get_meta_at_epoch(
        &mut self,
        hub: &Arc<Hub>,
        asset_id: &str,
        current_epoch: u64,
    ) -> Option<CachedAssetMeta> {
        let key = (app_scope(hub), asset_id.to_owned());
        let valid = self.meta.get(&key).is_some_and(|entry| {
            entry.hub.strong_count() > 0
                && entry.hub.as_ptr() == Arc::as_ptr(hub)
                && entry.delete_epoch == current_epoch
                && !entry.tombstones.is_removed(asset_id, entry.generation)
        });
        if !valid {
            self.meta.remove(&key);
            return None;
        }
        let tick = self.next_tick();
        let entry = self.meta.get_mut(&key)?;
        entry.last_used = tick;
        Some(entry.clone())
    }

    // Only named-only rows can change on import. Fence delayed replies without
    // flushing other IDs or checking the import epoch on metadata hits.
    pub(super) fn cache_resolved(
        &mut self,
        hub: &Arc<Hub>,
        id: &str,
        meta: &CachedAssetMeta,
        named_only: bool,
        import_epoch: u64,
    ) {
        let key = (app_scope(hub), id.to_owned());
        if named_only && (self.import_epoch != import_epoch || self.imports.contains_key(&key)) {
            return;
        }
        self.put_meta(hub, key.1, meta.clone());
    }

    pub(super) fn put_meta(
        &mut self,
        hub: &Arc<Hub>,
        asset_id: String,
        mut entry: CachedAssetMeta,
    ) {
        entry.last_used = self.next_tick();
        self.meta.insert((app_scope(hub), asset_id), entry);
        if self.meta.len() > META_CACHE_MAX_ENTRIES {
            self.meta.retain(|_, v| v.hub.strong_count() > 0);
        }
        while self.meta.len() > META_CACHE_MAX_ENTRIES {
            let Some(oldest) = self
                .meta
                .iter()
                .min_by_key(|(_, v)| v.last_used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            self.meta.remove(&oldest);
        }
    }

    pub(super) fn evict_meta(&mut self, hub: &Arc<Hub>, asset_id: &str) {
        self.meta.remove(&(app_scope(hub), asset_id.to_owned()));
    }

    pub(super) fn evict_asset_id(&mut self, asset_id: &str) {
        self.meta.retain(|(_, id), _| id != asset_id);
    }

    pub(super) fn get_range(
        &mut self,
        hub: &Arc<Hub>,
        blob: &str,
        total: u64,
        first: u64,
        length: u64,
        can_seek: impl FnOnce() -> bool,
    ) -> Option<CachedRange> {
        let tick = self.next_tick();
        let entry = self.slabs.get_mut(&(app_scope(hub), blob.to_owned()))?;
        // The weak reference keeps the address reserved for this Hub.
        if entry.hub.as_ptr() != Arc::as_ptr(hub) || entry.total != total {
            return None;
        }
        let hit = if let Some(bytes) = entry.slice(first, length) {
            CachedRange::Slab(bytes)
        } else if can_seek() {
            CachedRange::Window(entry.recent.read(first, length)?)
        } else {
            return None;
        };
        entry.last_used = tick;
        Some(hit)
    }

    pub(super) fn get_head_tail(&self, hub: &Arc<Hub>, blob: &str) -> Option<HeadTailSlabs> {
        let key = (app_scope(hub), blob.to_owned());
        let entry = self.slabs.get(&key)?;
        if entry.hub.strong_count() == 0 || entry.hub.as_ptr() != Arc::as_ptr(hub) {
            return None;
        }
        Some(HeadTailSlabs {
            total: entry.total,
            head: entry.head.clone(),
            tail_offset: entry.tail_offset,
            tail: entry.tail.clone(),
        })
    }

    pub(super) fn put_slabs(
        &mut self,
        hub: &Arc<Hub>,
        blob: String,
        total: u64,
        head: Option<Bytes>,
        tail: Option<(u64, Bytes)>,
    ) {
        if head.is_none() && tail.is_none() {
            return;
        }
        self.update_slabs(hub, blob, total, |entry| {
            if let Some(head_bytes) = head
                && head_bytes.len() <= HEAD_SLAB_BYTES
                && entry
                    .head
                    .as_ref()
                    .is_none_or(|old| old.len() < head_bytes.len())
            {
                entry.head = Some(head_bytes);
            }
            if let Some((tail_offset, tail_bytes)) = tail
                && tail_bytes.len() <= TAIL_SLAB_BYTES
                && entry
                    .tail
                    .as_ref()
                    .is_none_or(|old| old.len() < tail_bytes.len())
            {
                entry.tail_offset = tail_offset;
                entry.tail = Some(tail_bytes);
            }
        });
    }

    pub(super) fn put_window(
        &mut self,
        hub: &Arc<Hub>,
        blob: String,
        total: u64,
        window: super::seek::Window,
    ) {
        // If even dropping every seek cannot make room, keep the useful
        // smaller windows and avoid changing the recency of any start.
        if self.slab_bytes + window.bytes() > SLAB_CACHE_MAX_BYTES {
            let starts: usize = self
                .slabs
                .values()
                .filter(|v| v.hub.strong_count() > 0)
                .map(CachedSlabs::start_bytes)
                .sum();
            if starts + window.bytes() > SLAB_CACHE_MAX_BYTES {
                return;
            }
        }
        self.update_slabs(hub, blob, total, |entry| entry.recent.insert(window));
    }

    fn update_slabs(
        &mut self,
        hub: &Arc<Hub>,
        blob: String,
        total: u64,
        update: impl FnOnce(&mut CachedSlabs),
    ) {
        let key = (app_scope(hub), blob);
        let tick = self.next_tick();
        let old = self.slabs.remove(&key);
        if let Some(prev) = &old {
            self.slab_bytes = self.slab_bytes.saturating_sub(prev.bytes_len());
        }
        let mut entry = old
            .filter(|prev| prev.hub.as_ptr() == Arc::as_ptr(hub) && prev.total == total)
            .unwrap_or_else(|| CachedSlabs {
                hub: Arc::downgrade(hub),
                total,
                head: None,
                tail_offset: 0,
                tail: None,
                recent: super::seek::Recent::default(),
                last_used: tick,
            });
        update(&mut entry);
        let added = entry.bytes_len();
        if added == 0 || added > SLAB_CACHE_MAX_BYTES {
            return;
        }
        entry.last_used = tick;
        self.slab_bytes = self.slab_bytes.saturating_add(added);
        self.slabs.insert(key, entry);
        self.evict_slabs_if_needed();
    }

    fn evict_slabs_if_needed(&mut self) {
        if self.slab_bytes <= SLAB_CACHE_MAX_BYTES && self.slabs.len() <= SLAB_CACHE_MAX_ENTRIES {
            return;
        }
        self.slabs.retain(|_, entry| {
            if entry.hub.strong_count() == 0 {
                self.slab_bytes -= entry.bytes_len();
                return false;
            }
            true
        });
        // A new seek-only key can always give up its own slot. A mixed
        // entry cannot free a slot by dropping just its windows.
        if self.slabs.len() > SLAB_CACHE_MAX_ENTRIES
            && let Some(key) = self
                .slabs
                .iter()
                .min_by_key(|(_, v)| (v.head.is_some() || v.tail.is_some(), v.last_used))
                .map(|(key, _)| key.clone())
            && let Some(entry) = self.slabs.remove(&key)
        {
            self.slab_bytes -= entry.bytes_len();
        }
        if self.slab_bytes <= SLAB_CACHE_MAX_BYTES {
            return;
        }

        // Reclaim windows in blob LRU order. Only a slab fill can then
        // require evicting starts. Sort once even for many tiny windows.
        let mut entries: Vec<_> = self.slabs.values_mut().collect();
        entries.sort_unstable_by_key(|v| v.last_used);
        for entry in &mut entries {
            while self.slab_bytes > SLAB_CACHE_MAX_BYTES {
                let Some(bytes) = entry.recent.evict_oldest() else {
                    break;
                };
                self.slab_bytes -= bytes;
            }
        }
        for entry in entries {
            if self.slab_bytes <= SLAB_CACHE_MAX_BYTES {
                break;
            }
            self.slab_bytes -= entry.bytes_len();
            entry.head = None;
            entry.tail = None;
        }
        self.slabs
            .retain(|_, v| v.head.is_some() || v.tail.is_some() || !v.recent.is_empty());
    }
}

pub(super) fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

pub(super) fn warm_published_slabs(hub: &Arc<Hub>, blob_name: String, blob: &Bytes) {
    let total = blob.len() as u64;
    if total == 0 {
        return;
    }
    // Copy bounded slices for large payloads so `Bytes::slice` never pins a multi-megabyte upload.
    let (head, tail) = if blob.len() <= HEAD_SLAB_BYTES {
        (Some(blob.clone()), None)
    } else {
        let head = Bytes::copy_from_slice(&blob[..HEAD_SLAB_BYTES]);
        let tail_start = blob.len().saturating_sub(TAIL_SLAB_BYTES);
        let tail = Bytes::copy_from_slice(&blob[tail_start..]);
        (Some(head), Some((tail_start as u64, tail)))
    };
    media_cache()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .put_slabs(hub, blob_name, total, head, tail);
}
