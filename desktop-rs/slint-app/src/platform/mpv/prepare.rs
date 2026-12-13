//! At most one blank decoder can wait for a gallery click. It has no
//! stream callback, source, Host, token, renderer callback or playing item.
//! A player takes it once and never puts it back.

use super::*;
use tokio::runtime::Handle;

enum Slot {
    Preparing(Arc<()>),
    Ready(Empty),
    Unavailable,
}

static IDLE: Mutex<Option<Slot>> = Mutex::new(None);

/// Called when media first becomes visible in the publications gallery.
pub(crate) fn prewarm(runtime: &Handle) {
    let ticket = {
        let mut slot = IDLE.lock().expect("idle player");
        if slot.is_some() {
            return;
        }
        let ticket = Arc::new(());
        *slot = Some(Slot::Preparing(ticket.clone()));
        ticket
    };
    runtime.spawn_blocking(move || {
        let prepared = lib().and_then(|lib| Empty::new(lib, false, None));
        let mut slot = IDLE.lock().expect("idle player");
        if matches!(slot.as_ref(), Some(Slot::Preparing(owner)) if Arc::ptr_eq(owner, &ticket)) {
            *slot = Some(prepared.map_or(Slot::Unavailable, Slot::Ready));
        }
        // If the gallery has closed, destruction runs on this worker after
        // releasing the slot. A later visit cannot inherit that preparation.
    });
}

pub(crate) fn release_idle(runtime: &Handle) {
    let old = IDLE.lock().expect("idle player").take();
    if let Some(Slot::Ready(empty)) = old {
        runtime.spawn_blocking(move || drop(empty));
    }
}

pub(super) fn acquire(
    lib: &'static Lib,
    autoplay: bool,
    start_at: Option<f64>,
) -> Result<Empty, String> {
    let slot = IDLE.lock().expect("idle player").take();
    if let Some(Slot::Ready(empty)) = slot {
        let start = start_at.filter(|s| s.is_finite() && *s > 0.0);
        let positioned = start.is_none_or(|s| empty.set("start", &format!("{s:.3}")) >= 0);
        if positioned && (!autoplay || empty.set("pause", "no") >= 0) {
            #[cfg(feature = "e2e")]
            crate::e2e::audio_timing::used_prepared_decoder();
            return Ok(empty);
        }
    }
    Empty::new(lib, autoplay, start_at)
}

pub(super) struct Empty {
    lib: &'static Lib,
    mpv: Ptr,
    render: Ptr,
}

impl Empty {
    fn new(lib: &'static Lib, autoplay: bool, start_at: Option<f64>) -> Result<Self, String> {
        // SAFETY: mpv_create has no preconditions and returns null on failure.
        let mpv = unsafe { (lib.create)() };
        if mpv.is_null() {
            // i18n: video player error: the player did not start
            return Err(clarp_core::tr!("Couldn't start the video player"));
        }
        let mut idle = Self {
            lib,
            mpv: Ptr(mpv),
            render: Ptr(std::ptr::null_mut()),
        };
        // Nothing of the user's mpv setup, no window, keys, scripts or
        // terminal output: this mpv is a decoder inside the app.
        for (name, value) in [
            ("config", "no"),
            ("terminal", "no"),
            ("msg-level", "all=no"),
            ("vo", "libmpv"),
            ("hwdec", "no"),
            ("input-default-bindings", "no"),
            ("input-vo-keyboard", "no"),
            ("osc", "no"),
            ("load-scripts", "no"),
            ("ytdl", "no"),
            ("keep-open", "yes"),
            ("idle", "yes"),
            ("audio-client-name", "Pod"),
            // An audio file's cover is shown by the app, not drawn as video.
            ("audio-display", "no"),
            ("pause", if autoplay { "no" } else { "yes" }),
        ] {
            idle.set(name, value);
        }
        if let Some(secs) = start_at.filter(|s| s.is_finite() && *s > 0.0) {
            idle.set("start", &format!("{secs:.3}"));
        }
        // Checks: no sound device (CLARP_AUDIO_OUTPUT=null), or the sound
        // written to a file to measure.
        #[cfg(any(debug_assertions, feature = "e2e"))]
        let test_video_sound_file = std::env::var_os("CLARP_TEST_VIDEO_SOUND_FILE");
        #[cfg(not(any(debug_assertions, feature = "e2e")))]
        let test_video_sound_file: Option<std::ffi::OsString> = None;
        if let Some(file) = test_video_sound_file {
            idle.set("ao", "pcm");
            idle.set("ao-pcm-file", &file.to_string_lossy());
        } else if std::env::var("CLARP_AUDIO_OUTPUT").is_ok_and(|o| o == "null") {
            idle.set("ao", "null");
        }
        // SAFETY: mpv is configured and has not yet been initialized.
        let code = unsafe { (lib.initialize)(mpv) };
        if code < 0 {
            // i18n: video player error: the player did not start
            return Err(format!(
                "{}: {}",
                // i18n: Playback error before the underlying video player error detail.
                clarp_core::tr!("Couldn't start the video player"),
                error_text(lib, code)
            ));
        }
        let mut api_type = *b"sw\0";
        let mut params = [
            RenderParam {
                kind: RENDER_PARAM_API_TYPE,
                data: api_type.as_mut_ptr().cast(),
            },
            RenderParam {
                kind: RENDER_PARAM_INVALID,
                data: std::ptr::null_mut(),
            },
        ];
        let mut render = std::ptr::null_mut();
        // SAFETY: initialized handle and a terminated software parameter list.
        let code = unsafe { (lib.render_create)(&mut render, mpv, params.as_mut_ptr()) };
        if code < 0 {
            // i18n: video player error: the video drawing did not start
            return Err(format!(
                "{}: {}",
                // i18n: Playback error before the underlying video renderer error detail.
                clarp_core::tr!("Couldn't start the video renderer"),
                error_text(lib, code)
            ));
        }
        idle.render = Ptr(render);
        Ok(idle)
    }

    fn set(&self, name: &str, value: &str) -> c_int {
        let (name, value) = (
            CString::new(name).expect("option"),
            CString::new(value).expect("value"),
        );
        // SAFETY: a live, exclusively owned handle and valid C strings.
        unsafe { (self.lib.set_option_string)(self.mpv.0, name.as_ptr(), value.as_ptr()) }
    }

    pub(super) fn handle(&self) -> *mut c_void {
        self.mpv.0
    }

    /// From here the player owns teardown, even if a thread fails to start.
    pub(super) fn transfer(mut self) -> (*mut c_void, *mut c_void) {
        let handles = (self.mpv.0, self.render.0);
        self.mpv = Ptr(std::ptr::null_mut());
        self.render = Ptr(std::ptr::null_mut());
        handles
    }
}

impl Drop for Empty {
    fn drop(&mut self) {
        // SAFETY: an empty decoder has no callback, event or render thread.
        // Both pointers are null after a successful transfer to a player.
        unsafe {
            if !self.render.0.is_null() {
                (self.lib.render_free)(self.render.0);
            }
            if !self.mpv.0.is_null() {
                (self.lib.terminate_destroy)(self.mpv.0);
            }
        }
    }
}
