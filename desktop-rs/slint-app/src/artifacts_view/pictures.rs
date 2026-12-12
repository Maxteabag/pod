//! Mounted transcript pictures and the full-screen viewer share one download
//! per media pairing and path. Only display-sized pixels enter Slint models.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, atomic::{AtomicU8, Ordering}};

use clarp_engine::{MediaPairing, TranscriptImageReply, TranscriptImageRequest};

use super::*;
use crate::{App, model_sync::LruCache};

#[derive(Clone, PartialEq, Eq, Hash)]
struct PictureKey {
    pairing: MediaPairing,
    host: String,
    path: String,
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

/// One picture decodes at a time: a 4K one needs ~25 MB while it is made,
/// and six landing together held 300 MB at once.
static DECODING: std::sync::Mutex<()> = std::sync::Mutex::new(());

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

enum Picture {
    Ready(Loaded),
    // A transport error retries once the issuing connection turns live.
    // Undecodable data does not retry on a connection change alone.
    Failed { epoch: Option<u64>, keep_thumbnail: bool },
}

impl Picture {
    fn bytes(&self) -> usize {
        match self {
            Self::Ready(loaded) => loaded.bytes(),
            Self::Failed { .. } => 0,
        }
    }
}

struct Pending {
    request: Option<TranscriptImageRequest>,
    epoch: Option<u64>,
    // Also the identity of this job, through UI delivery. Zero cancels it.
    sizes: Arc<AtomicU8>,
}

thread_local! {
    static PICTURES: RefCell<LruCache<PictureKey, Picture>> = RefCell::new(LruCache::new(PICTURES_CAP));
    static PENDING: RefCell<HashMap<PictureKey, Pending>> = RefCell::default();
    static RESUME: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
    static PICTURES_LANDED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Posters and transcript images share the serial decoder and memory trim.
fn on_decoder<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
    landed: impl FnOnce(T) + Send + 'static,
) {
    crate::platform::runtime::handle().spawn_blocking(move || {
        let pixels = {
            let _one = DECODING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let pixels = work();
            give_back_freed_memory();
            pixels
        };
        if let Err(error) = slint::invoke_from_event_loop(move || landed(pixels)) {
            eprintln!("clarp-slint: dropped a decoded picture: {error}");
        }
    });
}

pub(super) fn decode(
    bytes: Vec<u8>,
    max_side: u32,
    landed: impl FnOnce(Result<(Pixels, bool), String>) + Send + 'static,
) {
    on_decoder(move || picture_pixels_capped(&bytes, max_side), landed);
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
    if let Some(app) = crate::app() && !PENDING.with_borrow(HashMap::is_empty) {
        cancel_unmounted(&mut app.engine.borrow_mut(), &HashMap::new());
        resume_when_shown();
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
    let decoded = image::load_from_memory(bytes).map_err(|e| e.to_string())?;
    let native_side = decoded.width().max(decoded.height());
    let mut frames = Vec::new();
    for (bit, side) in SIZES {
        if sizes.load(Ordering::Relaxed) & bit == 0 {
            continue;
        }
        if native_side <= side {
            frames.push((native_side, pixels(decoded)));
            break;
        }
        frames.push((side, pixels(decoded.thumbnail(side, side))));
    }
    Ok(Decoded { native_side, frames })
}

fn start_decode(key: PictureKey, original: Original, sizes: Arc<AtomicU8>) {
    let demand = sizes.clone();
    on_decoder(
        move || {
            if demand.load(Ordering::Relaxed) == 0 {
                return None;
            }
            Some((render(&original, &demand), original))
        },
        move |result| {
            if let Some((decoded, original)) = result {
                picture_landed(key, sizes, original, decoded);
            }
        },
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
                TranscriptImageReply::Abandoned => false,
                TranscriptImageReply::Received(Ok(bytes)) => {
                    job.request = None;
                    start_decode(key.clone(), Arc::new(bytes), job.sizes.clone());
                    true
                }
                TranscriptImageReply::Received(Err(_)) => {
                    let keep_thumbnail = matches!(status, Some(0 | 408 | 429 | 500..=599));
                    let failed = Picture::Failed { epoch: job.epoch, keep_thumbnail };
                    PICTURES.with_borrow_mut(|cache| cache.insert(key.clone(), failed));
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
    let mut mounted = false;
    app.visit_picture_blocks(|_, host, pairing, block| {
        if !mounted && key.pairing == *pairing && key.host == host {
            mounted = block.images.iter().any(|item| crate::artifacts_view::matches_media_path(&item.url, host, &key.path));
        }
    });
    if !mounted || !window.global::<crate::ChatLook>().get_window_shown() {
        return;
    }
    match decoded {
        Ok(decoded) => store_picture(key.clone(), original, decoded),
        Err(_) => PICTURES.with_borrow_mut(|cache| {
            cache.insert(key.clone(), Picture::Failed { epoch: None, keep_thumbnail: false });
        }),
    }
    PICTURES_LANDED.with(|landed| landed.set(landed.get() + 1));
    // This also notices demand added after render's final size check.
    app.refresh_picture_panes(&window, Some(&key));
}

fn store_picture(key: PictureKey, original: Original, decoded: Decoded) {
    PICTURES.with_borrow_mut(|cache| {
        // Merge only renderings of the very same allocation. A new GET
        // replaces all variants, even at the same URL and dimensions.
        let mut loaded = match cache.remove(&key) {
            Some(Picture::Ready(loaded)) if loaded.original.as_ref().is_some_and(|o| Arc::ptr_eq(o, &original)) => loaded,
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
        cache.insert(key.clone(), Picture::Ready(loaded));
        cache.evict_to_budget(PICTURES_MAX_BYTES, &key, Picture::bytes, |_| true);
    });
}

#[derive(Default)]
struct Wanted {
    session: String,
    sizes: u8,
    missing: u8,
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
}

fn queue_picture(
    engine: &mut Engine,
    key: PictureKey,
    want: Wanted,
    decode_original: impl FnOnce(PictureKey, Original, Arc<AtomicU8>),
) {
    if want.missing == 0 || engine.transcript_image_pairing(&want.session).as_ref() != Some(&key.pairing)
        || engine.transcript_image_host(&want.session) != Some(key.host.as_str())
    {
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
        let original = PICTURES.with_borrow_mut(|cache| match cache.get(&key)? {
            Picture::Ready(loaded) => loaded.original.clone(),
            Picture::Failed { .. } => None,
        });
        let epoch = engine.transcript_image_epoch(&want.session);
        let job = if let Some(original) = original {
            let sizes = Arc::new(AtomicU8::new(want.missing));
            decode_original(key.clone(), original, sizes.clone());
            Pending { request: None, epoch, sizes }
        } else {
            let Some(request) = engine.fetch_transcript_image(&want.session, &key.host, &key.path) else { return };
            Pending { request: Some(request), epoch, sizes: Arc::new(AtomicU8::new(want.sizes)) }
        };
        pending.insert(key, job);
    });
}

/// Resolve an actual display slot. A cache eviction need not blank an
/// already mounted thumbnail. The viewer starts with that thumbnail but
/// still asks for its own size.
fn resolve_picture(
    wanted: &mut HashMap<PictureKey, Wanted>,
    engine: &Engine,
    session: &str,
    key: PictureKey,
    item: &mut crate::MessageImage,
    size: u8,
) {
    let cap = match size {
        TILE_SIZE => GALLERY_TILE_SIDE,
        INLINE_SIZE => INLINE_PICTURE_SIDE,
        _ => PICTURE_SIDE,
    };
    let missing = PICTURES.with_borrow_mut(|cache| {
        match cache.get(&key) {
            Some(Picture::Failed { epoch: Some(epoch), .. }) if engine.transcript_image_epoch(session) != Some(*epoch) => {
                cache.remove(&key);
            }
            Some(Picture::Failed { keep_thumbnail: true, .. }) if item.loaded => return false,
            Some(Picture::Failed { .. }) => {
                item.loaded = false;
                item.failed = true;
                item.image = Default::default();
                return false;
            }
            Some(Picture::Ready(loaded)) => {
                if let Some(image) = loaded.frame(cap) {
                    item.loaded = true;
                    item.failed = false;
                    item.image = image.clone();
                    return false;
                }
            }
            _ => {}
        }
        item.failed = false;
        !item.loaded || size == FULL_SIZE
    });
    let want = wanted.entry(key).or_insert_with(|| Wanted { session: session.into(), ..Default::default() });
    want.sizes |= size;
    if missing {
        want.missing |= size;
    }
}

impl App {
    /// The final mounted rows, including each visible split, own the jobs.
    /// Never keep UI models in the cache or in a worker callback.
    pub(crate) fn sync_pictures(&self, window: &AppWindow) {
        self.refresh_picture_panes(window, None);
    }

    /// A worker completion only visits its own connection and path. It
    /// must neither touch the other LRU entries nor restart unrelated work.
    fn refresh_picture_panes(&self, window: &AppWindow, delivered: Option<&PictureKey>) {
        let mut wanted = HashMap::new();
        let shown = window.global::<crate::ChatLook>().get_window_shown();
        if shown {
            RESUME.take();
            let engine = self.engine.borrow();
            self.visit_picture_blocks(|session, host, pairing, block| {
                if delivered.is_some_and(|key| key.pairing != *pairing || key.host != host) {
                    return;
                }
                let size = if block.gallery { TILE_SIZE } else { INLINE_SIZE };
                for (at, item) in block.images.iter().enumerate() {
                    let Some(path) = media_path(&item.url, Some(host)) else { continue };
                    if delivered.is_some_and(|key| key.path != path) {
                        continue;
                    }
                    let key = PictureKey { pairing: pairing.clone(), host: host.into(), path };
                    let mut next = item.clone();
                    resolve_picture(&mut wanted, &engine, session, key, &mut next, size);
                    if item != next {
                        block.images.set_row_data(at, next);
                    }
                }
            });
        } else {
            let mut waiting = !PENDING.with_borrow(HashMap::is_empty);
            self.visit_picture_blocks(|_, _, _, block| {
                waiting = waiting || block.images.iter().any(|item| !item.failed && !item.loaded);
            });
            if waiting {
                resume_when_shown();
            }
        }
        // Validate even while occluded, so a lost pairing closes the viewer
        // before the window can become visible again.
        if let Some(mut images) = navigation::lightbox_images(self, window) && shown {
            let report = window.global::<crate::ReportBridge>();
            let session = self.active_session();
            let engine = self.engine.borrow();
            let mut update = delivered.is_none();
            if let Some(item) = images.get_mut(report.get_image_view_index() as usize)
                && let Some(host) = engine.transcript_image_host(&session)
                && let Some(pairing) = engine.transcript_image_pairing(&session)
                && let Some(path) = media_path(&item.url, Some(host))
            {
                let key = PictureKey { pairing, host: host.into(), path };
                if delivered.is_none_or(|landed| *landed == key) {
                    resolve_picture(&mut wanted, &engine, &session, key, item, FULL_SIZE);
                    update = true;
                }
            }
            // Moving releases the previous full-size frame. Other gallery
            // slots carry only the transcript's existing thumbnails.
            if update {
                crate::model_sync::sync_model_rc(&report.get_image_view_images(), images, |m| report.set_image_view_images(m));
            }
        }
        let mut engine = self.engine.borrow_mut();
        if delivered.is_none() {
            cancel_unmounted(&mut engine, &wanted);
            // A chat switch drops outstanding work, but returning to the same
            // authenticated connection should still hit its completed LRU.
            PICTURES.with_borrow_mut(|cache| cache.retain(|key, _| engine.has_transcript_image_pairing(&key.pairing)));
        }
        for (key, want) in wanted {
            queue_picture(&mut engine, key, want, start_decode);
        }
    }
}

/// Whether `reference` on `host` resolves to `path` (for O(1) in-place image
/// patching when a decoded picture lands).
pub(crate) fn matches_media_path(reference: &str, host: &str, path: &str) -> bool {
    media_path(reference, Some(host)).as_deref() == Some(path)
}

/// The chat Host's media path, from a native reference or same-origin URL.
fn media_path(reference: &str, host: Option<&str>) -> Option<String> {
    if let Some(asset) = clarp_core::media::media_asset_id(reference) {
        return Some(format!("/media/{asset}"));
    }
    if reference.starts_with("/media/") {
        return Some(reference.to_owned());
    }
    if reference.starts_with("media/") {
        return Some(format!("/{reference}"));
    }
    let base = clarp_core::endpoint::normalize_base(url::Url::parse(host?).ok()?);
    let url = url::Url::parse(reference).ok()?;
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
fn message_image(alt: &str, reference: &str, host: Option<&str>) -> crate::MessageImage {
    let foreign = media_path(reference, host).is_none();
    crate::MessageImage {
        url: reference.into(), alt: alt.into(), failed: foreign, foreign, ..Default::default()
    }
}

fn images_block(images: Vec<crate::MessageImage>, gallery: bool) -> crate::MessageBlock {
    crate::MessageBlock { kind: "images".into(), images: slint::ModelRc::new(slint::VecModel::from(images)), gallery, ..crate::MessageBlock::default() }
}

/// A message block as the transcript draws it: a paragraph of image
/// references becomes an image (a single one) or a gallery, and a
/// clarp-gallery fence a gallery (iOS's MarkdownParser).
pub fn with_images(block: &clarp_engine::blocks::Block, literal: bool, _session: &str, host: Option<&str>) -> Vec<crate::MessageBlock> {
    use clarp_engine::blocks::Block;
    match block {
        Block::Code { language, text } if !literal && matches!(language.as_str(), "clarp-gallery" | "gallery") => {
            match image_lines(text) {
                Some(found) => vec![images_block(
                    found.iter().map(|(a, u)| message_image(a, u, host)).collect(),
                    true,
                )],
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
                        out.push(images_block(
                            found.iter().map(|(a, u)| message_image(a, u, host)).collect(),
                            gallery,
                        ));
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
            pairing: engine.transcript_image_pairing(SESSION).unwrap(),
        }
    }

    fn want(sizes: u8) -> Wanted {
        Wanted { session: SESSION.into(), sizes, missing: sizes }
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
        let Some(Picture::Ready(loaded)) = PICTURES.with_borrow_mut(|cache| cache.remove(&key)) else { panic!("missing") };
        assert!(loaded.original.is_none());
        assert_eq!(loaded.bytes(), 4 * (400 * 200 + 640 * 320));
        assert!(loaded.frame(INLINE_PICTURE_SIDE) == loaded.frame(PICTURE_SIDE));
    }

    #[test]
    fn only_transport_errors_retry_on_a_later_live_epoch() {
        let engine = offline();
        let key = key(&engine);
        let mut item = crate::MessageImage::default();
        for (failed_at, retry) in [(None, false), (Some(0), false), (Some(1), true)] {
            PICTURES.with_borrow_mut(|cache| cache.insert(key.clone(), Picture::Failed {
                epoch: failed_at, keep_thumbnail: false,
            }));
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
            PICTURES.with_borrow_mut(|cache| cache.insert(key.clone(), Picture::Failed {
                epoch: Some(0), keep_thumbnail,
            }));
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

