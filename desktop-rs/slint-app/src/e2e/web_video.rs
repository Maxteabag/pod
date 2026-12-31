//! Exercise the opt-in embedded decoder on a private X11 display.

use clarp_core::chat_key::Session;
use slint::ComponentHandle;

use super::{
    check,
    playback_checks::{bridge, video},
    requests, run_stages,
};
use crate::{PublicationsBridge, playback, publications_view};

pub(super) fn run() {
    run_stages(vec![
        (
            "open HTML5 video",
            Box::new(|app, window, _| {
                if app.engine.borrow().connection_state() != "live"
                    || !crate::panel_webview::is_supported(window)
                {
                    return false;
                }
                check(
                    crate::platform::mpv::unavailable().is_some(),
                    "the test disabled libmpv",
                );
                let Some(owner) = crate::app() else {
                    return false;
                };
                publications_view::open(&owner, window, "rachel");
                let mut clip = video();
                clip.filename = "clip.webm".into();
                clip.autoplay = true;
                playback::open(app, clip);
                window.global::<PublicationsBridge>().set_playing(true);
                check(
                    bridge(window).get_web_video(),
                    "video selected the HTML5 renderer",
                );
                true
            }),
        ),
        (
            "decode, play and pause",
            Box::new(|_, window, _| {
                let player = bridge(window);
                if player.get_position() < 0.4 || !player.get_playing() {
                    return false;
                }
                check(
                    (player.get_duration() - 12.0).abs() < 0.3,
                    "the native decoder reported the video duration",
                );
                let reads = requests("GET", "/media/playback-video");
                check(
                    !reads.is_empty()
                        && reads.iter().all(|read| {
                            read["authorization"] == "Bearer probe-token"
                                && read["range"]
                                    .as_str()
                                    .is_some_and(|range| range.starts_with("bytes="))
                        }),
                    "only the app fetched authenticated Host video ranges",
                );
                player.invoke_toggle();
                player.invoke_seek_to(8.0);
                player.invoke_cycle_rate();
                true
            }),
        ),
        (
            "seek, change speed, and enter fullscreen",
            Box::new(|_, window, _| {
                let player = bridge(window);
                if player.get_playing()
                    || (player.get_position() - 8.0).abs() > 0.3
                    || player.get_rate() < 1.2
                {
                    return false;
                }
                player.invoke_toggle_fullscreen();
                check(
                    player.get_fullscreen(),
                    "the HTML5 video moved into the fullscreen stage",
                );
                player.invoke_toggle();
                true
            }),
        ),
        (
            "resume and open a system copy",
            Box::new(|_, window, _| {
                let player = bridge(window);
                if !player.get_playing() || player.get_position() < 8.5 {
                    return false;
                }
                player.invoke_open_system_player();
                true
            }),
        ),
        (
            "verify the system copy and close",
            Box::new(|_, window, _| {
                let recorded = std::env::var_os("CLARP_TEST_OPEN_URL")
                    .and_then(|path| std::fs::read_to_string(path).ok())
                    .unwrap_or_default();
                let Some(path) = recorded
                    .lines()
                    .find_map(|line| line.strip_prefix("file://"))
                else {
                    return false;
                };
                let expected =
                    std::env::var_os("CLARP_TEST_VIDEO").and_then(|path| std::fs::read(path).ok());
                check(
                    std::fs::read(path)
                        .ok()
                        .zip(expected)
                        .is_some_and(|(file, video)| file == video),
                    "the system opener received the complete video with its original container",
                );
                let player = bridge(window);
                player.invoke_close_video();
                check(
                    !playback::active() && !player.get_fullscreen(),
                    "closing released the child and fullscreen",
                );
                true
            }),
        ),
        (
            "seed a published video card",
            Box::new(|app, window, _| {
                crate::commands::close_overlay(app, window);
                check(
                    super::control(
                        "/__control/artifact-chat",
                        &serde_json::json!({"session":"rachel","types":["card-playback"]}),
                    )
                    .is_ok(),
                    "created a video in chat and the artifact library",
                );
                app.engine.borrow_mut().select(&Session::new("rachel"));
                app.engine.borrow_mut().load_artifacts_library();
                crate::pump();
                true
            }),
        ),
        (
            "open the chat card directly",
            Box::new(|app, window, _| {
                if !crate::artifacts_view::card_item(app, "card-video")
                    .is_some_and(|item| !item.player_key.is_empty())
                {
                    return false;
                }
                crate::artifacts_view::open(app, window, "card-video");
                true
            }),
        ),
        (
            "confirm chat playback and open the library",
            Box::new(|app, window, _| {
                if !playback::floating_state()
                    .is_some_and(|(_, position, playing)| playing && position > 0.25)
                {
                    return false;
                }
                check(
                    bridge(window).get_web_video(),
                    "the chat card opened a decoding child WebView",
                );
                playback::close();
                crate::artifacts_library_view::open(app, window);
                true
            }),
        ),
        (
            "open a video from the artifact library",
            Box::new(|app, window, _| {
                if app
                    .engine
                    .borrow()
                    .library_artifact("card-video", "rachel")
                    .is_none()
                {
                    return false;
                }
                window
                    .global::<crate::ArtifactsLibraryBridge>()
                    .invoke_open_artifact("card-video".into(), "rachel".into(), "".into());
                true
            }),
        ),
        (
            "confirm library playback",
            Box::new(|_, window, _| {
                if !playback::floating_state()
                    .is_some_and(|(_, position, playing)| playing && position > 0.25)
                {
                    return false;
                }
                check(
                    bridge(window).get_web_video(),
                    "the library video opened a decoding child WebView",
                );
                playback::close();
                true
            }),
        ),
    ]);
}
