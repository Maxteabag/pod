//! Agent portraits with the active silhouette, at exactly the device pixels they
//! cover (the size setting × the interface and monitor scale), with soft
//! edges made here, because the software renderer neither smooths a
//! scaled image nor clips round. Each size is made once from the Host's
//! portrait on the decoder thread and cached beside it on disk, so a usual
//! launch decodes small files only. The rings round avatars (an initial's
//! outline, a status) are soft masks made the same way, coloured by the
//! theme in Slint.

mod rows;
#[cfg(test)]
mod tests;
pub(crate) use rows::{List, Rows};

use std::cell::RefCell;
use std::collections::HashSet;
use std::num::NonZeroUsize;
use std::path::PathBuf;

use beauty_compiler::geometry::{PORTRAIT_COMPACT, PORTRAIT_ROW};
use beauty_compiler::grammar::Avatar;
use clarp_core::media::{avatar_corner_ratio, device_side, sized_portrait_path};
use clarp_engine::{Change, PortraitFiles};
use clru::CLruCache;
use slint::ComponentHandle;

use crate::model_sync::LruCache;
use crate::{App, AppWindow, AvatarArt};

/// History retained in addition to the pictures already held by current rows.
const IMAGES_CAP: usize = 768;
const RINGS_CAP: usize = 64;
const SPINNERS_CAP: usize = 192;

/// The avatar sizes, in logical pixels: an explorer row, a compact row,
/// and the profile header.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sizes {
    pub row: f32,
    pub compact: f32,
    pub card: f32,
}

/// The size setting's choices (`appearance/avatarSize`), smallest first,
/// with their labels and sizes; medium is the default.
pub const CHOICES: &[(&str, &str, Sizes)] = &[
    ("small", "Small", Sizes { row: 36.0, compact: 28.0, card: 34.0 }),
    ("medium", "Medium", Sizes { row: PORTRAIT_ROW, compact: PORTRAIT_COMPACT, card: 40.0 }),
    ("large", "Large", Sizes { row: 60.0, compact: 48.0, card: 48.0 }),
];
const DEFAULT: usize = 1;

fn choice(app: &App) -> usize {
    let settings = app.engine.borrow();
    let id = settings.settings().get("appearance/avatarSize").and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default();
    CHOICES.iter().position(|(c, _, _)| *c == id).unwrap_or(DEFAULT)
}

pub fn sizes(app: &App) -> Sizes {
    CHOICES[choice(app)].2
}

pub fn current(app: &App) -> &'static str {
    CHOICES[choice(app)].0
}

/// Chooses a size by id (Ctrl+K), or the next (`delta` 1) or previous one.
pub fn set(app: &App, window: &AppWindow, id: Option<&str>, delta: i32) {
    let index = match id {
        Some(id) => match CHOICES.iter().position(|(c, _, _)| *c == id) {
            Some(index) => index,
            None => {
                eprintln!("clarp-slint: no avatar size {id}");
                return;
            }
        },
        None => (choice(app) as i32 + delta).rem_euclid(CHOICES.len() as i32) as usize,
    };
    app.engine.borrow_mut().settings_mut().set("appearance/avatarSize", CHOICES[index].0);
    apply(app, window);
    refresh_for_portraits("avatar size changed".into());
}

/// Shows the chosen sizes and makes the rings (at startup and on a change).
pub fn apply(app: &App, window: &AppWindow) {
    let sizes = sizes(app);
    let art = window.global::<AvatarArt>();
    art.set_corner_ratio(avatar_corner_ratio(SHAPE.get()));
    art.set_device_scale(window.window().scale_factor());
    if (art.get_row() - sizes.row).abs() > f32::EPSILON {
        art.set_row(sizes.row);
    }
    if (art.get_compact() - sizes.compact).abs() > f32::EPSILON {
        art.set_compact(sizes.compact);
        app.refit_compact_sidebar(window);
    }
    if (art.get_card() - sizes.card).abs() > f32::EPSILON {
        art.set_card(sizes.card);
    }
    art.on_ring(|size, stroke, _| ring(size, stroke));
    art.on_spinner(|size, step, _| spinner(size, step));
}

/// Releases fallback portrait, ring, and spinner caches when the window is
/// hidden or occluded; they rebuild lazily on the next visible frame.
pub(crate) fn trim_caches() {
    STATE.with(|s| {
        let mut state = s.borrow_mut();
        state.latest.clear();
        state.rings.clear();
        state.spinners.clear();
    });
}

/// The interface or the monitor scale changed, or the explorer turned
/// compact: rings and portraits are made again for the new device size.
pub fn remake() {
    let Some(window) = crate::window() else { return };
    let art = window.global::<AvatarArt>();
    art.set_corner_ratio(avatar_corner_ratio(SHAPE.get()));
    art.set_device_scale(window.window().scale_factor());
    art.set_revision(art.get_revision() + 1);
    // After the scale change is handled, not inside it.
    slint::Timer::single_shot(std::time::Duration::ZERO, || refresh_for_portraits("avatar device size changed".into()));
}

fn scale() -> f32 {
    crate::window().map_or(1.0, |w| w.window().scale_factor())
}

struct State {
    displayed: rows::Displayed,
    /// Shaped portraits by their sized file's key (bounded LRU).
    images: LruCache<String, slint::Image>,
    /// The latest one made for each portrait, by its sources: shown
    /// (scaled) while the new size is being made, not the initial.
    latest: CLruCache<String, slint::Image>,
    /// Portraits the decoder has and has not delivered yet.
    decoding: HashSet<String>,
    /// Of those, the ones a list asked for: their arrival refreshes it.
    wanted: HashSet<String>,
    /// The paced refresh for arrived portraits is running (`portraits_due`).
    due: bool,
    /// Soft rings by (device side, stroke in hundredths of a pixel).
    rings: LruCache<(u32, u32), slint::Image>,
    /// Cached 10-dot spinner masks by (device side, step 0..10).
    spinners: LruCache<(u32, u32), slint::Image>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            displayed: rows::Displayed::default(),
            images: LruCache::new(IMAGES_CAP),
            latest: CLruCache::new(NonZeroUsize::new(IMAGES_CAP).expect("nonempty portrait history")),
            decoding: HashSet::new(),
            wanted: HashSet::new(),
            due: false,
            rings: LruCache::new(RINGS_CAP),
            spinners: LruCache::new(SPINNERS_CAP),
        }
    }
}

thread_local! {
    static SHAPE: std::cell::Cell<Avatar> = const { std::cell::Cell::new(Avatar::Round) };
    static STATE: RefCell<State> = RefCell::new(State::default());
}

/// The side in device pixels and the shape of a portrait `logical` pixels wide.
pub(crate) fn made_for(logical: f32) -> (u32, Avatar) {
    (device_side(logical, scale()), SHAPE.get())
}

pub(crate) fn set_shape(shape: Avatar) {
    if SHAPE.replace(shape) != shape {
        STATE.with_borrow_mut(|s| s.rings.clear());
        remake();
    }
}

/// What the decoder makes: `sources`' shaped portrait at `side` px,
/// cached at `path`.
struct Job {
    shape: Avatar,
    path: PathBuf,
    sources: Vec<PathBuf>,
    side: u32,
}

impl Job {
    fn key(&self) -> String {
        // Keep the silhouette in the size-independent part of the key.
        // Prewarm only knows the disk path, so derive it there too.
        let path = self.path.to_string_lossy();
        if let Some((source, suffix)) = path.rsplit_once('@')
            && let Some((side, shape)) = suffix.strip_suffix(".png").and_then(|s| s.split_once('.'))
        {
            return format!("{source}.{shape}@{side}.png");
        }
        path.into_owned()
    }

    fn of(sources: &[String], logical: f32) -> Option<Self> {
        let sources: Vec<PathBuf> = sources.iter().map(|url| crate::profile_view::file_path(url)).collect::<Option<_>>()?;
        let side = device_side(logical, scale());
        let refs: Vec<&std::path::Path> = sources.iter().map(PathBuf::as_path).collect();
        let shape = SHAPE.get();
        let mut path = sized_portrait_path(&refs, side);
        if shape != Avatar::Round {
            path.set_extension(format!("{}.png", shape.token()));
        }
        Some(Job { path, sources, side, shape })
    }
}

/// The agent's portrait `logical` px wide (fetched on first use). Made on
/// the decoder, so a hundred of them never hold the UI thread: empty (the
/// initial shows) until it is there; its arrival refreshes the lists.
pub fn portrait(app: &App, session: &str, logical: f32) -> slint::Image {
    let Some(url) = app.engine.borrow_mut().avatar_source(session) else { return slint::Image::default() };
    sized(&[url], logical, None)
}

/// A chat or ordered pair in one of the three sidebar models.
pub(crate) fn row_portrait(app: &App, sessions: &[&str], logical: f32, rows: &mut Rows) -> slint::Image {
    let urls: Vec<_> = sessions.iter().filter_map(|s| app.engine.borrow_mut().avatar_source(s)).collect();
    if urls.len() != sessions.len() || urls.is_empty() {
        return slint::Image::default();
    }
    sized(&urls, logical, Some(rows))
}

pub(crate) fn replace_rows(list: List, rows: Rows) {
    STATE.with(|s| s.borrow_mut().displayed.replace(list, rows));
}

fn sized(urls: &[String], logical: f32, rows: Option<&mut Rows>) -> slint::Image {
    let Some(job) = Job::of(urls, logical) else {
        eprintln!("clarp-slint: a portrait is not a local file: {urls:?}");
        return slint::Image::default();
    };
    let key = job.key();
    let found = STATE.with(|s| s.borrow_mut().lookup(&key, rows));
    found.unwrap_or_else(|meanwhile| {
        decode_later(vec![job]);
        meanwhile
    })
}

/// Whether a portraits-only change rebuilds the lists now: only in the
/// paced refresh for arrived portraits. Otherwise the new ones are made
/// first, or the paced refresh is asked for when they already are.
pub fn portraits_due(app: &App, compact: bool) -> bool {
    if STATE.with(|s| std::mem::take(&mut s.borrow_mut().due)) {
        return true;
    }
    let sizes = sizes(app);
    let logical = if compact { sizes.compact } else { sizes.row };
    let sessions: Vec<String> = app.engine.borrow().roster().agents().iter().map(|a| a.session.clone()).collect();
    let jobs: Vec<Job> =
        sessions.iter().filter_map(|s| app.engine.borrow_mut().avatar_source(s)).filter_map(|url| Job::of(&[url], logical)).collect();
    let missing: Vec<Job> = STATE.with(|s| {
        let mut state = s.borrow_mut();
        let missing: Vec<Job> = jobs.into_iter().filter(|j| {
            let key = j.key();
            !state.images.contains_key(&key) && state.displayed.exact(&key).is_none()
        }).collect();
        state.wanted.extend(missing.iter().map(Job::key));
        missing
    });
    if missing.is_empty() {
        refresh_for_portraits("new portraits already made".into());
    }
    decode_later(missing);
    false
}

/// Decodes the portraits made at the last launch (newest first) on the
/// background portrait decoder thread so startup performs zero synchronous
/// directory scans or file-metadata calls on the UI thread.
pub fn prewarm_portraits() {
    send_work(std::iter::once(Work::Prewarm));
}

enum Decoded {
    Ready(slint::SharedPixelBuffer<slint::Rgba8Pixel>),
    Failed,
    Unavailable,
}

/// Each job's key, result, and whether the source was available.
type Made = Vec<(String, Decoded, bool)>;

/// Message sent to the background portrait decoder thread.
enum Work {
    Job(Job),
    Prewarm,
}

/// Maximum portraits decoded per UI-thread delivery batch so visible avatars
/// appear progressively instead of waiting for hundreds of prewarmed PNGs.
const MAX_DECODE_BATCH: usize = 24;

fn scan_prewarm_jobs() -> Vec<Job> {
    let Some(folder) = clarp_core::media::cache_dir().map(|c| c.join("portraits").join("sources")) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(&folder) else {
        return Vec::new();
    };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| clarp_core::media::is_sized_portrait(p))
        .filter_map(|p| Some((p.metadata().ok()?.modified().ok()?, p)))
        .collect();
    files.sort_by_key(|a| std::cmp::Reverse(a.0));
    // Enough for a large roster at a size or two.
    files.into_iter().take(400).map(|(_, path)| Job { path, sources: Vec::new(), side: 0, shape: Avatar::Round }).collect()
}

fn send_work(items: impl IntoIterator<Item = Work>) {
    use std::collections::VecDeque;
    use std::sync::{Mutex, OnceLock, mpsc};
    static DECODER: OnceLock<Mutex<mpsc::Sender<Work>>> = OnceLock::new();
    let decoder = DECODER.get_or_init(|| {
        let (sender, receiver) = mpsc::channel::<Work>();
        let spawned = std::thread::Builder::new().name("portraits".into()).spawn(move || {
            let mut files = PortraitFiles::default();
            let mut urgent: VecDeque<Job> = VecDeque::new();
            let mut prewarm: VecDeque<Job> = VecDeque::new();
            // Only queued prewarm paths need deduplication. Keeping every
            // urgent key here would retain the whole session's history.
            let mut pending = HashSet::new();
            let scan = |pending: &mut HashSet<PathBuf>, queue: &mut VecDeque<Job>| {
                queue.extend(scan_prewarm_jobs().into_iter().filter(|job| pending.insert(job.path.clone())));
            };
            loop {
                if urgent.is_empty() && prewarm.is_empty() {
                    let Ok(msg) = receiver.recv() else { break };
                    match msg {
                        Work::Job(job) => urgent.push_back(job),
                        Work::Prewarm => scan(&mut pending, &mut prewarm),
                    }
                }
                while let Ok(msg) = receiver.try_recv() {
                    match msg {
                        Work::Job(job) => urgent.push_back(job),
                        Work::Prewarm => scan(&mut pending, &mut prewarm),
                    }
                }
                let started = std::time::Instant::now();
                let mut batch: Made = Vec::with_capacity(MAX_DECODE_BATCH);
                // Live on-demand jobs always preempt background prewarm jobs.
                while batch.len() < MAX_DECODE_BATCH {
                    if let Some(job) = urgent.pop_front() {
                        let key = job.key();
                        pending.remove(&job.path);
                        batch.push((key, make(&job, &mut files), true));
                    } else if let Some(job) = prewarm.pop_front() {
                        let key = job.key();
                        if !pending.remove(&job.path) {
                            continue;
                        }
                        batch.push((key, make(&job, &mut files), false));
                        // Yield immediately if an urgent on-demand portrait arrived.
                        while let Ok(msg) = receiver.try_recv() {
                            match msg {
                                Work::Job(j) => urgent.push_back(j),
                                Work::Prewarm => scan(&mut pending, &mut prewarm),
                            }
                        }
                    } else {
                        break;
                    }
                }
                if batch.is_empty() {
                    continue;
                }
                let took = started.elapsed();
                if let Err(error) = slint::invoke_from_event_loop(move || made(batch, took)) {
                    eprintln!("clarp-slint: dropped decoded portraits: {error}");
                }
            }
        });
        if let Err(error) = spawned {
            eprintln!("clarp-slint: no portrait decoder: {error}");
        }
        Mutex::new(sender)
    });
    match decoder.lock() {
        Ok(sender) => {
            for item in items {
                if sender.send(item).is_err() {
                    eprintln!("clarp-slint: the portrait decoder stopped");
                    break;
                }
            }
        }
        Err(error) => eprintln!("clarp-slint: the portrait decoder is poisoned: {error}"),
    }
}

/// Hands `jobs` to the decoder thread, each once.
fn decode_later(jobs: Vec<Job>) {
    let jobs: Vec<Job> = STATE.with(|s| {
        let mut state = s.borrow_mut();
        jobs.into_iter().filter(|j| {
            let key = j.key();
            !state.images.contains_key(&key) && state.displayed.exact(&key).is_none() && state.decoding.insert(key)
        }).collect()
    });
    if jobs.is_empty() {
        return;
    }
    send_work(jobs.into_iter().map(Work::Job));
}

/// The image error's source skips the underlying I/O error, losing its
/// raw descriptor code. Pass that error directly to the file retry loop.
fn read_image<T>(files: &mut PortraitFiles, mut read: impl FnMut() -> image::ImageResult<T>) -> std::io::Result<T> {
    files.open(|| {
        read().map_err(|error| match error {
            image::ImageError::IoError(io) => io,
            other => std::io::Error::other(other),
        })
    })
}

/// On the decoder: the cached shaped portrait, else one made from its
/// sources and cached.
fn make(job: &Job, files: &mut PortraitFiles) -> Decoded {
    let pixels = |image: image::RgbaImage| slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(image.as_raw(), image.width(), image.height());
    if job.path.exists() {
        match read_image(files, || image::open(&job.path)) {
            Ok(image) => return Decoded::Ready(pixels(image.to_rgba8())),
            Err(error) if clarp_net::descriptor_exhausted(&error) => return Decoded::Unavailable,
            // Made again below, when its sources are known.
            Err(error) => eprintln!("clarp-slint: cannot load {}: {error}", job.path.display()),
        }
    }
    if job.sources.is_empty() {
        return Decoded::Failed;
    }
    let mut sources = Vec::new();
    for path in &job.sources {
        match read_image(files, || image::open(path)) {
            Ok(image) => sources.push(image.to_rgba8()),
            Err(error) if clarp_net::descriptor_exhausted(&error) => return Decoded::Unavailable,
            Err(error) => {
                eprintln!("clarp-slint: cannot load the portrait {}: {error}", path.display());
                return Decoded::Failed;
            }
        }
    }
    let portrait = match sources.as_slice() {
        [one] => clarp_core::media::shaped_portrait(one, job.side, job.shape),
        [left, right] => clarp_core::media::shaped_pair(left, right, job.side, job.shape),
        _ => return Decoded::Failed,
    };
    match clarp_core::media::png(&portrait).map(|png| files.save(&job.path, &png)) {
        Some(Ok(())) => {}
        Some(Err(error)) => eprintln!("clarp-slint: cannot cache {}: {error}", job.path.display()),
        None => eprintln!("clarp-slint: cannot encode {}", job.path.display()),
    }
    Decoded::Ready(pixels(portrait))
}

impl State {
    // Drawing a long list can rotate the entire fallback history once per
    // sweep. Keep recency in constant time, including on displayed-only hits.
    fn remember(&mut self, source: &str, image: &slint::Image) {
        if image.size().width == 0 {
            return;
        }
        if let Some(previous) = self.latest.get_mut(source) {
            *previous = image.clone();
        } else {
            self.latest.put(source.to_owned(), image.clone());
        }
    }

    fn lookup(&mut self, key: &str, rows: Option<&mut Rows>) -> Result<slint::Image, slint::Image> {
        let source = rows::source(key);
        // A displayed picture can survive history eviction. Remember it
        // again so filtering it out and changing size keeps the fallback.
        if let Some(image) = self.images.get_cloned(key).or_else(|| self.displayed.exact(key).cloned()) {
            if let Some(rows) = rows {
                rows.show(key, &image);
            }
            self.remember(source, &image);
            return Ok(image);
        }
        self.wanted.insert(key.to_owned());
        let fallback = self.displayed.fallback(key, rows);
        Err(fallback.or_else(|| self.latest.get(source).cloned()).unwrap_or_default())
    }

    fn accept(&mut self, key: String, result: Decoded, requested: bool) -> bool {
        let image = match result {
            Decoded::Ready(pixels) => slint::Image::from_rgba8(pixels),
            // A failed prewarm must leave an overlapping real job alone.
            _ if !requested => return false,
            Decoded::Unavailable => {
                // File pressure outlasted the retry budget. Keep any
                // existing fallback and let a future draw ask again.
                self.decoding.remove(&key);
                self.wanted.remove(&key);
                return false;
            }
            Decoded::Failed => slint::Image::default(),
        };
        self.decoding.remove(&key);
        let wanted = self.wanted.remove(&key);
        if wanted {
            self.displayed.arrived(&key, &image);
            // A large batch can evict this size before the next sweep.
            // Keep the most recent fallbacks in the bounded history.
            self.remember(rows::source(&key), &image);
        }
        self.images.insert(key, image);
        wanted
    }
}

/// On the UI thread: the decoder's batch joins the cache, and lists that
/// show one of them refresh once.
fn made(batch: Made, took: std::time::Duration) {
    let count = batch.len();
    let wanted = STATE.with(|s| {
        let mut state = s.borrow_mut();
        let mut wanted = false;
        for (key, result, requested) in batch {
            wanted |= state.accept(key, result, requested);
        }
        wanted
    });
    if wanted {
        refresh_for_portraits(format!("{count} portraits decoded in {:.1} ms", crate::perf::ms(took)));
    }
}

/// Refreshes the lists for arrived portraits, at most every 100 ms: at a
/// first launch they arrive a few at a time for a while.
fn refresh_for_portraits(why: String) {
    use std::time::{Duration, Instant};
    const EVERY: Duration = Duration::from_millis(100);
    thread_local! {
        /// The last refresh, and whether one is already scheduled.
        static PACE: std::cell::Cell<(Option<Instant>, bool)> = const { std::cell::Cell::new((None, false)) };
    }
    let (last, scheduled) = PACE.get();
    if scheduled {
        return;
    }
    let refresh = move || {
        PACE.set((Some(Instant::now()), false));
        if let Some(app) = crate::app() {
            let started = Instant::now();
            STATE.with(|s| s.borrow_mut().due = true);
            app.refresh(&[Change::Avatars]);
            STATE.with(|s| {
                let mut state = s.borrow_mut();
                state.due = false;
                state.displayed.refreshed();
            });
            crate::perf::woke(started, || why);
        }
    };
    match last.map_or(Duration::ZERO, |at| EVERY.saturating_sub(at.elapsed())) {
        wait if wait.is_zero() => refresh(),
        wait => {
            PACE.set((last, true));
            slint::Timer::single_shot(wait, refresh);
        }
    }
}

/// A soft white ring `stroke` wide inside a `size` square (logical px),
/// made at the device size it is drawn at.
fn ring(size: f32, stroke: f32) -> slint::Image {
    let scale = scale();
    let side = device_side(size, scale);
    let stroke = (stroke * scale).max(1.0);
    let key = (side, (stroke * 100.0).round() as u32);
    STATE.with(|s| {
        s.borrow_mut().rings.get_or_insert_with(key, || {
            let mask = clarp_core::media::shaped_ring(side, stroke, SHAPE.get());
            slint::Image::from_rgba8(slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(mask.as_raw(), side, side))
        })
    })
}

/// One cached 30-step fading spinner frame inside a `size` square (logical px),
/// rasterized once at device pixels and tinted by Slint's `colorize`.
fn spinner(size: f32, step: i32) -> slint::Image {
    const STEPS: u32 = 30;
    let side = device_side(size, scale());
    let step = step.rem_euclid(STEPS as i32) as u32;
    let key = (side, step);
    STATE.with(|s| {
        s.borrow_mut().spinners.get_or_insert_with(key, || {
            let mask = clarp_core::media::spinner_mask(side, step, STEPS);
            slint::Image::from_rgba8(slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
                mask.as_raw(),
                mask.width(),
                mask.height(),
            ))
        })
    })
}
