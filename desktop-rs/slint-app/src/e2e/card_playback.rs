//! --check card-playback. The chat, its floating window and both fake Hosts
//! share the playback fixtures. The check uses synthetic media and a null audio output.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use serde_json::{Value, json};
use slint::{ComponentHandle, SharedString, platform::Key};

use super::playback_checks::{bridge, colourful};
use super::{Stage, check, click_at, control, rect, requests, run_stages, shot};
use crate::{AppWindow, ArtifactBridge, artifacts_view, headless, platform::audio, playback};

const CHAT: &str = "card-media";
const PEER: &str = "@fake-host-2/nova";
const VIDEO: &str = "/media/playback-video";
const AUDIO: &str = "/media/playback-audio";

fn button(window: &AppWindow, id: &str) -> Option<ElementHandle> {
    let target = format!("card-player-{id}");
    ElementQuery::from_root(window)
        .match_predicate(move |e| {
            e.accessible_id().is_some_and(|s| s == target.as_str())
                && e.accessible_role() == Some(AccessibleRole::Button)
                && e.size().width > 0.0
                && e.absolute_position().y > 0.0
        })
        .find_first()
}

fn escape() -> bool {
    playback::floating_key(SharedString::from(Key::Escape).as_str())
}

fn quick() -> Option<(u64, f64)> {
    audio::with(|a| {
        a.media()
            .map(|m| (m.generation, m.position().as_secs_f64()))
    })
    .flatten()
}

fn opened() -> String {
    std::env::var_os("CLARP_TEST_OPEN_URL")
        .and_then(|p| std::fs::read_to_string(p).ok())
        .unwrap_or_default()
}

pub(super) fn run(out: String) {
    let old_key = Rc::new(RefCell::new(SharedString::new()));
    let before = old_key.clone();
    let clip = Rc::new(Cell::new((0u64, 0.0f64)));
    let saved = clip.clone();
    let video_out = out.clone();
    let audio_out = out.clone();
    let stages: Vec<Stage> = vec![
        ("load card chat", Box::new(|app, _, _| {
            if app.engine.borrow().connection_state() != "live" { return false; }
            check(
                control(
                    "/__control/artifact-chat",
                    &json!({"session":CHAT,"types":["card-playback"]}),
                )
                .is_ok(),
                "created media cards",
            );
            true
        })),
        ("select chat", Box::new(|app, _, _| {
            if app.engine.borrow().roster().find(CHAT).is_none() { return false; }
            app.engine.borrow_mut().select(CHAT);
            crate::pump();
            true
        })),
        ("click video player", Box::new(move |app, window, elapsed| {
            if elapsed < Duration::from_millis(450) || button(window, "card-audio").is_none() { return false; }
            let Some(btn) = button(window, "card-video") else { return false };
            check(
                btn.accessible_label()
                    .is_some_and(|s| s == "Open in floating player"),
                "the accessible label names the floating player",
            );
            *before.borrow_mut() = artifacts_view::card_item(app, "card-video")
                .unwrap()
                .player_key;
            check(requests("GET", VIDEO).is_empty() && requests("GET", AUDIO).is_empty(), "drawing cards fetched neither clip");
            shot(&out, "card-actions");
            let (x, y, w, h) = rect(&btn);
            click_at(window, x + w / 2.0, y + h / 2.0);
            true
        })),
        ("first video frame", Box::new(move |_, window, _| {
            let Some((generation, at, true)) = playback::floating_state() else { return false };
            if at < 0.25 || !colourful(window) { return false; }
            check(headless::save_secondary(&format!("{video_out}/card-video.png")).is_ok(), "rendered the secondary video surface");
            check(
                !requests("GET", VIDEO).is_empty()
                    && requests("GET", VIDEO)
                        .iter()
                        .all(|r| r["authorization"] == "Bearer probe-token"),
                "video requested with the primary token",
            );
            check(requests("GET", AUDIO).is_empty() && opened().is_empty(), "no other audio or external open");
            button(window, "card-video").unwrap().invoke_accessible_default_action();
            check(bridge(window).get_item_generation() == generation, "repeat expansion kept the decoder");
            check(playback::floating_key(" ") && playback::floating_key("s"), "floating pause and speed keys");
            true
        })),
        ("seek and fullscreen", Box::new(|_, _, _| {
            let Some((_, _, false)) = playback::floating_state() else { return false };
            if playback::observed_rate() != Some(1.25) { return false; }
            check(playback::floating_key("f") && escape() && playback::floating_state().is_some(), "Escape leaves fullscreen first");
            check(playback::floating_key(SharedString::from(Key::RightArrow).as_str()), "seek forward");
            true
        })),
        ("close to chat", Box::new(|app, window, _| {
            if !playback::seek_settled() || bridge(window).get_position() < 4.9 { return false; }
            check(escape() && !playback::active() && playback::floating_state().is_none(), "Escape tears down card playback");
            check(
                app.active_session() == CHAT
                    && app.overlay.borrow().is_empty()
                    && requests("GET", "/media").is_empty(),
                "chat stays in place without loading the gallery",
            );
            let reads = requests("GET", VIDEO);
            check(
                reads
                    .iter()
                    .filter(|r| {
                        r["range"]
                            .as_str()
                            .is_some_and(|v| v.starts_with("bytes=0-"))
                    })
                    .count()
                    == 1,
                "the first range was fetched only once",
            );
            window.global::<ArtifactBridge>().invoke_open("card-video".into());
            true
        })),
        ("default action stays external", Box::new(|_, window, _| {
            if !opened().contains("cards.mp4") { return false; }
            check(!playback::active(), "normal video open used the external path");
            window.global::<ArtifactBridge>().invoke_open("card-audio".into());
            true
        })),
        ("expand paused quick audio", Box::new(move |_, window, _| {
            let Some((_, at)) = quick() else { return false };
            if at < 0.5 || !bridge(window).get_has_waveform() { return false; }
            window.global::<ArtifactBridge>().invoke_open("card-audio".into());
            saved.set(quick().unwrap());
            let generation = bridge(window).get_item_generation();
            button(window, "card-audio").unwrap().invoke_accessible_default_action();
            check(bridge(window).get_item_generation() == generation, "expansion kept the quick player");
            true
        })),
        ("quick handoff", Box::new(move |_, window, _| {
            let Some((generation, at, false)) = playback::floating_state() else { return false };
            check(quick() == Some(clip.get()) && (f64::from(at) - clip.get().1).abs() < 0.05, "same output and paused playhead");
            check(
                bridge(window).get_has_waveform()
                    && headless::save_secondary(&format!("{audio_out}/card-audio.png")).is_ok(),
                "floating waveform",
            );
            button(window, "card-audio").unwrap().invoke_accessible_default_action();
            check(playback::floating_key("s") && bridge(window).get_rate() == 1.25, "quick output supports speed");
            bridge(window).invoke_seek_to(2.0);
            window.global::<ArtifactBridge>().invoke_open("card-audio".into());
            check(bridge(window).get_item_generation() == generation, "normal card play controls the expanded item");
            true
        })),
        ("resumed once", Box::new(|_, _, _| {
            let Some((_, at, true)) = playback::floating_state() else { return false };
            if at < 2.2 { return false; }
            let reads = requests("GET", AUDIO);
            check(reads.len() == 1 && reads[0]["authorization"] == "Bearer probe-token", "one authenticated audio download");
            check(escape() && quick().is_none() && !playback::active(), "close stops quick audio too");
            let update = json!({"session":CHAT, "id":"card-video", "set":{"version":2}});
            check(control("/__control/artifact-update", &update).is_ok(), "replaced the revision without changing the video path");
            true
        })),
        ("reject stale and missing cards", Box::new(move |app, window, _| {
            let Some(card) = artifacts_view::card_item(app, "card-video") else { return false };
            if card.player_key.is_empty() || card.player_key == *old_key.borrow() { return false; }
            check(
                playback::saved_position(&old_key.borrow()).is_some()
                    && playback::saved_position(&card.player_key).is_none(),
                "new revision has no old checkpoint",
            );
            let b = window.global::<ArtifactBridge>();
            let generation = bridge(window).get_item_generation();
            b.invoke_expand_media("card-video".into(), old_key.borrow().clone());
            b.invoke_expand_media("unknown".into(), card.player_key);
            check(!playback::active() && generation == bridge(window).get_item_generation(), "invalid actions open no player");
            let primary = app.engine.borrow().base_url().to_owned();
            let peer = std::env::var("CLARP_TEST_PEER_URL").unwrap();
            let mut e = app.engine.borrow_mut();
            e.settings_mut().set(
                clarp_core::hosts::KEY,
                json!([{"url":primary,"name":"Fake Host"},{"url":peer,"name":"Peer Host"}]),
            );
            e.set_all_hosts(true);
            drop(e);
            crate::pump();
            true
        })),
        ("select peer", Box::new(|app, _, _| {
            if app.engine.borrow().roster().find(PEER).is_none() { return false; }
            check(
                requests("GET", VIDEO)
                    .iter()
                    .filter(|r| r["range"] == "")
                    .count()
                    == 1,
                "only the external video action downloaded the whole file",
            );
            app.engine.borrow_mut().select(PEER);
            crate::pump();
            true
        })),
        ("same path on peer", Box::new(|_, window, _| {
            let Some(btn) = button(window, "peer-audio") else { return false };
            btn.invoke_accessible_default_action();
            true
        })),
        ("peer playback", Box::new(|app, window, _| {
            let Some((_, at, true)) = playback::floating_state() else { return false };
            if at < 0.3 || !bridge(window).get_has_waveform() { return false; }
            let log = std::fs::read_to_string(std::env::var_os("CLARP_TEST_PEER_LOG").unwrap())
                .unwrap();
            let reads: Vec<Value> = log
                .lines()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .filter(|r| r["path"] == AUDIO)
                .collect();
            check(
                !reads.is_empty()
                    && reads
                        .iter()
                        .all(|r| r["authorization"] == "Bearer cld_probe_paired_device")
                    && requests("GET", AUDIO).len() == 1,
                "peer uses only its token and host",
            );
            check(quick().is_none(), "peer never used the primary quick output");
            app.engine.borrow_mut().set_all_hosts(false);
            crate::pump();
            true
        })),
        ("peer removed", Box::new(|_, _, _| {
            if playback::active() || playback::floating_state().is_some() { return false; }
            check(requests("GET", AUDIO).len() == 1, "losing the pairing closed the player without a primary retry");
            true
        })),
    ];
    run_stages(stages);
}
