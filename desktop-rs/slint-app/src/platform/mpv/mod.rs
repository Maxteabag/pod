//! In-app video through libmpv, loaded at run time: the app starts and
//! plays audio without it, and says what is missing when a video can't play.
//!
//! mpv decodes, keeps sound and picture in step and plays the sound; its
//! software renderer draws each picture into memory, which the window shows
//! as an image. mpv never sees the Host's address or credential: it reads
//! `clarp-media://<n>`, a stream this module serves from the Host with the
//! app's own client (`MediaClient::playback_range`).

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use clarp_net::MediaClient;

const FORMAT_FLAG: c_int = 3;
const FORMAT_DOUBLE: c_int = 5;
const EVENT_SHUTDOWN: c_int = 1;
const EVENT_SET_PROPERTY_REPLY: c_int = 4;
const EVENT_COMMAND_REPLY: c_int = 5;
const EVENT_PLAYBACK_RESTART: c_int = 21;
const EVENT_END_FILE: c_int = 7;
const EVENT_FILE_LOADED: c_int = 8;
const EVENT_PROPERTY_CHANGE: c_int = 22;
const END_FILE_ERROR: c_int = 4;
const RENDER_PARAM_INVALID: c_int = 0;
const RENDER_PARAM_API_TYPE: c_int = 1;
const RENDER_PARAM_SW_SIZE: c_int = 17;
const RENDER_PARAM_SW_FORMAT: c_int = 18;
const RENDER_PARAM_SW_STRIDE: c_int = 19;
const RENDER_PARAM_SW_POINTER: c_int = 20;
const RENDER_UPDATE_FRAME: u64 = 1;
pub(super) const ERROR_LOADING_FAILED: c_int = -13;
pub(super) const ERROR_UNSUPPORTED: c_int = -18;
pub(super) const ERROR_GENERIC: c_int = -20;

/// The protocol mpv reads the Host's media through.
const PROTOCOL: &str = "clarp-media";
/// Aligned byte-range slab size (512 KiB).
pub(crate) const CHUNK: u64 = 512 << 10;
/// Bounded RAM budget for cached media slabs across active and recent streams (16 MiB).
pub(super) const SLAB_CACHE_MAX_BYTES: usize = 16 << 20;
/// Maximum file lengths remembered alongside cached media slabs.
pub(super) const SLAB_TOTALS_CAP: usize = 64;
/// The largest picture drawn (4K); a bigger surface is filled by scaling.
const MAX_PIXELS: u32 = 3840 * 2160;

#[repr(C)]
struct RawEvent {
    event_id: c_int,
    error: c_int,
    reply_userdata: u64,
    data: *mut c_void,
}

#[repr(C)]
struct RawProperty {
    name: *const c_char,
    format: c_int,
    data: *mut c_void,
}

#[repr(C)]
struct RawEndFile {
    reason: c_int,
    error: c_int,
}

#[repr(C)]
struct RenderParam {
    kind: c_int,
    data: *mut c_void,
}

type ReadFn = unsafe extern "C" fn(*mut c_void, *mut c_char, u64) -> i64;
type SeekFn = unsafe extern "C" fn(*mut c_void, i64) -> i64;
type SizeFn = unsafe extern "C" fn(*mut c_void) -> i64;
type CloseFn = unsafe extern "C" fn(*mut c_void);
type CancelFn = unsafe extern "C" fn(*mut c_void);
type OpenFn = unsafe extern "C" fn(*mut c_void, *mut c_char, *mut StreamInfo) -> c_int;
type UpdateFn = unsafe extern "C" fn(*mut c_void);

#[repr(C)]
pub(super) struct StreamInfo {
    pub(super) cookie: *mut c_void,
    read_fn: Option<ReadFn>,
    seek_fn: Option<SeekFn>,
    size_fn: Option<SizeFn>,
    close_fn: Option<CloseFn>,
    cancel_fn: Option<CancelFn>,
}

/// libmpv's functions this uses.
struct Lib {
    _library: libloading::Library,
    create: unsafe extern "C" fn() -> *mut c_void,
    initialize: unsafe extern "C" fn(*mut c_void) -> c_int,
    set_option_string: unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> c_int,
    // The window's thread only uses the async calls: they queue and return,
    // so a busy player never holds up drawing.
    set_property_async: unsafe extern "C" fn(*mut c_void, u64, *const c_char, c_int, *mut c_void) -> c_int,
    command_async: unsafe extern "C" fn(*mut c_void, u64, *mut *const c_char) -> c_int,
    observe_property: unsafe extern "C" fn(*mut c_void, u64, *const c_char, c_int) -> c_int,
    wait_event: unsafe extern "C" fn(*mut c_void, f64) -> *mut RawEvent,
    wakeup: unsafe extern "C" fn(*mut c_void),
    terminate_destroy: unsafe extern "C" fn(*mut c_void),
    error_string: unsafe extern "C" fn(c_int) -> *const c_char,
    stream_cb_add_ro: unsafe extern "C" fn(*mut c_void, *const c_char, *mut c_void, OpenFn) -> c_int,
    render_create: unsafe extern "C" fn(*mut *mut c_void, *mut c_void, *mut RenderParam) -> c_int,
    render_set_update_callback: unsafe extern "C" fn(*mut c_void, Option<UpdateFn>, *mut c_void),
    render_update: unsafe extern "C" fn(*mut c_void) -> u64,
    render: unsafe extern "C" fn(*mut c_void, *mut RenderParam) -> c_int,
    render_free: unsafe extern "C" fn(*mut c_void),
}

/// Where libmpv is looked for: the system's library path, and on macOS
/// beside the app and in Homebrew.
fn candidates() -> Vec<String> {
    if cfg!(windows) {
        return std::env::current_exe().ok().and_then(|exe| exe.parent().map(|dir| {
            ["libmpv-2.dll", "mpv-2.dll"].map(|name| dir.join(name).to_string_lossy().into_owned()).to_vec()
        })).unwrap_or_default();
    }
    if cfg!(target_os = "macos") {
        let mut found = vec!["@executable_path/../Frameworks/libmpv.2.dylib".into()];
        if let Ok(exe) = std::env::current_exe()
            && let Some(dir) = exe.parent()
        {
            found.push(dir.join("../Frameworks/libmpv.2.dylib").to_string_lossy().into_owned());
        }
        for dir in ["/opt/homebrew/lib", "/usr/local/lib", "/opt/local/lib"] {
            found.push(format!("{dir}/libmpv.2.dylib"));
        }
        found.push("libmpv.2.dylib".into());
        found
    } else {
        vec!["libmpv.so.2".into(), "libmpv.so".into()]
    }
}

/// The reason video can't play here, or None when it can.
pub fn unavailable() -> Option<String> {
    lib().err()
}

fn lib() -> Result<&'static Lib, String> {
    static LIB: OnceLock<Result<Lib, String>> = OnceLock::new();
    LIB.get_or_init(load).as_ref().map_err(Clone::clone)
}

fn load() -> Result<Lib, String> {
    if std::env::var_os("CLARP_NO_LIBMPV").is_some() {
        return Err(missing());
    }
    // SAFETY: load libmpv from the platform locations above. On Windows
    // use only absolute paths beside the application, never the working directory.
    let library = candidates().into_iter().find_map(|name| unsafe { libloading::Library::new(name).ok() }).ok_or_else(missing)?;
    let symbol = |name: &str| -> Result<*mut c_void, String> {
        // SAFETY: Lib keeps the library alive for the lifetime of the pointers.
        unsafe { library.get::<*mut c_void>(name.as_bytes()) }.map(|s| *s)
            // i18n: video player error when the installed mpv is too old. {} is the missing function name. Keep mpv and libmpv unchanged.
            .map_err(|_| clarp_core::tr!("Video needs a newer mpv (libmpv lacks {})", name))
    };
    macro_rules! sym {
        ($name:literal) => {{
            // SAFETY: the symbol is libmpv's, with the C signature declared
            // in `Lib` (client.h, render.h and stream_cb.h of API 2.x).
            #[allow(clippy::missing_transmute_annotations)]
            unsafe { std::mem::transmute::<*mut c_void, _>(symbol($name)?) }
        }};
    }
    // SAFETY: as for sym!.
    #[allow(clippy::missing_transmute_annotations)]
    let version: unsafe extern "C" fn() -> std::ffi::c_ulong = unsafe { std::mem::transmute::<*mut c_void, _>(symbol("mpv_client_api_version")?) };
    // SAFETY: a plain getter.
    let version = unsafe { version() };
    if version >> 16 != 2 {
        // i18n: video player error: the installed libmpv is too old; {0}.{1} is the version found (libmpv stays)
        return Err(clarp_core::tr!("Video needs libmpv 2 (found API {0}.{1})", version >> 16, version & 0xffff));
    }
    Ok(Lib {
        create: sym!("mpv_create"),
        initialize: sym!("mpv_initialize"),
        set_option_string: sym!("mpv_set_option_string"),
        set_property_async: sym!("mpv_set_property_async"),
        command_async: sym!("mpv_command_async"),
        observe_property: sym!("mpv_observe_property"),
        wait_event: sym!("mpv_wait_event"),
        wakeup: sym!("mpv_wakeup"),
        terminate_destroy: sym!("mpv_terminate_destroy"),
        error_string: sym!("mpv_error_string"),
        stream_cb_add_ro: sym!("mpv_stream_cb_add_ro"),
        render_create: sym!("mpv_render_context_create"),
        render_set_update_callback: sym!("mpv_render_context_set_update_callback"),
        render_update: sym!("mpv_render_context_update"),
        render: sym!("mpv_render_context_render"),
        render_free: sym!("mpv_render_context_free"),
        _library: library,
    })
}

fn missing() -> String {
    if cfg!(target_os = "macos") {
        // i18n: video player error on macOS: mpv is not installed; the command stays as it is
        clarp_core::tr!("Video needs mpv: brew install mpv")
    } else {
        // i18n: video player error: mpv is not installed (mpv and libmpv stay)
        clarp_core::tr!("Video needs mpv (libmpv) installed")
    }
}

fn error_text(lib: &Lib, code: c_int) -> String {
    // SAFETY: mpv_error_string returns a static string for any code.
    unsafe { CStr::from_ptr((lib.error_string)(code)) }.to_string_lossy().into_owned()
}

/// How the video is going, as the window shows it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    pub loaded: bool,
    pub paused: bool,
    pub pause_observed: bool,
    pub buffering: bool,
    pub ended: bool,
    pub position: f64,
    pub duration: f64,
    pub volume: f64,
    pub muted: bool,
    pub seeking: bool,
    pub pause_reply: u64,
    pub pause_rejected: bool,
    pub seek_reply: u64,
    pub seek_rejected: bool,
    pub restarted_seek: u64,
    pub speed: f64,
    pub failed: Option<String>,
}

/// What the player hands the window, from its own threads.
pub enum Update {
    State(State),
    /// A drawn picture: width, height and RGBA pixels.
    Frame(slint::SharedPixelBuffer<slint::Rgba8Pixel>),
}


mod backing;
mod prepare;
pub(crate) use prepare::{prewarm, release_idle};
mod cache;
pub(crate) use cache::{CacheBusy, resident_clip, retire_media};
mod stream;
#[cfg(test)]
mod tests;

use stream::{Interrupt, Source, sources, stream_open};

/// Raw pointers handed between threads; mpv's client and render APIs are
/// thread-safe within the rules this module keeps (one waiter for events,
/// one renderer at a time).
#[derive(Clone, Copy)]
struct Ptr(*mut c_void);
// SAFETY: see above.
unsafe impl Send for Ptr {}
unsafe impl Sync for Ptr {}

/// Wakes the render thread: a new picture, a new size, or stop.
#[derive(Default)]
struct Wake {
    pending: Mutex<bool>,
    ready: Condvar,
}

impl Wake {
    fn ring(&self) {
        *self.pending.lock().expect("wake") = true;
        self.ready.notify_one();
    }
}

unsafe extern "C" fn render_wanted(data: *mut c_void) {
    // SAFETY: data is the Wake the player keeps alive until the render
    // context is freed.
    unsafe { &*data.cast::<Wake>() }.ring();
}

/// One video being played. Dropping it stops the sound at once and tears
/// mpv down on its own thread.
pub struct Player {
    mpv: Ptr,
    stopping: Arc<AtomicBool>,
    closing: Arc<Interrupt>,
    /// Guards calls on the handle and owns the renderer until teardown.
    /// The opener can still join it if the event thread cannot start.
    alive: Arc<Mutex<Option<std::thread::JoinHandle<()>>>>,
    wake: Arc<Wake>,
    width: Arc<AtomicU32>,
    height: Arc<AtomicU32>,
}

impl Player {
    /// Opens the Host media at `path`, paused on its first picture unless
    /// `autoplay`. If `start_at` is `Some(seconds)` (> 0), playback starts at
    /// that position. `deliver` runs on mpv's threads: it must hand updates to
    /// the UI thread itself.
    pub fn open(
        api: MediaClient,
        runtime: tokio::runtime::Handle,
        base_url: &str,
        path: &str,
        autoplay: bool,
        start_at: Option<f64>,
        deliver: impl Fn(Update) + Send + Sync + 'static,
    ) -> Result<Self, String> {
        let lib = lib()?;
        let empty = prepare::acquire(lib, autoplay, start_at)?;
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let source = NEXT.fetch_add(1, Ordering::SeqCst);
        let protocol = CString::new(PROTOCOL).expect("protocol");
        let registration = std::ptr::without_provenance_mut(source as usize);
        // SAFETY: the empty decoder is initialized and owns its context.
        // No stream can be requested before the load command below.
        let code = unsafe { (lib.stream_cb_add_ro)(empty.handle(), protocol.as_ptr(), registration, stream_open) };
        if code < 0 {
            // i18n: video player error: the player did not start
            return Err(format!("{}: {}", clarp_core::tr!("Couldn't start the video player"), error_text(lib, code)));
        }
        let closing = Arc::new(Interrupt::default());
        let media = Arc::new(Source::new(api, runtime, base_url, path, closing.clone(), autoplay));
        sources().lock().expect("sources").insert(source, media.clone());
        let (mpv, render) = empty.transfer();
        let destroy = || {
            // SAFETY: only called after releasing the render context.
            unsafe { (lib.terminate_destroy)(mpv) };
            sources().lock().expect("sources").remove(&source);
        };
        let fail = |what: &str, code: c_int| {
            destroy();
            format!("{what}: {}", error_text(lib, code))
        };
        for (id, name, format) in [(1, "pause", FORMAT_FLAG), (2, "time-pos", FORMAT_DOUBLE), (3, "duration", FORMAT_DOUBLE), (4, "paused-for-cache", FORMAT_FLAG), (5, "volume", FORMAT_DOUBLE), (6, "mute", FORMAT_FLAG), (7, "eof-reached", FORMAT_FLAG), (8, "seeking", FORMAT_FLAG), (9, "speed", FORMAT_DOUBLE)] {
            let n = CString::new(name).expect("property");
            // SAFETY: an initialized handle.
            unsafe { (lib.observe_property)(mpv, id, n.as_ptr(), format) };
        }
        let player = Self {
            mpv: Ptr(mpv),
            stopping: Arc::default(),
            closing: closing.clone(),
            alive: Arc::default(),
            wake: Arc::default(),
            width: Arc::new(AtomicU32::new(640)),
            height: Arc::new(AtomicU32::new(360)),
        };
        let deliver: Arc<dyn Fn(Update) + Send + Sync> = Arc::new(deliver);
        let wake = player.wake.clone();
        // SAFETY: the Wake outlives the context: the render thread frees the
        // context before its last reference to the Wake goes.
        unsafe { (lib.render_set_update_callback)(render, Some(render_wanted), Arc::as_ptr(&wake).cast_mut().cast()) };
        let renderer = {
            let (stopping, width, height, deliver, render) = (player.stopping.clone(), player.width.clone(), player.height.clone(), deliver.clone(), Ptr(render));
            std::thread::Builder::new().name("clarp-video-render".into()).spawn(move || render_loop(lib, render, &wake, &stopping, &width, &height, &*deliver))
        };
        let renderer = match renderer {
            Ok(thread) => thread,
            Err(error) => {
                // Player::drop must not send "stop" to the handle fail frees.
                player.stopping.store(true, Ordering::SeqCst);
                // SAFETY: nothing else uses the context or handle yet.
                unsafe { (lib.render_free)(render) };
                // i18n: video player error: the video drawing did not start; {} is the technical reason
                return Err(fail(&clarp_core::tr!("Couldn't start the video renderer ({})", error), ERROR_GENERIC));
            }
        };
        *player.alive.lock().expect("player") = Some(renderer);
        {
            let (stopping, alive, wake, mpv) = (player.stopping.clone(), player.alive.clone(), player.wake.clone(), player.mpv);
            let spawned = std::thread::Builder::new().name("clarp-video-events".into()).spawn(move || {
                event_loop(lib, mpv, &stopping, &media, &*deliver);
                closing.stop();
                stop_renderer(&stopping, &alive, &wake);
                // SAFETY: no thread uses the handle any more.
                unsafe { (lib.terminate_destroy)(mpv.0) };
                sources().lock().expect("sources").remove(&source);
            });
            if spawned.is_err() {
                stop_renderer(&player.stopping, &player.alive, &player.wake);
                destroy();
                // i18n: video player error: the player did not start
                return Err(clarp_core::tr!("Couldn't start the video player"));
            }
        }
        let uri = CString::new(format!("{PROTOCOL}://{source}")).expect("uri");
        let load = CString::new("loadfile").expect("command");
        player.command(&[load.as_c_str(), uri.as_c_str()]);
        Ok(player)
    }

    fn command(&self, args: &[&CStr]) {
        self.command_ticket(0, args);
    }

    fn command_ticket(&self, ticket: u64, args: &[&CStr]) -> bool {
        let Ok(lib) = lib() else { return false };
        let _alive = self.alive.lock();
        if self.stopping.load(Ordering::SeqCst) {
            return false;
        }
        let mut argv: Vec<*const c_char> = args.iter().map(|a| a.as_ptr()).collect();
        argv.push(std::ptr::null());
        // SAFETY: a live handle and a NULL-terminated argument list
        // copied by mpv before the asynchronous call returns.
        let queued = unsafe { (lib.command_async)(self.mpv.0, ticket, argv.as_mut_ptr()) >= 0 };
        #[cfg(feature = "e2e")]
        if queued && let [command, target, mode] = args && *command == c"seek" {
            crate::e2e::scrub_timing::seek(ticket, target, mode);
        }
        queued
    }

    fn set_flag(&self, name: &str, value: bool, ticket: u64) -> bool {
        let Ok(lib) = lib() else { return false };
        let _alive = self.alive.lock();
        if self.stopping.load(Ordering::SeqCst) {
            return false;
        }
        let n = CString::new(name).expect("property");
        let mut flag: c_int = value.into();
        // SAFETY: a live handle; FLAG takes an int, copied before returning.
        unsafe { (lib.set_property_async)(self.mpv.0, ticket, n.as_ptr(), FORMAT_FLAG, (&raw mut flag).cast()) >= 0 }
    }

    fn set_double(&self, name: &str, value: f64) {
        let Ok(lib) = lib() else { return };
        let _alive = self.alive.lock();
        if self.stopping.load(Ordering::SeqCst) {
            return;
        }
        let n = CString::new(name).expect("property");
        let mut v = value;
        // SAFETY: a live handle; DOUBLE takes a double, copied before returning.
        unsafe { (lib.set_property_async)(self.mpv.0, 0, n.as_ptr(), FORMAT_DOUBLE, (&raw mut v).cast()) };
    }

    pub fn set_paused(&self, paused: bool) {
        self.set_flag("pause", paused, 0);
    }

    pub(crate) fn pause_for_preview(&self, ticket: u64) -> bool {
        self.set_flag("pause", true, ticket)
    }

    /// Moves to `seconds` from the start, exactly.
    pub fn seek_to(&self, seconds: f64) {
        self.commit_seek(seconds, 0);
    }

    pub fn commit_seek(&self, seconds: f64, ticket: u64) -> bool {
        let Ok(to) = CString::new(format!("{:.3}", seconds.max(0.0))) else { return false };
        self.command_ticket(ticket, &[c"seek", to.as_c_str(), c"absolute+exact"])
    }

    /// A scrubbing preview can use the nearest keyframe. Release still uses seek_to.
    pub fn preview_at(&self, seconds: f64) {
        let Ok(to) = CString::new(format!("{:.3}", seconds.max(0.0))) else { return };
        self.command(&[c"seek", to.as_c_str(), c"absolute+keyframes"]);
    }

    pub fn set_speed(&self, rate: f64) {
        self.set_double("speed", rate);
    }

    pub fn set_volume(&self, volume: f64) {
        self.set_double("volume", volume.clamp(0.0, 100.0));
    }

    pub fn set_muted(&self, muted: bool) {
        self.set_flag("mute", muted, 0);
    }

    /// The surface's size in physical pixels: pictures are drawn to fit it.
    pub fn resize(&self, width: u32, height: u32) {
        let (w, h) = fit_pixels(width, height);
        let changed = self.width.swap(w, Ordering::SeqCst) != w;
        let changed = self.height.swap(h, Ordering::SeqCst) != h || changed;
        if changed {
            self.wake.ring();
        }
    }
}

/// Fence all window calls under the handle lock. Join outside that
/// lock so a normal close never waits for the render context to free.
fn stop_renderer(stopping: &AtomicBool, alive: &Mutex<Option<std::thread::JoinHandle<()>>>, wake: &Wake) {
    let renderer = {
        let mut guard = alive.lock().expect("player");
        stopping.store(true, Ordering::SeqCst);
        guard.take()
    };
    wake.ring();
    if let Some(renderer) = renderer {
        let _ = renderer.join();
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.closing.stop();
        // The sound stops now, whatever teardown takes; nothing here waits
        // for mpv (the event thread tears it down).
        let stop = CString::new("stop").expect("stop");
        self.command(&[stop.as_c_str()]);
        let alive = self.alive.lock();
        let live = !self.stopping.swap(true, Ordering::SeqCst);
        self.wake.ring();
        if live && let Ok(lib) = lib() {
            // SAFETY: `alive` keeps the handle from being destroyed until
            // this returns; wakes the event thread to tear down.
            unsafe { (lib.wakeup)(self.mpv.0) };
        }
        drop(alive);
    }
}

/// The size pictures are drawn at: at least 16 px, at most `MAX_PIXELS`.
fn fit_pixels(width: u32, height: u32) -> (u32, u32) {
    let (mut w, mut h) = (width.max(16), height.max(16));
    let area = u64::from(w) * u64::from(h);
    if area > u64::from(MAX_PIXELS) {
        let scale = (f64::from(MAX_PIXELS) / area as f64).sqrt();
        w = ((f64::from(w) * scale) as u32).max(16);
        h = ((f64::from(h) * scale) as u32).max(16);
    }
    (w, h)
}

fn render_loop(lib: &'static Lib, render: Ptr, wake: &Wake, stopping: &AtomicBool, width: &AtomicU32, height: &AtomicU32, deliver: &(dyn Fn(Update) + Send + Sync)) {
    let mut drawn = (0, 0);
    let mut have_frame = false;
    loop {
        {
            let mut pending = wake.pending.lock().expect("wake");
            while !*pending && !stopping.load(Ordering::SeqCst) {
                pending = wake.ready.wait(pending).expect("wake");
            }
            *pending = false;
        }
        if stopping.load(Ordering::SeqCst) {
            break;
        }
        // SAFETY: the context is live until this thread frees it below.
        let flags = unsafe { (lib.render_update)(render.0) };
        let size = (width.load(Ordering::SeqCst), height.load(Ordering::SeqCst));
        let new_frame = flags & RENDER_UPDATE_FRAME != 0;
        if !new_frame && !(have_frame && size != drawn) {
            continue;
        }
        let mut buffer = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(size.0, size.1);
        let mut dims = [size.0 as c_int, size.1 as c_int];
        let mut format = *b"rgb0\0";
        let mut stride: usize = size.0 as usize * 4;
        let mut params = [
            RenderParam { kind: RENDER_PARAM_SW_SIZE, data: dims.as_mut_ptr().cast() },
            RenderParam { kind: RENDER_PARAM_SW_FORMAT, data: format.as_mut_ptr().cast() },
            RenderParam { kind: RENDER_PARAM_SW_STRIDE, data: (&raw mut stride).cast() },
            RenderParam { kind: RENDER_PARAM_SW_POINTER, data: buffer.make_mut_bytes().as_mut_ptr().cast() },
            RenderParam { kind: RENDER_PARAM_INVALID, data: std::ptr::null_mut() },
        ];
        // SAFETY: the buffer holds stride * height bytes and outlives the call.
        let code = unsafe { (lib.render)(render.0, params.as_mut_ptr()) };
        if code < 0 {
            continue;
        }
        // "rgb0" leaves the fourth byte unset: make every pixel opaque.
        for pixel in buffer.make_mut_slice() {
            pixel.a = 255;
        }
        drawn = size;
        have_frame = true;
        deliver(Update::Frame(buffer));
    }
    // SAFETY: this thread is the context's only user; mpv is still alive
    // (the event thread destroys it after joining this one).
    unsafe { (lib.render_free)(render.0) };
}

impl State {
    // Only preview pauses carry nonzero property tickets. Command replies
    // and property observations have their own userdata namespaces.
    fn pause_result(&mut self, event: &RawEvent) {
        if event.reply_userdata > self.pause_reply {
            self.pause_reply = event.reply_userdata;
            self.pause_rejected = event.error < 0;
        }
    }
}

fn event_loop(lib: &'static Lib, mpv: Ptr, stopping: &AtomicBool, media: &Source, deliver: &(dyn Fn(Update) + Send + Sync)) {
    let mut state = State { paused: true, volume: 100.0, speed: 1.0, ..State::default() };
    let mut sent = state.clone();
    let mut last_sent = Instant::now() - Duration::from_secs(1);
    while !stopping.load(Ordering::SeqCst) {
        // SAFETY: this thread is the handle's only event waiter.
        let event = unsafe { &*(lib.wait_event)(mpv.0, 0.25) };
        match event.event_id {
            EVENT_SHUTDOWN => break,
            EVENT_SET_PROPERTY_REPLY => state.pause_result(event),
            EVENT_COMMAND_REPLY if event.reply_userdata > state.seek_reply => {
                state.seek_reply = event.reply_userdata;
                state.seek_rejected = event.error < 0;
            }
            EVENT_PLAYBACK_RESTART if !state.seek_rejected => {
                state.restarted_seek = state.seek_reply;
            }
            EVENT_FILE_LOADED => {
                state.loaded = true;
                state.failed = None;
            }
            EVENT_END_FILE if !event.data.is_null() => {
                // SAFETY: END_FILE carries an mpv_event_end_file.
                let end = unsafe { &*event.data.cast::<RawEndFile>() };
                if end.reason == END_FILE_ERROR {
                    eprintln!("clarp-slint video: playback failed: {}", error_text(lib, end.error));
                    media.fail();
                }
            }
            EVENT_PROPERTY_CHANGE if !event.data.is_null() => {
                // SAFETY: PROPERTY_CHANGE carries an mpv_event_property.
                let property = unsafe { &*event.data.cast::<RawProperty>() };
                // SAFETY: data matches format when it isn't NONE (null).
                let flag = || (property.format == FORMAT_FLAG && !property.data.is_null()).then(|| unsafe { *property.data.cast::<c_int>() } != 0);
                // SAFETY: as above.
                let double = || (property.format == FORMAT_DOUBLE && !property.data.is_null()).then(|| unsafe { *property.data.cast::<f64>() });
                match event.reply_userdata {
                    1 => if let Some(paused) = flag() {
                        state.paused = paused;
                        state.pause_observed = true;
                    },
                    2 => state.position = double().unwrap_or(state.position),
                    3 => state.duration = double().unwrap_or(state.duration),
                    4 => state.buffering = flag().unwrap_or(false),
                    5 => state.volume = double().unwrap_or(state.volume),
                    6 => state.muted = flag().unwrap_or(state.muted),
                    7 => state.ended = flag().unwrap_or(false),
                    8 => state.seeking = flag().unwrap_or(false),
                    9 => state.speed = double().unwrap_or(state.speed),
                    _ => {}
                }
                if matches!(event.reply_userdata, 1 | 8) {
                    media.set_playing(!state.paused && !state.seeking);
                }
            }
            _ => {}
        }
        // A demuxer can turn a failed read into EOF. Do not signal a
        // successful finish (which would also clear the resume position).
        if media.failed() {
            state.ended = false;
            state.buffering = false;
            // i18n: video player error: the video could not be played
            state.failed = Some(clarp_core::tr!("Couldn't play this video"));
            deliver(Update::State(state));
            break;
        }
        // Position alone goes out ten times a second; anything else at once.
        let only_moved = State { position: sent.position, ..state.clone() } == sent;
        if state != sent && (!only_moved || state.paused || last_sent.elapsed() >= Duration::from_millis(100)) {
            deliver(Update::State(state.clone()));
            sent = state.clone();
            last_sent = Instant::now();
        }
    }
}

