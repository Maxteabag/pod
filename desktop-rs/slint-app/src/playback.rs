//! The in-app player for published audio and video: what `MediaPlayer`
//! (ui/playback.slint) shows and what its keys and buttons do.
//!
//! Video and audio use libmpv when available. On macOS and Windows, a
//! native WebView can play video directly through a scoped local stream.
//! Audio from the primary Host falls back to the app's own audio
//! (`platform::audio`, which plays a chat's audio cards). One item plays at a time: opening another,
//! `close`, or a change of Host ends it. Nothing starts making sound unless
//! the caller says the user asked to play.

use std::cell::RefCell;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use checkpoints::with_checkpoints;
use slint::{ComponentHandle, SharedString};

use crate::platform::{self, mpv};
use crate::{AppWindow, PlaybackBridge, control::bindings::*};
pub(crate) mod audio;
mod card;
pub(crate) use card::{audio_state, controls_card, open_publication, quick_ended, refresh_audio, show_card};
mod checkpoints;
mod controls;
pub(crate) mod progress;
mod seek;
pub use seek::{seek_by, seek_to};
#[cfg(feature = "e2e")]
pub use seek::settled as seek_settled;
mod client;
pub use client::{prepare, release_idle};
#[cfg(feature = "e2e")]
pub(crate) use client::discard_waveform;
mod waveform;
pub(crate) mod video_source;
#[cfg(any(feature = "embedded-webview", test))]
pub(crate) mod video_server;
#[cfg(feature = "embedded-webview")]
mod video_web;
mod floating;
pub(crate) use floating::set_window_opacity;
pub use floating::{check_route, restore_if_same};
#[cfg(feature = "e2e")]
pub(crate) use floating::{inspect as floating_state, level as floating_opacity, press as floating_key};
pub(crate) use waveform::from_download as audio_downloaded;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Video,
    Audio,
}

/// An item to play.
#[derive(Clone)]
pub struct Request {
    /// Playback and checkpoint identity, independent of the gallery selection key.
    pub key: String,
    /// The chat it was published in, as the engine knows it (a peer
    /// Host's is prefixed): its media comes from that chat's Host with that
    /// Host's token, never another's; an unread peer's item doesn't play.
    pub session: String,
    pub kind: Kind,
    /// The artifact's media on the Host (`/media/...`); only the Host's own
    /// media plays.
    pub path: String,
    pub title: String,
    pub filename: String,
    pub poster: Option<slint::Image>,
    /// The length the artifact gives, until the media says its own.
    pub duration_ms: i64,
    /// Play at once (the user chose Play); otherwise open paused.
    pub autoplay: bool,
}

/// Seconds the arrow keys move; with Shift, and J/L.
const STEP: f64 = 5.0;
const LONG_STEP: f64 = 30.0;
const JUMP: f64 = 10.0;

struct Playing {
    card: Option<card::Card>,
    artifact: String,
    session: String,
    kind: Kind,
    path: String,
    /// The length the artifact gave, in seconds.
    length: f64,
    video: Option<mpv::Player>,
    video_source: Option<Arc<video_source::VideoSource>>,
    #[cfg(feature = "embedded-webview")]
    web: Option<video_web::WebVideo>,
    system_download: Option<tokio::task::JoinHandle<()>>,
    state: mpv::State,
    drag: Option<controls::Drag>,
    seek: seek::Intent,
    waveform: waveform::Request,
    rate: f64,
    /// Where an audio item starts once its sound does.
    start: Option<f64>,
    /// Reports where the user is in an audio artifact.
    watch: Option<progress::Watch>,
    /// Last position flushed to disk for this video (seconds).
    last_persisted_pos: f64,
    /// Tells this item's late updates from a newer one's.
    generation: u64,
    /// Follows the app's audio while it plays an audio item (no libmpv).
    ticker: Option<slint::Timer>,
    /// The window was fullscreen before the player made it so.
    was_fullscreen: bool,
}

impl Playing {
    fn web_video(&self) -> bool {
        #[cfg(feature = "embedded-webview")]
        { self.web.is_some() }
        #[cfg(not(feature = "embedded-webview"))]
        { false }
    }
}

thread_local! {
    static NOW: RefCell<Option<Playing>> = const { RefCell::new(None) };
    static GENERATION: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// Persisted resume position (seconds) for a video key, if any.
pub fn saved_position(key: &str) -> Option<f64> {
    with_checkpoints(|store| store.resume_position(key))
}

/// Wires the bridge's buttons and keys (once, with the window).
pub fn install(window: &AppWindow) {
    wire(&window.global::<PlaybackBridge>());
    window.window().on_close_requested(|| {
        if NOW.with_borrow(|now| now.as_ref().is_some_and(Playing::web_video)) {
            close();
        } else {
            floating::close();
        }
        slint::CloseRequestResponse::HideWindow
    });
}

fn wire(bridge: &PlaybackBridge<'_>) {
    bridge.bind_toggle(toggle);
    bridge.bind_open_system_player(open_system_player);
    bridge.bind_close_video(close_video);
    #[cfg(feature = "embedded-webview")]
    bridge.bind_video_visibility_changed(video_web::hide_if_covered);
    bridge.bind_toggle_floating(|| { floating::toggle(); });
    controls::install(bridge);
    bridge.bind_seek_to(|seconds| seek_to(f64::from(seconds)));
    bridge.bind_seek_by(|seconds| seek_by(f64::from(seconds)));
    bridge.bind_toggle_mute(toggle_mute);
    bridge.bind_set_volume(|volume| set_volume(f64::from(volume)));
    bridge.bind_toggle_fullscreen(toggle_fullscreen);
    bridge.bind_silence_audio_queue(|| {
        platform::audio::with(platform::audio::Audio::silence);
    });
    bridge.bind_surface_resized(|w, h| {
        NOW.with(|now| {
            if let Some(video) = now.borrow().as_ref().and_then(|p| p.video.as_ref()) {
                video.resize(w.max(0) as u32, h.max(0) as u32);
            }
        });
    });
    bridge.bind_key(|key, shift| key_pressed(&key, shift));
}

/// On these desktop backends the regular card action opens the in-app player.
pub(crate) fn native_video_cards() -> bool {
    cfg!(any(target_os = "macos", windows))
        || cfg!(feature = "e2e") && std::env::var_os("CLARP_TEST_WEB_VIDEO").is_some()
}

/// Whether an item is open in the player.
pub(crate) fn recording_active() -> bool {
    NOW.with_borrow(|now| now.as_ref().is_some_and(|p| p.artifact.starts_with("recording:") && p.session.is_empty()))
}

pub fn active() -> bool {
    NOW.with(|now| now.borrow().is_some())
}

/// Stop even a paused player and retire the old media client's caches.
pub fn endpoint_changed() {
    close();
    client::retire();
    if let Some(window) = crate::window() {
        let gallery = window.global::<crate::PublicationsBridge>();
        if gallery.get_playing() {
            gallery.set_playing(false);
            if let Some(app) = crate::app() && crate::publications_view::is_open(&app) {
                crate::commands::show_hints(&app, &window);
            }
        }
    }
}

pub fn shutdown() {
    release_idle();
    close();
    progress::drain();
    checkpoints::drain();
}

/// Opens `request` in the player, ending whatever played before.
pub fn open(app: &crate::App, request: Request) {
    open_item(app, request, None);
}

fn open_item(app: &crate::App, request: Request, card: Option<card::Card>) {
    close();
    let Some(window) = crate::window() else { return };
    let generation = GENERATION.with(|g| {
        g.set(g.get() + 1);
        g.get()
    });
    let bridge = window.global::<PlaybackBridge>();
    bridge.set_kind(match request.kind {
        Kind::Video => "video",
        Kind::Audio => "audio",
    }.into());
    bridge.set_title(request.title.as_str().into());
    bridge.set_has_poster(request.poster.is_some());
    bridge.set_poster(request.poster.clone().unwrap_or_default());
    bridge.set_frame(slint::Image::default());
    bridge.set_has_frame(false);
    bridge.set_playing(false);
    let start = card.as_ref().and_then(|card| card.start).filter(|at| *at > 0.0);
    let resume_at = if request.kind == Kind::Video { saved_position(&request.key) } else { start };
    bridge.set_position(resume_at.unwrap_or(0.0) as f32);
    let length = request.duration_ms.max(0) as f64 / 1000.0;
    bridge.set_duration(length as f32);
    bridge.set_message(SharedString::new());
    bridge.set_has_volume(false);
    bridge.set_opening_system_player(false);
    bridge.set_web_video(false);
    bridge.set_has_system_player(false);
    bridge.set_rate(1.0);
    bridge.set_item_generation(generation as i32);
    bridge.set_fullscreen(false);
    // Only the Host's own media plays.
    let path = request.path.trim().to_owned();
    let on_host = path.starts_with('/') && !path.starts_with("//");
    let quick = card.as_ref().is_some_and(|c| c.surface == card::Surface::Quick);
    let watch = card.as_ref().filter(|_| request.kind == Kind::Audio).map(|card| {
        let known = app.engine.borrow().playback_place(&card.id).map_or(0, |kept| kept.updated_at_ms);
        progress::Watch::new(&card.id, known)
    });
    let mut playing = Playing {
        card,
        start,
        watch,
        artifact: request.key.clone(),
        session: request.session.clone(),
        kind: request.kind,
        path: path.clone(),
        length,
        video: None,
        video_source: None,
        #[cfg(feature = "embedded-webview")]
        web: None,
        system_download: None,
        drag: None,
        seek: Default::default(),
        waveform: Default::default(),
        rate: 1.0,
        state: mpv::State { paused: true, speed: 1.0, volume: 100.0, position: resume_at.unwrap_or(0.0), ..mpv::State::default() },
        last_persisted_pos: resume_at.unwrap_or(0.0),
        generation,
        ticker: None,
        was_fullscreen: window.window().is_fullscreen(),
    };
    let host_owned_media = (request.key.starts_with("recording:") && path.starts_with("/recordings/"))
        || (request.key.starts_with("dashboard:")
            && (path.starts_with("/dashboards/") || path.starts_with("/media/")));
    let endpoint = client::select(app, &request.session, host_owned_media);
    let primary = endpoint.is_some() && !clarp_core::all_hosts::is_peer_session(&request.session);
    let missing = if quick && primary { None } else { mpv::unavailable() };
    if request.kind == Kind::Video && native_video_cards()
        && clarp_engine::publications::host_media_path(&path).is_some()
        && let Some((base, token)) = &endpoint
    {
        playing.video_source = Some(Arc::new(video_source::VideoSource::new(
            client::transport(base.clone(), token), path.clone(), request.filename.clone(),
        )));
        bridge.set_has_system_player(true);
    }
    match (request.kind, missing) {
        _ if !on_host => bridge.set_message(
            if request.kind == Kind::Video {
                // i18n: video card, note: the video is not on this computer
                clarp_core::tr!("Video unavailable")
            } else {
                // i18n: audio card, note: the audio is not on this computer
                clarp_core::tr!("Audio unavailable")
            }
            .into(),
        ),
        (Kind::Audio, ref unavailable) if primary && (quick || unavailable.is_some()) => {
            start_audio_fallback(&mut playing, request.autoplay);
        }
        (_, Some(why)) => {
            if !start_web_video(&mut playing, &window, request.autoplay) {
                bridge.set_message(why.into());
            }
        }
        (_, None) => {
            if let Some((base, token)) = endpoint {
                let base_str = base.as_str().to_owned();
                let api = client::transport(base, &token);
                if request.autoplay {
                    quiet_other_sound();
                }
                bridge.set_preparing(true);
                match mpv::Player::open(api, platform::runtime::handle(), &base_str, &path, request.autoplay, resume_at, deliverer(generation)) {
                    Ok(player) => {
                        playing.video = Some(player);
                        bridge.set_has_volume(true);
                    }
                    Err(error) if request.kind == Kind::Audio && primary => {
                        eprintln!("clarp-slint audio: decoder setup failed: {error}");
                        start_audio_fallback(&mut playing, request.autoplay);
                    }
                    Err(error) => {
                        if !start_web_video(&mut playing, &window, request.autoplay) {
                            eprintln!("clarp-slint video: {error}");
                            bridge.set_preparing(false);
                            bridge.set_message(error.into());
                        }
                    }
                }
            } else {
                // i18n: media player note: the computer that holds this media is not connected
                bridge.set_message(clarp_core::tr!("Not connected to its computer").into());
            }
        }
    }
    let rodio = playing.ticker.is_some();
    bridge.set_has_rate(playing.video.is_some() || playing.web_video() || rodio);
    NOW.with(|now| *now.borrow_mut() = Some(playing));
    refresh_overlays(app);
    if request.kind == Kind::Audio {
        card::bind_clock();
        card::refresh_audio();
    }
    if rodio {
        follow_audio();
    }
}

fn start_web_video(playing: &mut Playing, window: &AppWindow, autoplay: bool) -> bool {
    #[cfg(feature = "embedded-webview")]
    if let Some(source) = &playing.video_source && video_web::WebVideo::supported(window) {
        match video_web::WebVideo::start(source.clone(), autoplay) {
            Ok(web) => {
                playing.web = Some(web);
                let bridge = window.global::<PlaybackBridge>();
                bridge.set_web_video(true);
                bridge.set_preparing(true);
                return true;
            }
            Err(error) => eprintln!("clarp-slint: could not start the video WebView server: {error}"),
        }
    }
    #[cfg(not(feature = "embedded-webview"))]
    let _ = (playing, window, autoplay);
    false
}

fn close_video() {
    if let Some(window) = crate::window() {
        crate::publications_view::close_player(&window);
    }
    if active() {
        close();
    }
}

fn open_system_player() {
    let (Some(app), Some(window)) = (crate::app(), crate::window()) else { return };
    if !card::reconcile_card(&app) {
        return;
    }
    let starting = NOW.with_borrow_mut(|now| {
        let Some(p) = now.as_mut() else { return false };
        let Some(source) = p.video_source.clone() else { return false };
        if p.system_download.is_some() {
            return false;
        }
        let generation = p.generation;
        p.system_download = Some(platform::runtime::handle().spawn(async move {
            let result = source.save().await;
            let _ = slint::invoke_from_event_loop(move || finish_system_open(generation, result));
        }));
        true
    });
    if starting {
        let bridge = window.global::<PlaybackBridge>();
        bridge.set_opening_system_player(true);
        floating::state(&bridge);
    }
}

fn finish_system_open(generation: u64, result: Result<tempfile::TempPath, String>) {
    let (Some(app), Some(window)) = (crate::app(), crate::window()) else { return };
    if !current(generation) || !card::reconcile_card(&app) {
        return;
    }
    NOW.with_borrow_mut(|now| {
        if let Some(p) = now.as_mut() {
            p.system_download = None;
        }
    });
    let bridge = window.global::<PlaybackBridge>();
    bridge.set_opening_system_player(false);
    floating::state(&bridge);
    let result = result.and_then(|path| {
        platform::opener::open_path(&path)?;
        path.keep().map_err(|error| error.to_string())?;
        Ok(())
    });
    match result {
        Ok(()) if bridge.get_playing() => toggle(),
        Err(error) => {
            app.engine.borrow_mut().report_error(&clarp_core::tr!("Couldn't open it: {}", error));
            crate::pump_now(&app);
        }
        _ => {}
    }
}

fn start_audio_fallback(playing: &mut Playing, autoplay: bool) {
    if autoplay {
        platform::audio::with(|audio| {
            audio.toggle_media(&playing.artifact, &playing.path);
            start_at(audio, &playing.artifact, playing.start);
        });
    }
    if playing.card.as_ref().is_some_and(|c| c.surface == card::Surface::Quick) {
        playing.ticker = Some(slint::Timer::default());
    } else {
        start_ticker(playing);
    }
}

fn start_at(audio: &mut platform::audio::Audio, artifact: &str, start: Option<f64>) {
    if let Some(at) = start.and_then(|at| Duration::try_from_secs_f64(at).ok()) {
        audio.seek_media_to(artifact, at);
    }
}

fn start_ticker(playing: &mut Playing) {
    let ticker = slint::Timer::default();
    ticker.start(slint::TimerMode::Repeated, Duration::from_millis(200), follow_audio);
    playing.ticker = Some(ticker);
}

/// Ends the open item: its sound stops at once, the player is torn down,
/// and a fullscreen it made is left.
pub fn close() {
    crate::artifacts_view::cancel_video_open();
    if let Some(app) = crate::app() {
        progress::look(&app);
    }
    let Some(playing) = NOW.with(|now| now.borrow_mut().take()) else { return };
    seek::save(&playing);
    #[cfg(feature = "embedded-webview")]
    drop(playing.web);
    if let Some(download) = playing.system_download {
        download.abort();
    }
    floating::close();
    if playing.ticker.is_some() {
        platform::audio::with(|audio| audio.stop_media(&playing.artifact));
    }
    if playing.kind == Kind::Audio && playing.card.is_some() {
        card::refresh_audio();
    }
    drop(playing.video);
    if let Some(window) = crate::window() {
        let bridge = window.global::<PlaybackBridge>();
        window.global::<crate::NativeBridge>().set_active_media_key(SharedString::new());
        window.global::<crate::ArtifactBridge>().set_player_audio(SharedString::new());
        let panel = window.global::<crate::ArtifactPanelBridge>();
        if panel.get_mode() == "audio" {
            panel.set_mode("report".into());
            panel.set_audio_index(-1);
        }
        if bridge.get_fullscreen() && !playing.was_fullscreen {
            window.window().set_fullscreen(false);
        }
        bridge.set_fullscreen(false);
        bridge.set_kind(SharedString::new());
        bridge.set_has_rate(false);
        bridge.set_web_video(false);
        bridge.set_has_system_player(false);
        bridge.set_opening_system_player(false);
        bridge.set_waveform(slint::Image::default());
        bridge.set_has_waveform(false);
        bridge.set_frame(slint::Image::default());
        bridge.set_has_frame(false);
        bridge.set_playing(false);
        bridge.set_preparing(false);
        bridge.set_message(SharedString::new());
        clear_overlay_bridge(&bridge);
    }
    crate::motion::sync_now();
}

/// A key in the player. Escape is taken only to leave fullscreen; otherwise
/// it is left to the viewer, which closes (and calls `close`).
pub fn key_pressed(key: &str, shift: bool) -> bool {
    use slint::platform::Key;
    if !active() {
        return false;
    }
    let is = |k: Key| key == SharedString::from(k).as_str();
    let (video, sound) = NOW.with(|now| now.borrow().as_ref().map_or((false, false), |p| (p.kind == Kind::Video, p.video.is_some() || p.web_video())));
    let chord = if is(Key::Escape) { "Escape".into() }
        else if key == " " { "Space".into() } else { key.to_ascii_uppercase() };
    let action = crate::keymap::local_action("playback", &chord);
    if action == Some("media-close") {
        if floating::escape() { return true; }
        let full = crate::window().is_some_and(|w| w.global::<PlaybackBridge>().get_fullscreen());
        if full {
            toggle_fullscreen();
        }
        return full;
    }
    match action.unwrap_or(key) {
        "media-toggle" => toggle(),
        "j" | "J" => seek_by(-JUMP),
        "l" | "L" => seek_by(JUMP),
        "media-mute" if sound => toggle_mute(),
        "s" | "S" => return controls::cycle_rate(),
        "media-float" => return floating::toggle(),
        "media-fullscreen" if video => toggle_fullscreen(),
        _ if is(Key::LeftArrow) => seek_by(if shift { -LONG_STEP } else { -STEP }),
        _ if is(Key::RightArrow) => seek_by(if shift { LONG_STEP } else { STEP }),
        _ if is(Key::Home) => seek_to(0.0),
        _ if is(Key::End) => seek_to(f64::MAX),
        _ if is(Key::UpArrow) && sound => nudge_volume(5.0),
        _ if is(Key::DownArrow) && sound => nudge_volume(-5.0),
        _ => return false,
    }
    true
}

/// Play or pause.
pub fn toggle() {
    if let Some(app) = crate::app() && !card::reconcile_card(&app) {
        crate::artifacts_view::unavailable(&app);
        return;
    }
    #[cfg(feature = "embedded-webview")]
    if video_web::script("playback.toggle()") { return; }
    if controls::toggle_during_drag() { return; }
    let Some((rodio, artifact, path)) = NOW.with(|now| now.borrow().as_ref().map(|p| (p.ticker.is_some(), p.artifact.clone(), p.path.clone()))) else { return };
    match rodio {
        false => {
            let resume = NOW.with(|now| {
                let now = now.borrow();
                let playing = now.as_ref()?;
                let video = playing.video.as_ref()?;
                let resume = playing.state.paused || playing.state.ended;
                if resume && playing.state.ended {
                    video.seek_to(0.0);
                }
                video.set_paused(!resume);
                Some(resume)
            });
            if resume == Some(true) {
                quiet_other_sound();
            }
        }
        true => {
            let retry = platform::audio::with(|audio| {
                audio.media().is_none_or(|m| m.artifact != artifact
                    || matches!(m.state, platform::audio::MediaState::Failed(_)))
            }).unwrap_or(true);
            if retry && let Some(app) = crate::app()
                && NOW.with_borrow(|now| now.as_ref().is_some_and(|p| !card::may_retry(&app, p)))
            {
                crate::artifacts_view::unavailable(&app);
                return;
            }
            let (rate, start) = NOW.with(|now| now.borrow().as_ref().map_or((1.0, None), |p| (p.rate, p.start)));
            platform::audio::with(|audio| {
                audio.toggle_media(&artifact, &path);
                if retry {
                    start_at(audio, &artifact, start);
                }
                audio.set_media_rate(&artifact, rate);
            });
            follow_audio();
        }
    }
}

#[cfg(feature = "e2e")]
pub fn observed_rate() -> Option<f64> {
    NOW.with(|now| now.borrow().as_ref().map(|p| p.state.speed))
}

pub fn toggle_mute() {
    #[cfg(feature = "embedded-webview")]
    if video_web::script("playback.mute()") { return; }
    NOW.with(|now| {
        let now = now.borrow();
        if let Some(playing) = now.as_ref()
            && let Some(video) = &playing.video
        {
            video.set_muted(!playing.state.muted);
        }
    });
}

pub fn set_volume(volume: f64) {
    #[cfg(feature = "embedded-webview")]
    if video_web::script(&format!("playback.volume({})", volume.clamp(0.0, 100.0) / 100.0)) { return; }
    NOW.with(|now| {
        let now = now.borrow();
        if let Some(video) = now.as_ref().and_then(|p| p.video.as_ref()) {
            video.set_volume(volume);
            video.set_muted(false);
        }
    });
}

fn nudge_volume(delta: f64) {
    let volume = NOW.with(|now| now.borrow().as_ref().map(|p| p.state.volume));
    if let Some(volume) = volume {
        set_volume((volume + delta).clamp(0.0, 100.0));
    }
}

/// The picture fills the whole window, or goes back into the viewer.
pub fn toggle_fullscreen() {
    let Some(window) = crate::window() else { return };
    let Some(was) = NOW.with(|now| now.borrow().as_ref().filter(|p| p.kind == Kind::Video).map(|p| p.was_fullscreen)) else { return };
    if floating::toggle_fullscreen() { return; }
    let bridge = window.global::<PlaybackBridge>();
    let full = !bridge.get_fullscreen();
    bridge.set_fullscreen(full);
    if full || !was {
        window.window().set_fullscreen(full);
    }
}

/// A video about to sound: speech and a chat's audio clip stop.
pub(crate) fn quiet_other_sound() {
    platform::audio::with(|audio| {
        audio.quiet();
        if let Some(artifact) = audio.media().map(|m| m.artifact.clone()) {
            audio.stop_media(&artifact);
        }
    });
}

/// Where the audio item is, when it is the one the audio plays.
fn audio_position(artifact: &str) -> Option<f64> {
    platform::audio::with(|audio| audio.media().filter(|m| m.artifact == artifact).map(|m| m.position().as_secs_f64())).flatten()
}

pub(crate) fn quick_only() -> bool {
    NOW.with_borrow(|now| now.as_ref().is_some_and(card::quick))
}

/// The audio item's state into the bridge.
pub(crate) fn follow_audio() {
    let Some(window) = crate::window() else { return };
    let Some((artifact, length)) = NOW.with(|now| now.borrow().as_ref().filter(|p| p.ticker.is_some()).map(|p| (p.artifact.clone(), p.length))) else { return };
    use platform::audio::MediaState;
    let media = platform::audio::with(|audio| audio.media().filter(|m| m.artifact == artifact).map(|m| (m.state.clone(), m.position().as_secs_f64(), m.generation))).flatten();
    let bridge = window.global::<PlaybackBridge>();
    waveform::follow_download(media.as_ref().and_then(|(state, _, id)| {
        (!matches!(state, MediaState::Failed(_))).then_some(*id)
    }), &bridge);
    let (playing, preparing, message, at) = match media.map(|(state, position, _)| (state, position)) {
        Some((MediaState::Playing, at)) => (true, false, String::new(), at),
        Some((MediaState::Paused, at)) => (false, false, String::new(), at),
        Some((MediaState::Preparing, at)) => (false, true, String::new(), at),
        Some((MediaState::Failed(why), _)) => (false, false, why, 0.0),
        None => (false, false, String::new(), 0.0),
    };
    let at = if length > 0.0 { at.min(length) } else { at };
    bridge.set_playing(playing);
    bridge.set_preparing(preparing);
    bridge.set_message(message.into());
    bridge.set_position(at as f32);
    floating::state(&bridge);
}

/// Hands the player's updates for item `generation` to the UI thread: the
/// state as it comes, and of the pictures only the newest not yet shown.
fn deliverer(generation: u64) -> impl Fn(mpv::Update) + Send + Sync + 'static {
    let waiting: Arc<Mutex<Option<slint::SharedPixelBuffer<slint::Rgba8Pixel>>>> = Arc::default();
    move |update| match update {
        mpv::Update::State(state) => {
            let _ = slint::invoke_from_event_loop(move || take_state(generation, state));
        }
        mpv::Update::Frame(buffer) => {
            let first = waiting.lock().expect("frame slot").replace(buffer).is_none();
            if first {
                let waiting = waiting.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(buffer) = waiting.lock().expect("frame slot").take() {
                        take_frame(generation, buffer);
                    }
                });
            }
        }
    }
}

fn current(generation: u64) -> bool {
    NOW.with(|now| now.borrow().as_ref().is_some_and(|p| p.generation == generation))
}

fn take_frame(generation: u64, buffer: slint::SharedPixelBuffer<slint::Rgba8Pixel>) {
    if !current(generation) {
        return;
    }
    let Some(window) = crate::window() else { return };
    let bridge = window.global::<PlaybackBridge>();
    bridge.set_frame(slint::Image::from_rgba8(buffer));
    bridge.set_has_frame(true);
    floating::frame(&bridge);
    #[cfg(feature = "e2e")]
    crate::e2e::playback_timing::frame(&window);
}

fn take_state(generation: u64, mut state: mpv::State) {
    let length = NOW.with(|now| {
        let mut now = now.borrow_mut();
        let playing = now.as_mut().filter(|p| p.generation == generation)?;
        let was_paused = playing.state.paused;
        if playing.kind == Kind::Audio && playing.card.is_some()
            && (was_paused != state.paused || playing.state.loaded != state.loaded
                || playing.state.buffering != state.buffering || playing.state.ended != state.ended
                || playing.state.failed != state.failed)
        {
            card::refresh_audio();
        }
        let settled = seek::update(playing, &mut state);
        playing.state = state.clone();
        waveform::on_state(playing);
        let duration = if state.duration > 0.0 { state.duration } else { playing.length };
        if seek::may_record(playing, &state) {
            if state.ended {
                playing.last_persisted_pos = 0.0;
                with_checkpoints(|store| {
                    if store.clear(&playing.artifact) {
                        store.persist();
                    }
                });
            } else {
                let paused_now = state.paused && !was_paused;
                let moved = (state.position - playing.last_persisted_pos).abs() >= 3.0;
                with_checkpoints(|store| {
                    let changed = if settled {
                        store.record_seek(&playing.artifact, state.position, duration, now_ms())
                    } else {
                        store.record(&playing.artifact, state.position, duration, now_ms())
                    };
                    if changed && (settled || paused_now || moved) {
                        store.persist();
                        playing.last_persisted_pos = state.position;
                    }
                });
            }
        }
        Some((playing.length, card::quick(playing)))
    });
    let Some((length, quick)) = length else { return };
    if quick && state.ended && state.failed.is_none() {
        close();
        return;
    }
    let Some(window) = crate::window() else { return };
    let bridge = window.global::<PlaybackBridge>();
    bridge.set_playing(!state.paused && !state.ended && state.failed.is_none());
    bridge.set_preparing(state.failed.is_none() && (!state.loaded || state.buffering));
    bridge.set_position(state.position as f32);
    bridge.set_duration((if state.duration > 0.0 { state.duration } else { length }) as f32);
    bridge.set_volume(state.volume as f32);
    bridge.set_muted(state.muted);
    bridge.set_rate(state.speed as f32);
    if state.failed.is_some() { bridge.set_has_rate(false); bridge.set_has_volume(false); }
    bridge.set_message(state.failed.unwrap_or_default().into());
    floating::state(&bridge);
}

fn clear_overlay_bridge(bridge: &PlaybackBridge<'_>) {
    bridge.set_voice_recording(false);
    bridge.set_voice_transcribing(0);
    bridge.set_voice_label(SharedString::new());
    bridge.set_audio_queue_count(0);
    bridge.set_audio_queue_playing(false);
    bridge.set_audio_queue_label(SharedString::new());
    bridge.set_work_active(false);
    bridge.set_work_label(SharedString::new());
    bridge.set_work_progress(-1.0);
}

/// Computes determinate plan progress `(done, total)` from the active turn's latest plan item.
fn plan_progress(engine: &clarp_engine::Engine, session: &str) -> Option<(usize, usize)> {
    let view = engine.live_view(session).filter(|_| engine.live_active(session))?;
    for item in view.items().into_iter().rev() {
        let Some(steps) = item
            .get("plan")
            .and_then(|p| p.get("steps"))
            .and_then(|s| s.as_array())
        else {
            continue;
        };
        if steps.is_empty() {
            continue;
        }
        let done = steps
            .iter()
            .filter_map(|s| s.as_object())
            .filter(|s| s.get("status").and_then(|v| v.as_str()) == Some("completed"))
            .count();
        return Some((done, steps.len()));
    }
    None
}

/// Updates the video player's live overlays (voice recording/transcription waves,
/// audio queue waiting to play, and the agent's working progress bar).
pub fn refresh_overlays(app: &crate::App) {
    let session = NOW.with(|now| {
        now.borrow()
            .as_ref()
            .filter(|p| p.kind == Kind::Video)
            .map(|p| p.session.clone())
    });
    let Some(video_session) = session else { return };
    let Some(window) = crate::window() else { return };
    let bridge = window.global::<PlaybackBridge>();

    // 1. Voice recording & transcription waves.
    let (recording, transcribing, queue_count, audio_playing, audio_paused) = platform::audio::with(|audio| {
        (
            audio.recording(),
            audio.transcriptions_in_flight(),
            audio.queued_clips() as i32,
            audio.playing(),
            audio.paused(),
        )
    })
    .unwrap_or((false, 0, 0, false, false));

    let voice_label = if recording {
        // i18n: video overlay, badge while voice dictation is recording
        clarp_core::tr!("Listening…")
    } else if transcribing == 1 {
        // i18n: video overlay, badge while one voice recording is being transcribed
        clarp_core::tr!("Transcribing…")
    } else if transcribing > 1 {
        // i18n: video overlay, badge while several voice recordings are being transcribed; {} is how many
        clarp_core::tr!("{} transcribing…", transcribing)
    } else {
        String::new()
    };

    // 2. Audio queue (clips waiting to play / currently playing).
    let audio_active = audio_playing || audio_paused;
    let audio_queue_label = match (audio_playing, audio_paused, queue_count) {
        (true, _, 0) => {
            // i18n: video overlay, badge when an agent voice clip is playing
            clarp_core::tr!("Voice playing")
        }
        (true, _, 1) => {
            // i18n: video overlay, badge when an agent voice clip is playing and 1 clip waits
            clarp_core::tr!("Voice playing, 1 waiting")
        }
        (true, _, n) => {
            // i18n: video overlay, badge when an agent voice clip is playing and several clips wait; {} is how many
            clarp_core::tr!("Voice playing, {} waiting", n)
        }
        (false, true, 0) => {
            // i18n: video overlay, badge when an agent voice clip is paused
            clarp_core::tr!("Voice paused")
        }
        (false, true, n) => {
            // i18n: video overlay, badge when an agent voice clip is paused and clips wait; {} is how many
            clarp_core::tr!("Voice paused, {} waiting", n)
        }
        (false, false, 1) => {
            // i18n: video overlay, badge when 1 agent voice clip is queued to play
            clarp_core::tr!("1 audio clip waiting")
        }
        (false, false, n) if n > 1 => {
            // i18n: video overlay, badge when several agent voice clips are queued to play; {} is how many
            clarp_core::tr!("{} audio clips waiting", n)
        }
        _ => String::new(),
    };

    // 3. Agent's working progress bar.
    let (work_active, work_label, work_progress) = {
        let engine = app.engine.borrow();
        let target = if !video_session.is_empty() {
            video_session.as_str()
        } else {
            engine.selected_session()
        };
        if target.is_empty() {
            (false, String::new(), -1.0f32)
        } else {
            let agent = engine.roster().find(target);
            let busy = agent.is_some_and(|a| a.busy);
            let (live_text, live_busy, _, _) = crate::live_view::status(&engine, target);
            let active = busy || live_busy;
            if !active {
                (false, String::new(), -1.0f32)
            } else {
                let name = agent
                    .map(|a| a.persona.as_str())
                    .filter(|n| !n.is_empty())
                    .unwrap_or(target);
                let plan = plan_progress(&engine, target);
                let base_text = if !live_text.is_empty() {
                    live_text
                } else {
                    // i18n: video overlay, fallback working status for an agent
                    clarp_core::tr!("Working…")
                };
                let label = match plan {
                    Some((done, total)) if total > 0 => {
                        // i18n: video overlay, working progress with step count; {0} agent name, {1} status, {2} done, {3} total
                        clarp_core::tr!("{0}: {1}, {2}/{3}", name, base_text, done, total)
                    }
                    _ => format!("{name}: {base_text}"),
                };
                let progress = match plan {
                    Some((done, total)) if total > 0 => (done as f32 / total as f32).clamp(0.0, 1.0),
                    _ => -1.0,
                };
                (true, label, progress)
            }
        }
    };

    let prev_anim = bridge.get_voice_recording()
        || bridge.get_voice_transcribing() > 0
        || bridge.get_work_active();
    let next_anim = recording || transcribing > 0 || work_active;

    bridge.set_voice_recording(recording);
    bridge.set_voice_transcribing(transcribing);
    bridge.set_voice_label(voice_label.into());
    bridge.set_audio_queue_count(queue_count);
    bridge.set_audio_queue_playing(audio_active);
    bridge.set_audio_queue_label(audio_queue_label.into());
    bridge.set_work_active(work_active);
    bridge.set_work_label(work_label.into());
    bridge.set_work_progress(work_progress);
    floating::overlays(&bridge);

    if prev_anim != next_anim {
        crate::motion::sync_now();
    }
}
