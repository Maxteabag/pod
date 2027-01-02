//! Native child surface for the HTML5 decoder. The Slint player chooses its
//! geometry. The same loopback capability survives a move between windows.

use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use slint::ComponentHandle;

use super::{NOW, PlaybackBridge, current, floating, mpv, take_state};
use crate::panel_webview::{PreviewBounds, VideoChild, to_physical_bounds};

pub(super) struct WebVideo {
    server: super::video_server::Server,
    child: Option<VideoChild>,
    floating: bool,
    mount: u64,
    play_on_mount: bool,
    _timer: slint::Timer,
}

impl WebVideo {
    pub fn supported(window: &crate::AppWindow) -> bool {
        super::native_video_cards() && crate::panel_webview::is_supported(window)
    }

    pub fn start(
        source: Arc<super::video_source::VideoSource>,
        autoplay: bool,
    ) -> std::io::Result<Self> {
        let server =
            super::video_server::Server::start(&crate::platform::runtime::handle(), source)?;
        let timer = slint::Timer::default();
        timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(32),
            reconcile,
        );
        Ok(Self {
            server,
            child: None,
            floating: false,
            mount: 0,
            play_on_mount: autoplay,
            _timer: timer,
        })
    }

    fn detach(&mut self, state: &mut mpv::State) {
        self.child = None;
        self.mount += 1;
        if state.loaded {
            self.play_on_mount = !state.paused && !state.ended;
            state.loaded = false;
        }
    }

    pub fn script(&self, script: &str) {
        if let Some(child) = &self.child {
            child.script(script);
        }
    }
}

fn main_covered(window: &crate::AppWindow) -> bool {
    let overlay = window.get_overlay();
    window.get_switcher_open()
        || window.global::<crate::LinkHints>().get_active()
        || (!overlay.is_empty() && overlay != crate::publications_view::OVERLAY)
}

pub(super) fn hide_if_covered() {
    if let Some(window) = crate::window()
        && main_covered(&window)
    {
        NOW.with_borrow_mut(|now| {
            if let Some(web) = now.as_mut().and_then(|p| p.web.as_mut())
                && !web.floating
                && let Some(child) = &mut web.child
            {
                child.hide();
            }
        });
    }
}

pub(super) fn detach_floating() {
    NOW.with_borrow_mut(|now| {
        if let Some(p) = now.as_mut()
            && let Some(web) = &mut p.web
            && web.floating
        {
            web.detach(&mut p.state);
        }
    });
}

fn reconcile() {
    let Some(main) = crate::window() else { return };
    let pip = floating::window();
    let is_floating = pip.is_some();
    let (window, bridge) = if let Some(pip) = &pip {
        (pip.window(), pip.global::<PlaybackBridge>())
    } else {
        (main.window(), main.global::<PlaybackBridge>())
    };
    let stage = bridge.get_web_stage();
    let bounds = PreviewBounds {
        x: f64::from(stage.x),
        y: f64::from(stage.y),
        width: f64::from(stage.width),
        height: f64::from(stage.height),
    };
    let bounds = if is_floating { bounds } else { crate::panel_webview::beside_calls(&main, bounds) };
    let size = window.size();
    // A new secondary Slint window can be visible before winit has
    // created its native handle. Wait until there is a parent to mount on.
    let visible = window.is_visible()
        && !window.is_minimized()
        && crate::panel_webview::supports_window(window)
        && (is_floating
            || (!main_covered(&main)
                && (bridge.get_fullscreen()
                    || main.global::<crate::PublicationsBridge>().get_playing())))
        && to_physical_bounds(
            bounds,
            f64::from(window.scale_factor()),
            size.width,
            size.height,
        )
        .is_usable();

    // WebView2 pumps the Win32 message loop during initialization. Release
    // NOW before creating the controller and reject a late mount on return.
    thread_local! { static SYNCING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
    if SYNCING.replace(true) {
        return;
    }
    let mount = NOW.with_borrow_mut(|now| {
        let p = now.as_mut()?;
        let web = p.web.as_mut()?;
        if web.child.is_some() && web.floating != is_floating {
            web.detach(&mut p.state);
        }
        if !visible || p.state.failed.is_some() {
            if let Some(child) = web.child.as_mut() {
                child.hide();
            }
            return None;
        }
        if let Some(child) = web.child.as_mut() {
            return child
                .update(window, bounds)
                .err()
                .map(|error| Err((p.generation, error)));
        }
        web.mount += 1;
        web.floating = is_floating;
        Some(Ok((p.generation, web.mount, web.server.page.clone())))
    });
    if let Some(mount) = mount {
        match mount {
            Ok((generation, mount, page)) => {
                match VideoChild::new(window, bounds, &page, move |body| {
                    let body = body.to_owned();
                    let _ =
                        slint::invoke_from_event_loop(move || receive(generation, mount, &body));
                }) {
                    Ok(child) => NOW.with_borrow_mut(|now| {
                        if let Some(p) = now.as_mut().filter(|p| p.generation == generation)
                            && let Some(web) = &mut p.web
                            && web.mount == mount
                        {
                            web.child = Some(child);
                        }
                    }),
                    Err(error) => failed(generation, &error),
                }
            }
            Err((generation, error)) => failed(generation, &error),
        }
    }
    SYNCING.set(false);
    hide_if_covered();
}

fn failed(generation: u64, detail: &str) {
    eprintln!("clarp-slint: video WebView: {detail}");
    NOW.with_borrow_mut(|now| {
        if let Some(p) = now.as_mut().filter(|p| p.generation == generation) {
            p.web = None;
        }
    });
    take_state(
        generation,
        mpv::State {
            paused: true,
            // i18n: video player, error in the place of the picture
            failed: Some(clarp_core::tr!("Couldn’t play this video in Pod")),
            ..Default::default()
        },
    );
}

#[derive(Deserialize)]
struct Status {
    position: f64,
    duration: f64,
    paused: bool,
    ended: bool,
    seeking: bool,
    volume: f64,
    muted: bool,
    speed: f64,
}

fn receive(generation: u64, mount: u64, body: &str) {
    if !current(generation)
        || !NOW.with_borrow(|now| {
            now.as_ref()
                .and_then(|p| p.web.as_ref())
                .is_some_and(|web| web.mount == mount && web.child.is_some())
        })
    {
        return;
    }
    match body {
        "\"ready\"" => NOW.with_borrow_mut(|now| {
            if let Some(p) = now.as_mut()
                && let Some(web) = &mut p.web
            {
                web.script(&format!(
                    "playback.start({}, {}, {}, {}, {})",
                    p.state.position,
                    p.state.volume / 100.0,
                    p.state.muted,
                    p.state.speed,
                    web.play_on_mount
                ));
            }
        }),
        "\"error\"" => failed(generation, "HTML media load or decode failed"),
        "\"escape\"" => {
            if !super::key_pressed(
                &slint::SharedString::from(slint::platform::Key::Escape),
                false,
            ) {
                super::close_video();
            }
        }
        _ => {
            let Ok(status) = serde_json::from_str::<Status>(body) else {
                return;
            };
            let was_paused = NOW.with_borrow(|now| now.as_ref().is_some_and(|p| p.state.paused));
            if was_paused && !status.paused {
                super::quiet_other_sound();
            }
            take_state(
                generation,
                mpv::State {
                    loaded: true,
                    pause_observed: true,
                    paused: status.paused,
                    ended: status.ended,
                    seeking: status.seeking,
                    position: status.position,
                    duration: status.duration,
                    volume: status.volume,
                    muted: status.muted,
                    speed: status.speed,
                    ..Default::default()
                },
            );
        }
    }
}

pub(super) fn script(command: &str) -> bool {
    NOW.with_borrow(|now| {
        let Some(web) = now.as_ref().and_then(|p| p.web.as_ref()) else {
            return false;
        };
        web.script(command);
        true
    })
}
