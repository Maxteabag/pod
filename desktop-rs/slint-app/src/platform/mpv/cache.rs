//! RAM only. One budget for all streams, including cached tails and replays.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use clarp_net::ApiClient;

use super::{CHUNK, SLAB_CACHE_MAX_BYTES, SLAB_TOTALS_CAP};

/// Replays use the pooled client. A new client at the same address or a
/// re-pair of the old one must miss, even for exactly the same media path.
#[derive(Clone)]
pub(super) struct Scope {
    owner: Weak<dyn Send + Sync>,
    pub(super) generation: u64,
    resource: Arc<str>,
}

impl Scope {
    pub(super) fn is_live(&self) -> bool { self.owner.strong_count() > 0 }

    pub(super) fn belongs_to(&self, client: &ApiClient) -> bool {
        self.owner.ptr_eq(&client.media_owner())
    }

    pub(super) fn new(api: &ApiClient, base: &str, path: &str) -> Self {
        Self {
            owner: api.media_owner(),
            generation: api.media_generation(),
            resource: format!("{base}\0{path}").into(),
        }
    }
}

impl PartialEq for Scope {
    fn eq(&self, other: &Self) -> bool {
        self.owner.ptr_eq(&other.owner) && self.generation == other.generation && self.resource == other.resource
    }
}

impl Eq for Scope {}

impl Hash for Scope {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // The weak pointer keeps this address unique after the client is gone.
        self.owner.as_ptr().cast::<()>().hash(state);
        self.generation.hash(state);
        self.resource.hash(state);
    }
}

struct CachedSlab {
    bytes: Arc<Vec<u8>>,
    last_used: u64,
}

#[derive(Default)]
struct File {
    slabs: HashMap<u64, CachedSlab>,
    total: Option<u64>,
    tag: Option<(String, std::time::Instant)>,
    last_used: u64,
}

impl File {
    /// A file larger than the cache would otherwise lose its opening
    /// probe and MP4 index, then evict the next slab on every replay miss.
    /// Prefer a consumed part, or the far end of the upcoming run.
    fn replay_victim(&self, current: u64, oldest: u64, forward: bool) -> u64 {
        let Some(total) = self.total else { return oldest };
        let tail = total.saturating_sub(1) / CHUNK;
        // After a backwards sweep the little tail has already been read.
        // Let it give way to a full slab from the start of the file.
        if oldest != 0 && (!forward || (oldest != tail && oldest < current)) {
            return oldest;
        }
        self.slabs.iter()
            .filter(|(index, _)| **index != 0 && (!forward || **index != tail) && **index != current)
            .min_by_key(|(index, entry)| {
                if forward && **index > current {
                    (true, u64::MAX - **index)
                } else {
                    (false, entry.last_used)
                }
            })
            .map(|(&index, _)| index)
            .unwrap_or(oldest)
    }
}

pub(super) struct SlabCache {
    files: HashMap<Scope, File>,
    pub(super) total_bytes: usize,
    max_bytes: usize,
    clock: u64,
}

impl SlabCache {
    pub(super) fn new(max_bytes: usize) -> Self {
        Self { files: HashMap::new(), total_bytes: 0, max_bytes, clock: 0 }
    }

    pub(super) fn clip(&self, scope: &Scope, limit: usize) -> Option<Vec<Arc<Vec<u8>>>> {
        let file = self.files.get(scope)?;
        let total = file.total?;
        if total > limit as u64 || total == 0 { return Some(Vec::new()); }
        if file.tag.as_ref().is_some_and(|(_, expires)| *expires <= std::time::Instant::now()) {
            return None;
        }
        let mut chunks = Vec::with_capacity(total.div_ceil(CHUNK) as usize);
        for index in 0..total.div_ceil(CHUNK) {
            let bytes = &file.slabs.get(&index)?.bytes;
            if bytes.len() as u64 != (total - index * CHUNK).min(CHUNK) { return None; }
            chunks.push(bytes.clone());
        }
        Some(chunks)
    }

    pub(super) fn get(&mut self, scope: &Scope, slab: u64) -> Option<(Arc<Vec<u8>>, Option<u64>)> {
        if self.files.get(scope)?.tag.as_ref().is_some_and(|(_, expires)| *expires <= std::time::Instant::now()) {
            self.remove(scope);
            return None;
        }
        let file = self.files.get_mut(scope)?;
        let entry = file.slabs.get_mut(&slab)?;
        self.clock += 1;
        entry.last_used = self.clock;
        file.last_used = self.clock;
        Some((entry.bytes.clone(), file.total))
    }

    pub(super) fn validator(&self, scope: &Scope) -> Option<&str> {
        self.files.get(scope)?.tag.as_ref().map(|tag| tag.0.as_str())
    }

    pub(super) fn validate(&mut self, scope: &Scope, tag: Option<&(String, std::time::Instant)>) -> bool {
        let Some(file) = self.files.get_mut(scope) else { return true };
        let previous = file.tag.as_ref().map(|(s, _)| s);
        if previous != tag.map(|(s, _)| s) {
            self.remove(scope);
            return false;
        }
        true
    }

    pub(super) fn record_expiry(&mut self, scope: &Scope, tag: Option<(String, std::time::Instant)>) {
        if let Some(file) = self.files.get_mut(scope) {
            if let (Some((_, old)), Some((_, new))) = (&file.tag, &tag)
                && old < new
            { return; }
            file.tag = tag;
        }
    }

    pub(super) fn contains(&self, scope: &Scope, slab: u64) -> bool {
        self.files.get(scope).is_some_and(|file| file.slabs.contains_key(&slab))
    }

    pub(super) fn remove(&mut self, scope: &Scope) {
        if let Some(file) = self.files.remove(scope) {
            for slab in file.slabs.into_values() {
                self.total_bytes -= slab.bytes.capacity();
            }
        }
    }

    pub(super) fn insert(&mut self, scope: &Scope, slab: u64, bytes: Arc<Vec<u8>>, total: Option<u64>) {
        // A small 200 response without a length can still own a full allocation.
        let size = bytes.capacity();
        if bytes.is_empty() || size > self.max_bytes {
            return;
        }
        if let Some(old) = self.files.get(scope).and_then(|file| file.total)
            && total.is_some_and(|new| new != old)
        {
            self.remove(scope);
        }
        self.clock += 1;
        let file = self.files.entry(scope.clone()).or_default();
        let forward = slab == 0 || file.slabs.get(&(slab - 1)).is_some_and(|prev| prev.last_used == file.last_used);
        file.last_used = self.clock;
        file.total = total.or(file.total);
        if let Some(old) = file.slabs.insert(slab, CachedSlab { bytes, last_used: self.clock }) {
            self.total_bytes -= old.bytes.capacity();
        }
        self.total_bytes += size;

        // Evict the length and its slabs together. Otherwise a replay of a
        // small file can find its bytes but forget its end.
        if self.files.len() > SLAB_TOTALS_CAP {
            let oldest = self.files.iter().min_by_key(|(_, file)| file.last_used).expect("files").0.clone();
            self.remove(&oldest);
        }
        while self.total_bytes > self.max_bytes {
            let (victim, mut index, _) = self.files.iter()
                .flat_map(|(key, file)| file.slabs.iter().map(move |(&idx, entry)| (key, idx, entry.last_used)))
                .min_by_key(|(_, _, used)| *used)
                .expect("nonempty cache");
            let victim = victim.clone();
            let file = self.files.get_mut(&victim).expect("file");
            // Keep normal LRU between files. No slab is globally pinned.
            if &victim == scope && file.total.is_some_and(|t| t > self.max_bytes as u64) {
                index = file.replay_victim(slab, index, forward);
            }
            let old = file.slabs.remove(&index).expect("slab");
            self.total_bytes -= old.bytes.capacity();
            if file.slabs.is_empty() {
                self.files.remove(&victim);
            }
        }
    }
}

pub(super) fn slab_cache() -> &'static Mutex<SlabCache> {
    static CACHE: OnceLock<Mutex<SlabCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(SlabCache::new(SLAB_CACHE_MAX_BYTES)))
}

/// Return an in-memory snapshot only when the entire file is already
/// resident. None means a later state change can retry. An empty list marks
/// an oversized clip. Looking at the waveform never changes eviction order.
pub(crate) fn resident_clip(api: &ApiClient, base: &str, path: &str, limit: usize) -> Option<Vec<Arc<Vec<u8>>>> {
    let scope = Scope::new(api, base, path);
    let cache = slab_cache().try_lock().ok()?;
    let chunks = cache.clip(&scope, limit)?;
    (api.media_generation() == scope.generation).then_some(chunks)
}

/// An endpoint change ends the whole credential generation even if the next
/// sign-in happens to use the same address and token again.
pub(crate) fn retire_media(runtime: &tokio::runtime::Handle, client: &ApiClient) {
    let owner = client.media_owner();
    client.retire_media();
    super::backing::retire(runtime, client);
    let mut cache = slab_cache().lock().expect("slabs");
    let old: Vec<_> = cache.files.keys().filter(|k| k.owner.ptr_eq(&owner)).cloned().collect();
    for scope in old { cache.remove(&scope); }
}
