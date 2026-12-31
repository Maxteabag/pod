use super::cache::{Scope, SlabCache};
use super::*;

#[test]
fn pictures_fit_the_limits() {
    assert_eq!(fit_pixels(0, 0), (16, 16));
    assert_eq!(fit_pixels(1280, 720), (1280, 720));
    let (w, h) = fit_pixels(7680, 4320);
    assert!(w * h <= MAX_PIXELS && w > 3000, "{w}x{h}");
}

use clarp_net::ApiClient;

fn paired(base: &str) -> ApiClient {
    let api = ApiClient::new(tokio::runtime::Handle::current(), |_| {});
    api.set_endpoint(url::Url::parse(base).unwrap(), "paired");
    api
}

#[tokio::test]
async fn a_mounted_source_remembers_its_validator_even_without_shared_slabs() {
    let api = paired("https://host/");
    let item = Source::new(api.into(), tokio::runtime::Handle::current(), "https://host/", "/media/clip", Arc::default(), true);
    assert!(item.verify(Some("first")).is_ok());
    assert!(item.verify(Some("first")).is_ok());
    assert!(item.verify(Some("other")).is_err());
    assert!(item.verify(None).is_err());
}

#[tokio::test]
async fn waveform_only_sees_a_complete_unexpired_clip_on_the_same_pairing() {
    let base = "https://host/";
    let api = paired(base);
    let scope = Scope::new(&api.clone().into(), base, "/media/clip");
    let total = CHUNK + 9;
    let limit = total as usize;
    let mut cache = SlabCache::new(limit);
    let head = Arc::new(vec![1; CHUNK as usize]);
    cache.insert(&scope, 0, head.clone(), Some(total));
    assert!(cache.clip(&scope, limit).is_none());
    cache.insert(&scope, 1, Arc::new(vec![2; 8]), Some(total));
    assert!(cache.clip(&scope, limit).is_none());
    cache.insert(&scope, 1, Arc::new(vec![2; 9]), Some(total));
    assert!(cache.clip(&scope, limit - 1).unwrap().is_empty());
    let clip = cache.clip(&scope, limit).unwrap();
    assert!(Arc::ptr_eq(&head, &clip[0]));
    assert_eq!(&**clip.last().unwrap(), &[2; 9]);
    let other = paired(base);
    assert!(cache.clip(&Scope::new(&other.clone().into(), base, "/media/clip"), limit).is_none());
    cache.record_expiry(&scope, Some(("tag".into(), Instant::now())));
    assert!(cache.clip(&scope, limit).is_none());
}

#[tokio::test]
async fn slab_cache_keeps_head_and_tail_hot_and_evicts_lru_within_budget() {
    let mut cache = SlabCache::new(1024);
    let api = paired("https://host-a/");
    let scope = Scope::new(&api.clone().into(), "https://host-a/", "/media/clip.mp4");
    let peer = Scope::new(&paired("https://host-b/").into(), "https://host-b/", "/media/clip.mp4");
    cache.insert(&scope, 0, Arc::new(vec![1u8; 512]), Some(10_000));
    cache.insert(&scope, 19, Arc::new(vec![2u8; 512]), Some(10_000));
    assert_eq!(cache.total_bytes, 1024);
    assert!(!cache.contains(&peer, 0));

    // Touch slab 0 after probing the tail, then insert a third slab.
    let (head, total) = cache.get(&scope, 0).expect("head slab cached");
    assert_eq!(head[0], 1);
    assert_eq!(total, Some(10_000));
    cache.insert(&scope, 1, Arc::new(vec![3u8; 512]), Some(10_000));
    assert_eq!(cache.total_bytes, 1024);
    assert!(cache.contains(&scope, 0));
    assert!(cache.contains(&scope, 1));
    assert!(!cache.contains(&scope, 19));
}

#[tokio::test]
async fn cached_bytes_and_lengths_belong_to_one_pairing() {
    let base = "https://host-a/";
    let api = paired(base);
    let mut cache = SlabCache::new(1024);
    let scope = |client: &ApiClient| Scope::new(&client.clone().into(), base, "/media/clip.mp4");
    cache.insert(&scope(&api), 0, Arc::new(vec![1]), Some(1));
    assert!(cache.get(&scope(&api.clone()), 0).is_some());
    assert!(cache.get(&scope(&paired(base)), 0).is_none());
    assert!(cache.get(&Scope::new(&api.clone().into(), base, "/media/other.mp4"), 0).is_none());
    api.set_endpoint(url::Url::parse(base).unwrap(), "paired-again");
    assert!(cache.get(&scope(&api), 0).is_none());
}

#[tokio::test]
async fn cache_counts_retained_capacity_and_evicts_metadata_with_its_bytes() {
    let api = paired("https://host/");
    let scope = |n: usize| Scope::new(&api.clone().into(), "https://host/", &format!("/media/{n}"));
    let mut cache = SlabCache::new(1024);
    let mut small = Vec::with_capacity(900);
    small.push(1);
    cache.insert(&scope(0), 0, Arc::new(small), Some(1));
    assert_eq!(cache.total_bytes, 900);
    cache.insert(&scope(1), 0, Arc::new(vec![2; 256]), Some(256));
    assert_eq!(cache.total_bytes, 256);
    assert!(cache.get(&scope(0), 0).is_none());
    for i in 1..=SLAB_TOTALS_CAP + 1 {
        cache.insert(&scope(i), 0, Arc::new(vec![3]), Some(1));
    }
    assert_eq!(cache.total_bytes, SLAB_TOTALS_CAP);
    assert!(cache.get(&scope(1), 0).is_none());
    assert_eq!(cache.get(&scope(2), 0).unwrap().1, Some(1));
}

#[test]
fn registration_and_cancel_cover_cached_reads_and_seeks() {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let base = "https://host/";
    let path = "/media/cached";
    let api = ApiClient::new(runtime.handle().clone(), |_| {});
    api.set_endpoint(url::Url::parse(base).unwrap(), "paired");
    let scope = Scope::new(&api.clone().into(), base, path);
    let source = Source::new(api.into(), runtime.handle().clone(), base, path, Arc::default(), true);
    let id = u32::MAX as u64;
    sources().lock().unwrap().insert(id, Arc::new(source));
    cache::slab_cache().lock().unwrap().insert(&scope, 0, Arc::new(vec![9, 8, 7]), Some(3));
    let mut info = StreamInfo {
        cookie: std::ptr::null_mut(), read_fn: None, seek_fn: None, size_fn: None, close_fn: None, cancel_fn: None,
    };
    let uri = CString::new(format!("{PROTOCOL}://{id}")).unwrap();
    let registration = std::ptr::without_provenance_mut(id as usize);
    let mut byte = 0u8;
    // SAFETY: a live registration, URI, result struct and one writable byte.
    unsafe {
        assert_eq!(stream_open(std::ptr::null_mut(), uri.as_ptr().cast_mut(), &mut info), ERROR_LOADING_FAILED);
        assert_eq!(stream_open(registration, uri.as_ptr().cast_mut(), &mut info), 0);
        assert_eq!(info.size_fn.unwrap()(info.cookie), 3);
        assert_eq!(info.read_fn.unwrap()(info.cookie, (&raw mut byte).cast(), 1), 1);
        assert_eq!(byte, 9);
        info.cancel_fn.unwrap()(info.cookie);
        assert!(info.seek_fn.unwrap()(info.cookie, 0) < 0);
        assert_eq!(info.read_fn.unwrap()(info.cookie, (&raw mut byte).cast(), 1), -1);
        assert_eq!(byte, 9);
        info.close_fn.unwrap()(info.cookie);
    }
    sources().lock().unwrap().remove(&id);
    cache::slab_cache().lock().unwrap().remove(&scope);
}

#[tokio::test]
async fn replay_of_a_file_larger_than_ram_keeps_upcoming_parts_and_the_index() {
    let api = paired("https://host/");
    let scope = Scope::new(&api.clone().into(), "https://host/", "/media/long");
    let total = Some(6 * CHUNK);
    let mut cache = SlabCache::new(5 * CHUNK as usize);
    for slab in 1..=5 {
        cache.insert(&scope, slab, Arc::new(vec![slab as u8; CHUNK as usize]), total);
    }
    // Opening the head again must not evict slab 1, then 2, then 3.
    cache.insert(&scope, 0, Arc::new(vec![0; CHUNK as usize]), total);
    for slab in 0..=3 {
        assert_eq!(cache.get(&scope, slab).unwrap().0[0], slab as u8);
    }
    assert!(!cache.contains(&scope, 4));
    assert!(cache.contains(&scope, 5));
    assert_eq!(cache.total_bytes, 5 * CHUNK as usize);

    // Complete playback. Both probes remain available when it reopens.
    cache.insert(&scope, 4, Arc::new(vec![4; CHUNK as usize]), total);
    assert!(cache.contains(&scope, 0));
    assert!(cache.contains(&scope, 5));
    // Another file can reclaim both probes within the same budget.
    let other = Scope::new(&api.clone().into(), "https://host/", "/media/new");
    for slab in 0..5 {
        cache.insert(&other, slab, Arc::new(vec![1; CHUNK as usize]), total);
    }
    assert!(!cache.contains(&scope, 0));
    assert!(!cache.contains(&scope, 5));
    assert_eq!(cache.total_bytes, 5 * CHUNK as usize);
}

#[tokio::test]
async fn backwards_sweep_reclaims_the_short_tail_for_a_whole_slab() {
    let api = paired("https://host/");
    let scope = Scope::new(&api.clone().into(), "https://host/", "/media/long");
    let total = Some(4 * CHUNK + 1);
    let mut cache = SlabCache::new(3 * CHUNK as usize);
    for slab in 0..4 {
        cache.insert(&scope, slab, Arc::new(vec![0; CHUNK as usize]), total);
    }
    cache.insert(&scope, 4, Arc::new(vec![0]), total);
    assert!(cache.contains(&scope, 0));
    for slab in (0..=4).rev() {
        if cache.get(&scope, slab).is_none() {
            cache.insert(&scope, slab, Arc::new(vec![0; CHUNK as usize]), total);
        }
    }
    assert_eq!(cache.total_bytes, 3 * CHUNK as usize);
    assert!((0..3).all(|slab| cache.contains(&scope, slab)));
}

#[test]
fn preview_pause_replies_ignore_unticketed_writes_and_older_results() {
    let mut state = State { seek_reply: 5, ..Default::default() };
    for (ticket, error, expected) in [
        (0, -1, (0, false)),
        (6, -1, (6, true)),
        (0, 0, (6, true)),
        (7, 0, (7, false)),
        (6, -1, (7, false)),
    ] {
        state.pause_result(&RawEvent {
            event_id: EVENT_SET_PROPERTY_REPLY,
            error,
            reply_userdata: ticket,
            data: std::ptr::null_mut(),
        });
        assert_eq!((state.pause_reply, state.pause_rejected), expected);
        assert_eq!((state.seek_reply, state.seek_rejected), (5, false));
    }
}
