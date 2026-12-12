//! Mounted transcript pictures and the full-screen viewer share one download
//! per media pairing and path. Only display-sized pixels enter Slint models.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, atomic::{AtomicU8, Ordering}};

use clarp_engine::{MediaPairing, TranscriptImageReply, TranscriptImageRequest};

use super::*;
use crate::{App, model_sync::LruCache};

#[derive(Clone, PartialEq, Eq, Hash)]
struct PictureKey {
    pairing: MediaPairing,
    host: String,
    path: String,
    // Published assets are immutable across chats. Other URLs may be
    // permission-dependent and need a fresh read for a different owner.
    owner: Option<(String, String)>,
}

impl PictureKey {
    fn new(engine: &Engine, session: &str, host: &str, pairing: &MediaPairing, path: String) -> Self {
        let published = path.strip_prefix("/media/asset_").is_some_and(|id| {
            !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        });
        let owner = (!published).then(|| (session.into(), engine.transcript_image_agent(session).to_owned()));
        Self { pairing: pairing.clone(), host: host.into(), path, owner }
    }

    fn current(&self, engine: &Engine, session: &str) -> bool {
        engine.transcript_image_pairing(session).as_ref() == Some(&self.pairing)
            && engine.transcript_image_host(session) == Some(self.host.as_str())
            && self.owner.as_ref().is_none_or(|(slug, agent)| {
                slug == session && agent == engine.transcript_image_agent(session)
            })
    }
}

const PICTURES_CAP: usize = 64;
pub(super) const PICTURES_MAX_BYTES: usize = 32 * 1024 * 1024;

/// The longest side a full-screen lightbox picture is kept at, in pixels.
const PICTURE_SIDE: u32 = 2048;

/// Display-sized longest side for inline single chat images (480×270 logical,
/// 2× HiDPI = 960 px) and gallery tiles (150×120 logical, 2.5× = 400 px).
/// Downsampling off the UI thread to actual display pixels cuts 4K gallery RAM
/// by >18× and eliminates software-renderer downscale stalls on the UI thread.
pub(super) const INLINE_PICTURE_SIDE: u32 = 960;
const GALLERY_TILE_SIDE: u32 = 400;

// Reserve worst-case RGBA space before loading a slot. This is separate
// from the reusable LRU and the one selected lightbox frame.
const MOUNTED_BYTES: usize = 64 << 20;
const OVERSCAN_ROWS: usize = 8;
// Limit originals in transit, awaiting decode, or awaiting UI delivery.
// A selected image can take one additional slot without waiting for a GET.
const INLINE_JOBS: usize = 3;

type Pixels = slint::SharedPixelBuffer<slint::Rgba8Pixel>;
type Original = Arc<Vec<u8>>;

// One bit per distinct rendering. A single source can be used as both an
// inline picture and a gallery tile, even in two panes at once.
const TILE_SIZE: u8 = 1;
const INLINE_SIZE: u8 = 2;
const FULL_SIZE: u8 = 4;
const SIZES: [(u8, u32); 3] = [
    (TILE_SIZE, GALLERY_TILE_SIDE),
    (INLINE_SIZE, INLINE_PICTURE_SIDE),
    (FULL_SIZE, PICTURE_SIDE),
];

struct Loaded {
    native_side: u32,
    frames: Vec<(u32, slint::Image)>,
    original: Option<Original>,
}

impl Loaded {
    fn frame(&self, cap: u32) -> Option<&slint::Image> {
        let side = cap.min(self.native_side);
        self.frames.iter().find(|(size, _)| *size == side).map(|(_, image)| image)
    }

    fn bytes(&self) -> usize {
        let pixels: usize = self.frames.iter().map(|(_, image)| {
            let size = image.size();
            size.width as usize * size.height as usize * 4
        }).sum();
        pixels + self.original.as_ref().map_or(0, |bytes| bytes.capacity())
    }
}

#[derive(Clone, Copy)]
struct Failure {
    // Only transport failures can be retried on the next live epoch.
    epoch: Option<u64>,
    keep_thumbnail: bool,
}

fn fail(key: PictureKey, failure: Failure) {
    PICTURES.with_borrow_mut(|cache| cache.remove(&key));
    FAILURES.with_borrow_mut(|failed| failed.insert(key, failure));
}

struct Pending {
    request: Option<TranscriptImageRequest>,
    epoch: Option<u64>,
    // Also the identity of this job, through UI delivery. Zero cancels it.
    sizes: Arc<AtomicU8>,
}

thread_local! {
    static PICTURES: RefCell<LruCache<PictureKey, Loaded>> = RefCell::new(LruCache::new(PICTURES_CAP));
    static FAILURES: RefCell<HashMap<PictureKey, Failure>> = RefCell::default();
    static SETTLED: RefCell<Vec<PictureKey>> = RefCell::default();
    static MOUNTED: RefCell<HashMap<PictureKey, Vec<Slot>>> = RefCell::default();
    static VIEWING: RefCell<Option<PictureKey>> = const { RefCell::new(None) };
    static WAITING: RefCell<VecDeque<(PictureKey, Wanted)>> = RefCell::default();
    static VISIBLE: RefCell<HashMap<i32, i32>> = RefCell::default();
    static NEXT_TICKET: Cell<i32> = const { Cell::new(0) };
    static RESYNC: Cell<bool> = const { Cell::new(false) };
    static DECODES: RefCell<VecDeque<Decode>> = RefCell::default();
    static DECODING: Cell<bool> = const { Cell::new(false) };
    static PENDING: RefCell<HashMap<PictureKey, Pending>> = RefCell::default();
    static RESUME: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
    static PICTURES_LANDED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

type Delivery = Box<dyn FnOnce() + Send>;

struct Decode {
    demand: Option<Arc<AtomicU8>>,
    run: Box<dyn FnOnce() -> Delivery + Send>,
}

/// Keep waiting buffers on the UI side so cancellation releases them
/// immediately. Only one job can hold source pixels or await UI delivery.
fn on_decoder<T: Send + 'static>(
    demand: Option<Arc<AtomicU8>>,
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
    landed: impl FnOnce(Result<T, String>) + Send + 'static,
) {
    DECODES.with_borrow_mut(|queue| queue.push_back(Decode {
        demand,
        run: Box::new(move || {
            // A malformed input must not strand the whole serial queue.
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
                .unwrap_or_else(|_| Err("Image decoder panicked".into()));
            Box::new(move || landed(result))
        }),
    }));
    run_decoder();
}

fn run_decoder() {
    if DECODING.get() { return; }
    let next = DECODES.with_borrow_mut(|queue| {
        // Re-read priorities here, including a tap after the bytes landed.
        let at = queue.iter().position(|job| job.demand.as_ref().is_some_and(|mask| {
            mask.load(Ordering::Relaxed) & FULL_SIZE != 0
        })).unwrap_or(0);
        queue.remove(at)
    });
    let Some(job) = next else { return };
    DECODING.set(true);
    crate::platform::runtime::handle().spawn_blocking(move || {
        let deliver = (job.run)();
        give_back_freed_memory();
        if let Err(error) = slint::invoke_from_event_loop(move || {
            deliver();
            DECODING.set(false);
            run_decoder();
        }) {
            eprintln!("clarp-slint: dropped a decoded picture: {error}");
        }
    });
}

pub(super) fn decode(
    bytes: Vec<u8>,
    max_side: u32,
    landed: impl FnOnce(Result<(Pixels, bool), String>) + Send + 'static,
) {
    on_decoder(None, move || picture_pixels_capped(&bytes, max_side), landed);
}

/// Returns the decode's freed buffers to the system: glibc keeps freed
/// memory in its arenas, so the RSS stayed at the peak.
pub(crate) fn give_back_freed_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: malloc_trim only releases free heap pages.
    unsafe {
        libc::malloc_trim(0);
    }
}

/// A queued callback must not repopulate a trimmed cache.
pub(crate) fn trim_caches() {
    posters::trim();
    crate::playback::release_idle();
    PICTURES.with_borrow_mut(LruCache::clear);
    if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
        // Unfocused windows can still be visible. Keep their bounded
        // mounted pixels instead of blanking and refetching the viewer.
        if window.global::<crate::ChatLook>().get_window_shown() { return; }
        // Occlusion can be reported inside a property or focus callback.
        // Do not re-enter a borrowed engine or pane model during trim.
        if app.engine.try_borrow_mut().is_err() || app.pane_state.try_borrow().is_err() {
            slint::Timer::single_shot(Duration::ZERO, || {
                crate::with_window(|app, window| {
                    if !window.global::<crate::ChatLook>().get_window_shown() {
                        app.release_picture_pixels(window);
                    }
                });
            });
        } else {
            app.release_picture_pixels(&window);
        }
    }
}

/// Occlusion changes a Slint property without necessarily waking the engine.
/// A cancelled placeholder still needs a new read on return. Keep only one
/// visibility check, no picture, request or pane reference across the hide.
fn resume_when_shown() {
    RESUME.with_borrow_mut(|slot| {
        if slot.is_some() {
            return;
        }
        let timer = slint::Timer::default();
        timer.start(slint::TimerMode::Repeated, Duration::from_millis(150), || {
            if crate::window().is_some_and(|w| !w.global::<crate::ChatLook>().get_window_shown()) {
                return;
            }
            RESUME.take();
            crate::with_window(|app, window| app.sync_pictures(window));
        });
        *slot = Some(timer);
    });
}

/// A picture's pixels, at most `max_side` on its longest side, plus whether
/// the source was downscaled.
fn picture_pixels_capped(
    bytes: &[u8],
    max_side: u32,
) -> Result<(slint::SharedPixelBuffer<slint::Rgba8Pixel>, bool), String> {
    let decoded = image::load_from_memory(bytes).map_err(|e| e.to_string())?;
    let downscaled = decoded.width().max(decoded.height()) > max_side;
    let decoded = if downscaled { decoded.thumbnail(max_side, max_side) } else { decoded };
    Ok((pixels(decoded), downscaled))
}

fn pixels(decoded: image::DynamicImage) -> Pixels {
    let rgba = decoded.into_rgba8();
    Pixels::clone_from_slice(rgba.as_raw(), rgba.width(), rgba.height())
}

/// A picture's pixels, at most `PICTURE_SIDE` on its longest side, made
/// with one copy beyond the decode.
#[cfg(test)]
fn picture_pixels(bytes: &[u8]) -> Result<slint::SharedPixelBuffer<slint::Rgba8Pixel>, String> {
    picture_pixels_capped(bytes, PICTURE_SIDE).map(|(pixels, _)| pixels)
}

struct Decoded {
    native_side: u32,
    frames: Vec<(u32, Pixels)>,
}

/// Read demand after entering the serial decoder and again after the
/// expensive source decode. An early tap can share even that decode.
fn render(bytes: &[u8], sizes: &AtomicU8) -> Result<Decoded, String> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format().map_err(|e| e.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(128 << 20);
    reader.limits(limits);
    let decoded = reader.decode().map_err(|e| e.to_string())?;
    let native_side = decoded.width().max(decoded.height());
    let mut frames = Vec::new();
    // When two sizes are already wanted, sample the large source only
    // once. Smaller variants come from that capped frame. A tap during
    // downsampling can still promote from the original in this decode.
    let mask = sizes.load(Ordering::Relaxed);
    let largest = SIZES.iter().rev().find(|(bit, _)| mask & *bit != 0).map(|(_, cap)| *cap);
    let mut capped = largest.filter(|&cap| native_side > cap && mask.count_ones() > 1)
        .map(|cap| decoded.thumbnail(cap, cap));
    for (bit, side) in SIZES {
        if sizes.load(Ordering::Relaxed) & bit == 0 {
            continue;
        }
        if native_side <= side {
            frames.push((native_side, pixels(decoded)));
            break;
        }
        let frame = match largest {
            Some(cap) if cap == side => capped.take().unwrap_or_else(|| decoded.thumbnail(side, side)),
            Some(cap) if cap > side => capped.as_ref().unwrap_or(&decoded).thumbnail(side, side),
            _ => decoded.thumbnail(side, side),
        };
        frames.push((side, pixels(frame)));
    }
    Ok(Decoded { native_side, frames })
}

fn start_decode(key: PictureKey, original: Original, sizes: Arc<AtomicU8>) {
    let demand = sizes.clone();
    let source = original.clone();
    on_decoder(
        Some(sizes.clone()),
        move || {
            if demand.load(Ordering::Relaxed) == 0 {
                return Err("Cancelled".into());
            }
            render(&source, &demand)
        },
        move |decoded| picture_landed(key, sizes, original, decoded),
    );
}

pub(super) fn settle_pictures(app: &App) {
    settle_requests(&mut app.engine.borrow_mut());
}

fn settle_requests(engine: &mut Engine) {
    PENDING.with_borrow_mut(|pending| {
        pending.retain(|key, job| {
            let Some(request) = &job.request else { return true };
            let (reply, status) = engine.take_transcript_image_status(request);
            match reply {
                TranscriptImageReply::Pending => true,
                TranscriptImageReply::Abandoned => {
                    SETTLED.with_borrow_mut(|keys| keys.push(key.clone()));
                    false
                }
                TranscriptImageReply::Received(Ok(bytes)) => {
                    job.request = None;
                    start_decode(key.clone(), Arc::new(bytes), job.sizes.clone());
                    true
                }
                TranscriptImageReply::Received(Err(_)) => {
                    let keep_thumbnail = matches!(status, Some(0 | 408 | 429 | 500..=599));
                    fail(key.clone(), Failure { epoch: job.epoch, keep_thumbnail });
                    SETTLED.with_borrow_mut(|keys| keys.push(key.clone()));
                    false
                }
            }
        });
    });
}

fn finish_job(key: &PictureKey, sizes: &Arc<AtomicU8>) -> bool {
    PENDING.with_borrow_mut(|pending| {
        if pending.get(key).is_some_and(|job| Arc::ptr_eq(&job.sizes, sizes)) {
            pending.remove(key);
            return true;
        }
        false
    })
}

fn picture_landed(key: PictureKey, sizes: Arc<AtomicU8>, original: Original, decoded: Result<Decoded, String>) {
    if !finish_job(&key, &sizes) {
        return;
    }
    let (Some(app), Some(window)) = (crate::app(), crate::window()) else { return };
    if !window.global::<crate::ChatLook>().get_window_shown() {
        app.release_picture_pixels(&window);
        return;
    }
    if !app.picture_mounted(&key) {
        app.sync_pictures(&window);
        return;
    }
    match decoded {
        Ok(decoded) => store_picture(key.clone(), original, decoded),
        Err(_) => fail(key.clone(), Failure { epoch: None, keep_thumbnail: false }),
    }
    PICTURES_LANDED.with(|landed| landed.set(landed.get() + 1));
    // This also notices demand added after render's final size check.
    app.patch_picture(&window, &key);
}

fn store_picture(key: PictureKey, original: Original, decoded: Decoded) {
    PICTURES.with_borrow_mut(|cache| {
        // Merge only renderings of the very same allocation. A new GET
        // replaces all variants, even at the same URL and dimensions.
        let mut loaded = match cache.remove(&key) {
            Some(loaded) if loaded.original.as_ref().is_some_and(|o| Arc::ptr_eq(o, &original)) => loaded,
            _ => Loaded { native_side: decoded.native_side, frames: Vec::new(), original: None },
        };
        for (side, buffer) in decoded.frames {
            if loaded.frame(side).is_none() {
                loaded.frames.push((side, slint::Image::from_rgba8(buffer)));
            }
        }
        // evict_to_budget protects the new entry, so it must fit by itself.
        // The three RGBA sizes together are at most 21 MiB.
        loaded.original = None;
        if loaded.native_side > GALLERY_TILE_SIDE
            && loaded.bytes().saturating_add(original.capacity()) <= PICTURES_MAX_BYTES
        {
            loaded.original = Some(original);
        }
        cache.insert(key.clone(), loaded);
        cache.evict_to_budget(PICTURES_MAX_BYTES, &key, Loaded::bytes, |_| true);
    });
}

#[derive(Default)]
struct Wanted {
    session: String,
    sizes: u8,
    missing: u8,
    // First encounter in visible-before-overscan order.
    rank: usize,
}

fn cancel_unmounted(engine: &mut Engine, wanted: &HashMap<PictureKey, Wanted>) {
    PENDING.with_borrow_mut(|pending| {
        pending.retain(|key, job| {
            if wanted.get(key).is_some_and(|want| want.missing != 0) {
                return true;
            }
            job.sizes.store(0, Ordering::Relaxed);
            if let Some(request) = &job.request {
                engine.abandon_transcript_image(request);
            }
            false
        });
    });
    DECODES.with_borrow_mut(|queue| queue.retain(|job| {
        job.demand.as_ref().is_none_or(|mask| mask.load(Ordering::Relaxed) != 0)
    }));
}

fn queue_picture(
    engine: &mut Engine,
    key: PictureKey,
    want: Wanted,
    decode_original: impl FnOnce(PictureKey, Original, Arc<AtomicU8>),
) {
    if want.missing == 0 || !key.current(engine, &want.session) {
        return;
    }
    PENDING.with_borrow_mut(|pending| {
        if let Some(job) = pending.get(&key) {
            // The UI thread is the only writer. Drop fullscreen demand if
            // the viewer closed while the thumbnail was still pending.
            let remaining = job.sizes.load(Ordering::Relaxed) & want.sizes;
            job.sizes.store(remaining | want.missing, Ordering::Relaxed);
            return;
        }
        let original = PICTURES.with_borrow_mut(|cache| cache.get(&key)?.original.clone());
        let epoch = engine.transcript_image_epoch(&want.session);
        let job = if let Some(original) = original {
            let sizes = Arc::new(AtomicU8::new(want.missing));
            decode_original(key.clone(), original, sizes.clone());
            Pending { request: None, epoch, sizes }
        } else {
            let Some(request) = engine.fetch_inline_picture(&want.session, &key.host, &key.path) else { return };
            Pending { request: Some(request), epoch, sizes: Arc::new(AtomicU8::new(want.sizes)) }
        };
        pending.insert(key, job);
    });
}

/// Return true only for an exact rendering. A mounted thumbnail remains
/// useful on eviction, but does not satisfy the viewer's demand.
fn resolve_picture(
    wanted: &mut HashMap<PictureKey, Wanted>,
    engine: &Engine,
    session: &str,
    key: PictureKey,
    item: &mut crate::MessageImage,
    size: u8,
) -> bool {
    let failure = FAILURES.with_borrow_mut(|failed| {
        let failure = *failed.get(&key)?;
        if failure.epoch.is_some() && engine.transcript_image_epoch(session) != failure.epoch {
            failed.remove(&key);
            return None;
        }
        Some(failure)
    });
    let cap = match size {
        TILE_SIZE => GALLERY_TILE_SIDE,
        INLINE_SIZE => INLINE_PICTURE_SIDE,
        _ => PICTURE_SIDE,
    };
    let exact = if let Some(failure) = failure {
        if !failure.keep_thumbnail || !item.loaded {
            item.loaded = false;
            item.failed = true;
            item.image = Default::default();
        }
        false
    } else {
        item.failed = false;
        let image = PICTURES.with_borrow_mut(|cache| cache.get(&key)?.frame(cap).cloned());
        if let Some(image) = image {
            item.loaded = true;
            item.image = image;
            true
        } else {
            false
        }
    };
    let rank = wanted.len();
    let want = wanted.entry(key).or_insert_with(|| Wanted { session: session.into(), rank, ..Default::default() });
    want.sizes |= size;
    if failure.is_none() && !exact && (!item.loaded || size == FULL_SIZE) {
        want.missing |= size;
    }
    exact
}

#[derive(Clone)]
struct Slot {
    pane: String,
    session: String,
    row: usize,
    block: usize,
    ticket: i32,
    at: usize,
    reference: slint::SharedString,
}

impl Slot {
    fn current(&self, app: &App, key: &PictureKey) -> Option<crate::MessageBlock> {
        let panes = app.pane_state.borrow();
        let pane = panes.iter().find(|p| p.id == self.pane && p.session == self.session)?;
        let engine = app.engine.borrow();
        if !key.current(&engine, &self.session) || !pane.pictures_current(&engine) { return None; }
        let block = pane.messages.row_data(self.row)?.blocks.row_data(self.block)?;
        (block.image_ticket == self.ticket && block.images.row_data(self.at)?.url == self.reference
            && block.image_paths.row_data(self.at)? == key.path.as_str()).then_some(block)
    }
}

// Widget geometry callbacks can run during a model mutation. Coalesce
// transitions and read only the final layout on the next UI turn.
pub(super) fn image_visible(ticket: i32, top: i32) {
    let changed = VISIBLE.with_borrow_mut(|seen| {
        if top >= 0 { seen.insert(ticket, top) != Some(top) } else { seen.remove(&ticket).is_some() }
    });
    if changed { viewport_changed(); }
}

pub(crate) fn viewport_changed() {
    if !RESYNC.replace(true) {
        slint::Timer::single_shot(Duration::ZERO, || {
            RESYNC.set(false);
            crate::with_window(|app, window| app.sync_pictures(window));
        });
    }
}

fn clear_pixels(images: &slint::ModelRc<crate::MessageImage>, at: usize, mut item: crate::MessageImage) {
    if item.loaded {
        item.loaded = false;
        item.image = Default::default();
        images.set_row_data(at, item);
    }
}

fn drain_waiting(engine: &mut Engine) {
    loop {
        let count = PENDING.with_borrow(HashMap::len);
        let next = WAITING.with_borrow_mut(|queue| {
            let viewer = queue.front()?.1.missing & FULL_SIZE != 0;
            if count >= INLINE_JOBS + usize::from(viewer) { return None; }
            queue.pop_front()
        });
        let Some((key, want)) = next else { break };
        queue_picture(engine, key, want, start_decode);
    }
}

fn schedule(engine: &mut Engine, wanted: HashMap<PictureKey, Wanted>, reset: bool) {
    if reset {
        cancel_unmounted(engine, &wanted);
        WAITING.with_borrow_mut(VecDeque::clear);
    }
    let mut needed: Vec<_> = wanted.into_iter().filter(|(_, want)| want.missing != 0).collect();
    needed.sort_unstable_by_key(|(_, want)| want.rank);
    for (key, want) in needed {
        if PENDING.with_borrow(|jobs| jobs.contains_key(&key)) {
            queue_picture(engine, key, want, start_decode);
        } else if want.missing & FULL_SIZE != 0 {
            WAITING.with_borrow_mut(|queue| queue.push_front((key, want)));
        } else {
            WAITING.with_borrow_mut(|queue| queue.push_back((key, want)));
        }
    }
    drain_waiting(engine);
}

impl App {
    /// Collect transport failures after all pane models have been restored.
    /// The ordinary download drain can run inside a transcript rebuild.
    pub(crate) fn settle_inline_pictures(&self, window: &AppWindow) {
        settle_pictures(self);
        if !window.global::<crate::ChatLook>().get_window_shown() {
            self.release_picture_pixels(window);
            return;
        }
        for key in SETTLED.take() {
            self.patch_picture(window, &key);
        }
    }

    fn release_picture_pixels(&self, window: &AppWindow) {
        cancel_unmounted(&mut self.engine.borrow_mut(), &HashMap::new());
        WAITING.with_borrow_mut(VecDeque::clear);
        MOUNTED.with_borrow_mut(HashMap::clear);
        VIEWING.take();
        navigation::set_completed_frame(None);
        let mut resume = false;
        for pane in self.pane_state.borrow().iter() {
            resume |= !pane.picture_rows().is_empty();
            pane.release_picture_pixels();
        }
        if navigation::lightbox_images(self, window).is_some() {
            let images = window.global::<crate::ReportBridge>().get_image_view_images();
            for (at, item) in images.iter().enumerate() {
                clear_pixels(&images, at, item);
            }
        }
        if resume { resume_when_shown(); }
    }

    /// Rebuild the index only on row, viewport or viewer changes. It holds
    /// coordinates and source tickets, never model or pixel references.
    pub(crate) fn sync_pictures(&self, window: &AppWindow) {
        settle_pictures(self);
        SETTLED.take();
        if !window.global::<crate::ChatLook>().get_window_shown() {
            self.release_picture_pixels(window);
            return;
        }
        RESUME.take();
        let mut wanted = HashMap::new();
        let mut mounted = HashMap::<PictureKey, Vec<Slot>>::new();
        let mut tickets = HashSet::new();
        let previous: HashSet<i32> = MOUNTED.with_borrow(|map| {
            map.values().flatten().map(|slot| slot.ticket).collect()
        });
        let have_failures = !FAILURES.with_borrow(HashMap::is_empty);
        let mut blocks = Vec::new();
        let engine = self.engine.borrow();
        for pane in self.pane_state.borrow().iter() {
            if !pane.pictures_current(&engine) { continue; }
            let Some(pairing) = engine.transcript_image_pairing(&pane.session) else { continue };
            let Some(host) = engine.transcript_image_host(&pane.session) else { continue };
            let anchor = if pane.report.reading_the_end() {
                pane.messages.row_count().saturating_sub(1)
            } else {
                pane.report.top.max(0) as usize
            };
            for &row in pane.picture_rows() {
                let Some(message) = pane.messages.row_data(row) else { continue };
                for (index, block) in message.blocks.iter().enumerate().filter(|(_, b)| b.kind == "images") {
                    tickets.insert(block.image_ticket);
                    let visible = VISIBLE.with_borrow(|seen| seen.get(&block.image_ticket) == Some(&pane.report.top));
                    let distance = anchor.abs_diff(row);
                    if !visible && distance > OVERSCAN_ROWS && !have_failures && !previous.contains(&block.image_ticket) {
                        continue;
                    }
                    blocks.push(((!visible, distance), pane.id.clone(), pane.session.clone(), host, pairing.clone(), row, index, block));
                }
            }
        }
        VISIBLE.with_borrow_mut(|seen| seen.retain(|ticket, _| tickets.contains(ticket)));
        blocks.sort_by_key(|b| b.0);
        let mut budget = MOUNTED_BYTES;
        let mut failed_mounts = HashSet::new();
        for ((offscreen, distance), pane, session, host, pairing, row, index, block) in blocks {
            let size = if block.gallery { TILE_SIZE } else { INLINE_SIZE };
            let side = (if block.gallery { GALLERY_TILE_SIDE } else { INLINE_PICTURE_SIDE }) as usize;
            let cost = 4 * side * side;
            for (at, item) in block.images.iter().enumerate() {
                if item.foreign { continue; }
                let Some(path) = block.image_paths.row_data(at).filter(|p| !p.is_empty()) else { continue };
                let key = PictureKey::new(&engine, &session, host, &pairing, path.to_string());
                if FAILURES.with_borrow(|failed| failed.contains_key(&key)) {
                    failed_mounts.insert(key.clone());
                }
                if (offscreen && distance > OVERSCAN_ROWS) || budget < cost {
                    clear_pixels(&block.images, at, item);
                    continue;
                }
                budget -= cost;
                mounted.entry(key.clone()).or_default().push(Slot {
                    pane: pane.clone(), session: session.clone(), row, block: index,
                    ticket: block.image_ticket, at, reference: item.url.clone(),
                });
                let mut next = item.clone();
                resolve_picture(&mut wanted, &engine, &session, key, &mut next, size);
                if item != next { block.images.set_row_data(at, next); }
            }
        }
        PICTURES.with_borrow_mut(|cache| cache.retain(|key, _| match &key.owner {
            Some((session, _)) => key.current(&engine, session),
            None => engine.has_transcript_image_pairing(&key.pairing),
        }));
        drop(engine);
        MOUNTED.set(mounted);
        self.sync_viewer(window, &mut wanted);
        FAILURES.with_borrow_mut(|failed| failed.retain(|key, _| failed_mounts.contains(key) || wanted.contains_key(key)));
        schedule(&mut self.engine.borrow_mut(), wanted, true);
    }

    fn picture_mounted(&self, key: &PictureKey) -> bool {
        if MOUNTED.with_borrow(|slots| slots.get(key).is_some_and(|slots| slots.iter().any(|slot| slot.current(self, key).is_some()))) {
            return true;
        }
        if !VIEWING.with_borrow(|view| view.as_ref() == Some(key))
            || !key.current(&self.engine.borrow(), &self.active_session())
        {
            return false;
        }
        crate::window().is_some_and(|w| navigation::lightbox_images(self, &w).is_some())
    }

    /// An arrival only inspects the slots indexed for this exact source.
    fn patch_picture(&self, window: &AppWindow, key: &PictureKey) {
        let mut wanted = HashMap::new();
        let slots = MOUNTED.with_borrow(|slots| slots.get(key).cloned().unwrap_or_default());
        for slot in slots {
            let Some(block) = slot.current(self, key) else { continue };
            let Some(item) = block.images.row_data(slot.at) else { continue };
            let size = if block.gallery { TILE_SIZE } else { INLINE_SIZE };
            let mut next = item.clone();
            resolve_picture(&mut wanted, &self.engine.borrow(), &slot.session, key.clone(), &mut next, size);
            if item != next { block.images.set_row_data(slot.at, next); }
        }
        if VIEWING.with_borrow(|view| view.as_ref() == Some(key)) {
            self.sync_viewer(window, &mut wanted);
        }
        schedule(&mut self.engine.borrow_mut(), wanted, false);
    }

    fn sync_viewer(&self, window: &AppWindow, wanted: &mut HashMap<PictureKey, Wanted>) {
        VIEWING.take();
        let Some(mut images) = navigation::lightbox_images(self, window) else { return };
        let report = window.global::<crate::ReportBridge>();
        let index = report.get_image_view_index();
        let session = self.active_session();
        let engine = self.engine.borrow();
        if let Some(item) = images.get_mut(index as usize)
            && let Some(host) = engine.transcript_image_host(&session)
            && let Some(pairing) = engine.transcript_image_pairing(&session)
            && let Some(path) = media_path(&item.url, Some(host))
        {
            let key = PictureKey::new(&engine, &session, host, &pairing, path);
            VIEWING.set(Some(key.clone()));
            if let Some(frame) = navigation::completed_frame(index)
                && !FAILURES.with_borrow(|failed| failed.contains_key(&key))
            {
                item.image = frame;
                item.loaded = true;
                item.failed = false;
            } else {
                let complete = resolve_picture(wanted, &engine, &session, key, item, FULL_SIZE);
                navigation::set_completed_frame(complete.then(|| (index, item.image.clone())));
            }
        }
        drop(engine);
        crate::model_sync::sync_model_rc(&report.get_image_view_images(), images, |m| report.set_image_view_images(m));
    }
}

/// The chat Host's media path, from a native reference or same-origin URL.
fn media_path(reference: &str, host: Option<&str>) -> Option<String> {
    let reference = reference.split('#').next()?;
    if let Some(asset) = clarp_core::media::media_asset_id(reference) {
        return Some(format!("/media/{asset}"));
    }
    let relative = reference.starts_with("/media/") || reference.starts_with("media/");
    let base = clarp_core::endpoint::normalize_base(url::Url::parse(host?).ok()?);
    let url = if relative {
        clarp_core::endpoint::resolve(&base, reference)?
    } else {
        url::Url::parse(reference).ok()?
    };
    let root = clarp_core::endpoint::resolve(&base, "/media/")?;
    let asset = url.path().strip_prefix(root.path())?;
    if !clarp_core::endpoint::same_origin(&url, &base) || asset.is_empty() {
        return None;
    }
    let path = format!("/media/{asset}");
    Some(match url.query() {
        Some(query) => format!("{path}?{query}"),
        None => path,
    })
}

/// The `![alt](url)` references a paragraph consists of, or None when it
/// holds anything else.
fn image_lines(paragraph: &str) -> Option<Vec<(String, String)>> {
    let mut found = Vec::new();
    for line in paragraph.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let rest = line.strip_prefix("![")?;
        let (alt, rest) = rest.split_once("](")?;
        let url = rest.strip_suffix(')')?;
        if url.contains(char::is_whitespace) {
            return None;
        }
        found.push((alt.to_owned(), url.to_owned()));
    }
    (!found.is_empty()).then_some(found)
}

// Parsing can precede folding, pane rebinding and even a workspace
// switch. Resolve pixels and request bytes only for the final mounted rows.
fn images_block(found: Vec<(String, String)>, host: Option<&str>, gallery: bool) -> crate::MessageBlock {
    let image_ticket = NEXT_TICKET.get().wrapping_add(1).max(1);
    NEXT_TICKET.set(image_ticket);
    let mut images = Vec::with_capacity(found.len());
    let mut paths = Vec::with_capacity(found.len());
    for (alt, reference) in found {
        let path = media_path(&reference, host);
        let foreign = path.is_none();
        paths.push(slint::SharedString::from(path.unwrap_or_default()));
        images.push(crate::MessageImage {
            url: reference.into(), alt: alt.into(), failed: foreign, foreign, ..Default::default()
        });
    }
    crate::MessageBlock {
        kind: "images".into(), image_ticket, gallery,
        images: slint::ModelRc::new(slint::VecModel::from(images)),
        image_paths: slint::ModelRc::new(slint::VecModel::from(paths)),
        ..crate::MessageBlock::default()
    }
}

/// A message block as the transcript draws it: a paragraph of image
/// references becomes an image (a single one) or a gallery, and a
/// clarp-gallery fence a gallery (iOS's MarkdownParser).
pub fn with_images(block: &clarp_engine::blocks::Block, literal: bool, _session: &str, host: Option<&str>) -> Vec<crate::MessageBlock> {
    use clarp_engine::blocks::Block;
    match block {
        Block::Code { language, text } if !literal && matches!(language.as_str(), "clarp-gallery" | "gallery") => {
            match image_lines(text) {
                Some(found) => vec![images_block(found, host, true)],
                None => vec![crate::view::message_block(block, literal)],
            }
        }
        Block::Prose(markdown) if !literal && markdown.contains("![") => {
            let mut out = Vec::new();
            let mut prose: Vec<&str> = Vec::new();
            for paragraph in markdown.split("\n\n") {
                match image_lines(paragraph) {
                    Some(found) => {
                        if !prose.is_empty() {
                            out.push(crate::view::message_block(&Block::Prose(prose.join("\n\n")), literal));
                            prose.clear();
                        }
                        let gallery = found.len() > 1;
                        out.push(images_block(found, host, gallery));
                    }
                    None => prose.push(paragraph),
                }
            }
            if !prose.is_empty() {
                out.push(crate::view::message_block(&Block::Prose(prose.join("\n\n")), literal));
            }
            out
        }
        _ => vec![crate::view::message_block(block, literal)],
    }
}

/// Force only reusable eviction, leaving mounted state intact.
#[cfg(feature = "e2e")]
pub(crate) fn evict_reusable_pictures() {
    PICTURES.with_borrow_mut(LruCache::clear);
}

/// Completed pictures observed by the frame-budget driver.
pub fn pictures_landed() -> u64 {
    PICTURES_LANDED.with(std::cell::Cell::get)
}

#[cfg(test)]
mod picture_tests {
    use super::*;

    const HOST: &str = "https://same.invalid";
    const SESSION: &str = "chat";

    fn offline() -> Engine {
        Engine::new(clarp_engine::Config {
            base_url: HOST.into(),
            token: "fixture".into(),
            settings: clarp_core::settings::Settings::in_memory(),
            workspace_store: None,
            keyring: false,
            transcript_cache: None,
            form_events: None,
        }, || {}).unwrap()
    }

    fn key(engine: &Engine) -> PictureKey {
        PictureKey {
            host: engine.base_url().into(),
            path: "/media/screenshot-1?revision=7".into(),
            owner: Some((SESSION.into(), String::new())),
            pairing: engine.transcript_image_pairing(SESSION).unwrap(),
        }
    }

    fn want(sizes: u8) -> Wanted {
        Wanted { session: SESSION.into(), sizes, missing: sizes, rank: 0 }
    }

    #[test]
    fn same_url_replacement_invalidates_both_the_picture_and_the_parsed_row() {
        let old = offline();
        let new = offline();
        let before = key(&old);
        let after = key(&new);
        assert!(before != after);
        let bytes = Arc::new(png(1200, 600));
        store_picture(before.clone(), bytes.clone(), render(&bytes, &AtomicU8::new(INLINE_SIZE)).unwrap());
        PICTURES.with_borrow_mut(|cache| {
            assert!(cache.contains_key(&before));
            assert!(!cache.contains_key(&after));
            let mut edited = before.clone();
            edited.path = "/media/screenshot-1?revision=8".into();
            assert!(!cache.contains_key(&edited));
            cache.clear();
        });

        let message = clarp_core::protocol::Message::from_json(serde_json::json!({
            "id":"same", "role":"assistant", "text":"![photo](/media/screenshot-1?revision=7)"
        }).as_object().unwrap());
        let rows = clarp_core::presentation::present(&[message], &mut Default::default(), None).rows;
        let mut cache = crate::view::RowCache::default();
        let build = |cache: &mut crate::view::RowCache, engine: &Engine, session: &str| {
            let source = Some((engine.base_url(), engine.transcript_image_pairing(session)));
            cache.rows(&rows, false, &Default::default(), session, source, None)[0]
                .blocks.row_data(0).unwrap().images
        };
        let previous = build(&mut cache, &old, SESSION);
        let mut item = previous.row_data(0).unwrap();
        item.loaded = true;
        previous.set_row_data(0, item);
        assert!(build(&mut cache, &old, SESSION).row_data(0).unwrap().loaded);
        let revision = cache.image_revision;
        assert!(!cache.images_current(&new, SESSION));
        assert!(!build(&mut cache, &new, SESSION).row_data(0).unwrap().loaded);
        assert_ne!(cache.image_revision, revision);
        assert!(!cache.images_current(&new, "other"));
        build(&mut cache, &new, "other");
        assert_eq!(cache.built, 3);
    }

    #[test]
    fn a_tap_promotes_one_pending_request_and_abandonment_cannot_steal_its_replacement() {
        let mut engine = offline();
        let key = key(&engine);
        queue_picture(&mut engine, key.clone(), want(TILE_SIZE), |_, _, _| panic!("cold"));
        let ticket = PENDING.with_borrow(|jobs| jobs[&key].sizes.clone());
        queue_picture(&mut engine, key.clone(), want(TILE_SIZE | FULL_SIZE), |_, _, _| panic!("already fetching"));
        PENDING.with_borrow(|jobs| {
            assert_eq!(jobs.len(), 1);
            assert!(Arc::ptr_eq(&jobs[&key].sizes, &ticket));
            assert_eq!(ticket.load(Ordering::Relaxed), TILE_SIZE | FULL_SIZE);
            engine.abandon_transcript_image(jobs[&key].request.as_ref().unwrap());
        });
        settle_requests(&mut engine);
        assert!(PENDING.with_borrow(HashMap::is_empty));
        assert!(!PICTURES.with_borrow(|cache| cache.contains_key(&key)));
        queue_picture(&mut engine, key.clone(), want(INLINE_SIZE), |_, _, _| panic!("cold again"));
        assert!(!finish_job(&key, &ticket));
        let next = PENDING.with_borrow(|jobs| jobs[&key].sizes.clone());
        cancel_unmounted(&mut engine, &HashMap::new());
        assert_eq!(next.load(Ordering::Relaxed), 0);
        assert!(!finish_job(&key, &next));
    }

    #[test]
    fn repeated_warm_taps_launch_one_upgrade_without_another_get_or_a_larger_tile() {
        let mut engine = offline();
        let key = key(&engine);
        let bytes = Arc::new(png(2400, 1200));
        let thumb = render(&bytes, &AtomicU8::new(TILE_SIZE)).unwrap();
        store_picture(key.clone(), bytes.clone(), thumb);
        let mut starts = Vec::new();
        for _ in 0..3 {
            queue_picture(&mut engine, key.clone(), want(FULL_SIZE), |_, original, sizes| {
                assert!(Arc::ptr_eq(&original, &bytes));
                starts.push(sizes);
            });
        }
        assert_eq!(starts.len(), 1);
        assert!(PENDING.with_borrow(|jobs| jobs[&key].request.is_none()));
        let sizes = starts.pop().unwrap();
        assert_eq!(sizes.load(Ordering::Relaxed), FULL_SIZE);
        let full = render(&bytes, &sizes).unwrap();
        assert!(finish_job(&key, &sizes));
        store_picture(key.clone(), bytes.clone(), full);
        let mut wanted = HashMap::new();
        for (size, width) in [(FULL_SIZE, PICTURE_SIDE), (TILE_SIZE, GALLERY_TILE_SIDE)] {
            let mut item = crate::MessageImage::default();
            resolve_picture(&mut wanted, &engine, SESSION, key.clone(), &mut item, size);
            assert!(item.loaded && !item.failed);
            assert_eq!(item.image.size().width, width);
        }
        assert_eq!(wanted[&key].missing, 0);
        PICTURES.with_borrow_mut(|cache| {
            let picture = cache.remove(&key).unwrap();
            assert_eq!(picture.bytes(), bytes.capacity() + 4 * (400 * 200 + 2048 * 1024));
        });
    }

    #[test]
    fn a_cold_gallery_and_viewer_share_one_native_frame_and_the_budget_includes_encoded_capacity() {
        let engine = offline();
        let key = key(&engine);
        let mut bytes = png(640, 320);
        bytes.reserve_exact(PICTURES_MAX_BYTES);
        let decoded = render(&bytes, &AtomicU8::new(TILE_SIZE | INLINE_SIZE | FULL_SIZE)).unwrap();
        assert_eq!(decoded.frames.len(), 2);
        store_picture(key.clone(), Arc::new(bytes), decoded);
        let Some(loaded) = PICTURES.with_borrow_mut(|cache| cache.remove(&key)) else { panic!("missing") };
        assert!(loaded.original.is_none());
        assert_eq!(loaded.bytes(), 4 * (400 * 200 + 640 * 320));
        assert!(loaded.frame(INLINE_PICTURE_SIDE) == loaded.frame(PICTURE_SIDE));
    }

    #[test]
    fn inline_paths_keep_the_base_and_query_but_not_the_fragment() {
        let host = Some("https://same.invalid/pod");
        for reference in ["/media/a?x=1%202#left", "media/a?x=1%202#right", "https://same.invalid/pod/media/a?x=1%202"] {
            assert_eq!(media_path(reference, host).as_deref(), Some("/media/a?x=1%202"));
        }
        assert_eq!(media_path("pod-media://asset/asset_a#one", host), media_path("/media/asset_a", host));
        for reference in ["/media/", "/media/../outside", "media/%2e%2e/b", "https://same.invalid/media/a", "https://else.invalid/pod/media/a"] {
            assert!(media_path(reference, host).is_none(), "{reference}");
        }
    }

    #[test]
    fn published_assets_share_across_chats_but_other_paths_revalidate() {
        let engine = offline();
        let pairing = engine.transcript_image_pairing(SESSION).unwrap();
        let make = |session, path: &str| PictureKey::new(&engine, session, HOST, &pairing, path.into());
        assert!(make("one", "/media/asset_abc") == make("two", "/media/asset_abc"));
        assert!(make("one", "/media/other") != make("two", "/media/other"));
        assert!(make("one", "/media/asset_abc?v=2") != make("two", "/media/asset_abc?v=2"));
    }

    #[test]
    fn a_batch_of_refusals_outlives_pixel_eviction() {
        let engine = offline();
        let keys: Vec<_> = (0..=PICTURES_CAP).map(|i| PictureKey {
            path: format!("/media/gone?item={i}"), ..key(&engine)
        }).collect();
        for key in &keys {
            fail(key.clone(), Failure { epoch: Some(0), keep_thumbnail: false });
        }
        PICTURES.with_borrow_mut(LruCache::clear);
        let mut wanted = HashMap::new();
        for key in &keys {
            for size in [TILE_SIZE, FULL_SIZE] {
                let mut item = crate::MessageImage { loaded: true, ..Default::default() };
                resolve_picture(&mut wanted, &engine, SESSION, key.clone(), &mut item, size);
                assert!(item.failed && !item.loaded);
                assert_eq!(wanted[key].missing, 0);
            }
        }
        FAILURES.with_borrow_mut(HashMap::clear);
    }

    #[test]
    fn rapid_gallery_steps_bound_reads_and_prioritize_the_selected_slot() {
        let mut engine = offline();
        let keys: Vec<_> = (0..12).map(|i| PictureKey {
            path: format!("/media/thumb-{i}"), ..key(&engine)
        }).collect();
        let demand = |selected: usize| keys.iter().enumerate().map(|(i, key)| {
            let sizes = if i == selected { TILE_SIZE | FULL_SIZE } else { TILE_SIZE };
            (key.clone(), want(sizes))
        }).collect();
        schedule(&mut engine, demand(0), true);
        assert!(PENDING.with_borrow(|jobs| jobs.contains_key(&keys[0])));
        for index in 1..keys.len() {
            schedule(&mut engine, demand(index), true);
            assert!(PENDING.with_borrow(HashMap::len) <= INLINE_JOBS + 1);
            assert!(PENDING.with_borrow(|jobs| jobs.contains_key(&keys[index]))
                || WAITING.with_borrow(|queue| queue.front().is_some_and(|(key, _)| *key == keys[index])));
        }
        schedule(&mut engine, HashMap::new(), true);
        assert!(PENDING.with_borrow(HashMap::is_empty));
        assert!(WAITING.with_borrow(VecDeque::is_empty));
    }

    #[test]
    fn cancelled_decodes_release_the_waiting_original_before_the_worker_is_free() {
        let mut engine = offline();
        let key = key(&engine);
        let sizes = Arc::new(AtomicU8::new(INLINE_SIZE));
        let original = Arc::new(vec![1, 2, 3]);
        PENDING.with_borrow_mut(|jobs| jobs.insert(key.clone(), Pending {
            request: None, epoch: Some(0), sizes: sizes.clone(),
        }));
        DECODING.set(true);
        start_decode(key, original.clone(), sizes);
        assert!(Arc::strong_count(&original) > 1);
        cancel_unmounted(&mut engine, &HashMap::new());
        assert_eq!(Arc::strong_count(&original), 1);
        assert!(DECODES.with_borrow(VecDeque::is_empty));
        DECODING.set(false);
    }

    #[test]
    fn only_transport_errors_retry_on_a_later_live_epoch() {
        let engine = offline();
        let key = key(&engine);
        let mut item = crate::MessageImage::default();
        for (failed_at, retry) in [(None, false), (Some(0), false), (Some(1), true)] {
            fail(key.clone(), Failure {
                epoch: failed_at, keep_thumbnail: false,
            });
            let mut wanted = HashMap::new();
            resolve_picture(&mut wanted, &engine, SESSION, key.clone(), &mut item, INLINE_SIZE);
            assert_eq!(wanted[&key].missing != 0, retry);
            assert_eq!(item.failed, !retry);
        }
    }

    #[test]
    fn a_refusal_clears_even_an_already_displayed_thumbnail() {
        let engine = offline();
        let key = key(&engine);
        let mut item = crate::MessageImage {
            loaded: true,
            image: slint::Image::from_rgba8(picture_pixels(&png(120, 60)).unwrap()),
            ..Default::default()
        };
        for keep_thumbnail in [true, false] {
            fail(key.clone(), Failure {
                epoch: Some(0), keep_thumbnail,
            });
            let mut wanted = HashMap::new();
            resolve_picture(&mut wanted, &engine, SESSION, key.clone(), &mut item, FULL_SIZE);
            assert_eq!(item.loaded, keep_thumbnail);
            assert_eq!(item.failed, !keep_thumbnail);
            assert_eq!(item.image.size().width, if keep_thumbnail { 120 } else { 0 });
            assert_eq!(wanted[&key].missing, 0);
        }
        PICTURES.with_borrow_mut(LruCache::clear);
    }

    #[test]
    fn a_late_tap_joins_the_decoder_until_delivery_then_requests_only_missing_pixels() {
        let mut engine = offline();
        let key = key(&engine);
        let original = Arc::new(png(1200, 600));
        let sizes = Arc::new(AtomicU8::new(INLINE_SIZE));
        let thumb = render(&original, &sizes).unwrap();
        // The worker has already read its mask, but the UI event is pending.
        PENDING.with_borrow_mut(|jobs| jobs.insert(key.clone(), Pending {
            request: None, epoch: Some(0), sizes: sizes.clone(),
        }));
        queue_picture(&mut engine, key.clone(), want(INLINE_SIZE | FULL_SIZE), |_, _, _| panic!("still decoding"));
        assert_eq!(sizes.load(Ordering::Relaxed), INLINE_SIZE | FULL_SIZE);
        assert!(finish_job(&key, &sizes));
        store_picture(key.clone(), original.clone(), thumb);
        let mut wanted = HashMap::new();
        let mut item = crate::MessageImage::default();
        for size in [INLINE_SIZE, FULL_SIZE] {
            resolve_picture(&mut wanted, &engine, SESSION, key.clone(), &mut item, size);
        }
        assert_eq!(wanted[&key].missing, FULL_SIZE);
        let mut starts = 0;
        queue_picture(&mut engine, key.clone(), wanted.remove(&key).unwrap(), |_, bytes, sizes| {
            assert!(Arc::ptr_eq(&original, &bytes));
            assert_eq!(sizes.load(Ordering::Relaxed), FULL_SIZE);
            starts += 1;
        });
        assert_eq!(starts, 1);
        cancel_unmounted(&mut engine, &HashMap::new());
        PICTURES.with_borrow_mut(LruCache::clear);
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        image::RgbImage::new(width, height)
            .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
            .expect("encodes");
        bytes
    }

    #[test]
    fn a_large_picture_is_kept_at_most_picture_side_and_a_small_one_whole() {
        let big = picture_pixels(&png(3840, 2160)).expect("decodes");
        assert_eq!((big.width(), big.height()), (PICTURE_SIDE, 1152));
        let small = picture_pixels(&png(400, 240)).expect("decodes");
        assert_eq!((small.width(), small.height()), (400, 240));
        assert!(picture_pixels(b"not an image").is_err());
    }

    #[test]
    fn gallery_and_inline_caps_downsample_4k_to_display_pixels() {
        let bytes = png(3840, 2160);
        let (tile, downscaled) = super::picture_pixels_capped(&bytes, super::GALLERY_TILE_SIDE).expect("decodes");
        assert!(downscaled);
        assert_eq!((tile.width(), tile.height()), (super::GALLERY_TILE_SIDE, 225));
        let (inline, downscaled) = super::picture_pixels_capped(&bytes, super::INLINE_PICTURE_SIDE).expect("decodes");
        assert!(downscaled);
        assert_eq!((inline.width(), inline.height()), (super::INLINE_PICTURE_SIDE, 540));
        let (small, downscaled) = super::picture_pixels_capped(&png(320, 200), super::GALLERY_TILE_SIDE).expect("decodes");
        assert!(!downscaled);
        assert_eq!((small.width(), small.height()), (320, 200));
    }
}

