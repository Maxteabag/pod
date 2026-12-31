//! RAM only. One budget for all streams, including cached tails and replays.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Instant;

use clarp_net::MediaClient;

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

    pub(super) fn belongs_to(&self, client: &MediaClient) -> bool {
        self.owner.ptr_eq(&client.media_owner())
    }

    pub(super) fn new(api: &MediaClient, base: &str, path: &str) -> Self {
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
    // Unique to this File under its owner, generation, base and path.
    // Allocate only for a tagged waveform snapshot. Any change revokes it.
    waveform: Option<Arc<Instant>>,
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

    #[cfg(test)]
    pub(super) fn clip(&mut self, scope: &Scope, limit: usize) -> Option<Vec<Arc<Vec<u8>>>> {
        self.snapshot(scope, limit).map(|clip| clip.chunks)
    }

    fn snapshot(&mut self, scope: &Scope, limit: usize) -> Option<ResidentClip> {
        let file = self.files.get_mut(scope)?;
        let total = file.total?;
        if total > limit as u64 || total == 0 {
            return Some(ResidentClip { chunks: Vec::new(), source: None });
        }
        if file.tag.as_ref().is_some_and(|(_, expires)| *expires <= std::time::Instant::now()) {
            return None;
        }
        let mut chunks = Vec::with_capacity(total.div_ceil(CHUNK) as usize);
        for index in 0..total.div_ceil(CHUNK) {
            let bytes = &file.slabs.get(&index)?.bytes;
            if bytes.len() as u64 != (total - index * CHUNK).min(CHUNK) { return None; }
            chunks.push(bytes.clone());
        }
        let source = match &file.tag {
            Some((tag, until)) if !tag.is_empty() && *until > Instant::now() => {
                Some(Arc::downgrade(file.waveform.get_or_insert_with(|| Arc::new(*until))))
            }
            _ => None,
        };
        Some(ResidentClip { chunks, source })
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
            file.waveform = None;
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
        file.waveform = None;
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
            file.waveform = None;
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

pub(crate) struct ResidentClip {
    pub chunks: Vec<Arc<Vec<u8>>>,
    pub source: Option<Weak<Instant>>,
}

#[derive(Debug)]
pub(crate) struct CacheBusy;

/// Only contention merits a delayed retry. Missing bytes wait for new
/// player state. Oversized files return an empty snapshot as before.
pub(crate) fn resident_clip(api: &MediaClient, base: &str, path: &str, limit: usize) -> Result<Option<ResidentClip>, CacheBusy> {
    let scope = Scope::new(api, base, path);
    let clip = try_snapshot(slab_cache(), &scope, limit)?;
    Ok(clip.filter(|_| api.media_generation() == scope.generation))
}

fn try_snapshot(cache: &Mutex<SlabCache>, scope: &Scope, limit: usize) -> Result<Option<ResidentClip>, CacheBusy> {
    match cache.try_lock() {
        Ok(mut guard) => Ok(guard.snapshot(scope, limit)),
        Err(std::sync::TryLockError::WouldBlock) => Err(CacheBusy),
        Err(std::sync::TryLockError::Poisoned(_)) => Ok(None),
    }
}

#[cfg(test)]
#[tokio::test]
async fn busy_waveform_snapshot_does_not_block_or_turn_into_a_miss() {
    let cache = Mutex::new(SlabCache::new(64));
    let api = clarp_net::ApiClient::new(tokio::runtime::Handle::current(), |_| {});
    let scope = Scope::new(&api.clone().into(), "https://host/", "/media/clip");
    assert!(try_snapshot(&cache, &scope, 2).unwrap().is_none());
    let data = Arc::new(vec![1, 2]);
    let mut writer = cache.lock().unwrap();
    writer.insert(&scope, 0, data.clone(), Some(2));
    assert!(matches!(try_snapshot(&cache, &scope, 2), Err(CacheBusy)));
    drop(writer);
    let clip = try_snapshot(&cache, &scope, 2).unwrap().unwrap();
    assert!(Arc::ptr_eq(&clip.chunks[0], &data));
    assert!(try_snapshot(&cache, &scope, 1).unwrap().unwrap().chunks.is_empty());
}

/// An endpoint change ends the whole credential generation even if the next
/// sign-in happens to use the same address and token again. Nothing of what
/// was played stays behind.
pub(crate) fn retire_media(runtime: &tokio::runtime::Handle, client: &MediaClient) {
    let owner = client.media_owner();
    client.let_go();
    super::backing::retire(runtime, client);
    let mut cache = slab_cache().lock().expect("slabs");
    let old: Vec<_> = cache.files.keys().filter(|k| k.owner.ptr_eq(&owner)).cloned().collect();
    for scope in old { cache.remove(&scope); }
}

#[cfg(test)]
#[tokio::test]
async fn waveform_stamp_requires_a_fresh_tag_and_dies_with_the_snapshot() {
    let api = clarp_net::ApiClient::new(tokio::runtime::Handle::current(), |_| {});
    let scope = Scope::new(&api.clone().into(), "https://host/", "/media/clip");
    let mut cache = SlabCache::new(64);
    let bytes = Arc::new(vec![1, 2]);
    let tag = Some(("tag".to_owned(), Instant::now() + std::time::Duration::from_secs(60)));
    cache.insert(&scope, 0, bytes.clone(), Some(2));
    assert!(cache.snapshot(&scope, 2).unwrap().source.is_none());
    cache.record_expiry(&scope, tag.clone());
    assert!(cache.snapshot(&scope, 1).unwrap().source.is_none());
    let first = cache.snapshot(&scope, 2).unwrap().source.unwrap();
    assert!(first.ptr_eq(&cache.snapshot(&scope, 2).unwrap().source.unwrap()));
    assert!(cache.snapshot(&Scope::new(&api.clone().into(), "https://host/", "/media/other"), 2).is_none());
    cache.remove(&scope);
    assert_eq!(first.strong_count(), 0);
    cache.insert(&scope, 0, bytes, Some(2));
    cache.record_expiry(&scope, tag.clone());
    let next = cache.snapshot(&scope, 2).unwrap().source.unwrap();
    assert!(!next.ptr_eq(&first));
    cache.insert(&scope, 0, Arc::new(vec![1, 2]), Some(2));
    assert_eq!(next.strong_count(), 0);
    let replaced = cache.snapshot(&scope, 2).unwrap().source.unwrap();
    cache.record_expiry(&scope, None);
    assert_eq!(replaced.strong_count(), 0);
    assert!(cache.snapshot(&scope, 2).unwrap().source.is_none());
    cache.record_expiry(&scope, tag);
    let last = cache.snapshot(&scope, 2).unwrap().source.unwrap();
    api.retire_media();
    assert!(cache.snapshot(&Scope::new(&api.clone().into(), "https://host/", "/media/clip"), 2).is_none());
    cache.record_expiry(&scope, Some(("tag".into(), Instant::now())));
    assert_eq!(last.strong_count(), 0);
    assert!(cache.snapshot(&scope, 2).is_none());
}
