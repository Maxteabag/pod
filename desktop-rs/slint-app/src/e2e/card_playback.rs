//! --check card-playback. The chat, its floating window and both fake Hosts
//! share the playback fixtures. The check uses synthetic media and a null audio output.

use clarp_core::chat_key::Session;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use serde_json::{Value, json};
use slint::{ComponentHandle, Model, SharedString, platform::Key};

use super::playback_checks::{bridge, colourful};
use super::{Stage, check, click_at, control, rect, requests, run_stages, shot};
use crate::{AppWindow, ArtifactBridge, PublicationsBridge, artifacts_view, headless, platform::audio, playback};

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
    let gallery = Rc::new(Cell::new((0, 0usize)));
    let started = gallery.clone();
    let paused = gallery.clone();
    let peer_baseline = gallery.clone();
    let final_baseline = gallery.clone();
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
            app.engine.borrow_mut().select(&Session::new(CHAT));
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
        ("default action stays external", Box::new(|app, window, _| {
            if !opened().contains("cards.mp4") { return false; }
            check(!playback::active(), "normal video open used the external path");
            app.focus_transcript();
            artifacts_view::wake_tracking();
            window.global::<ArtifactBridge>().invoke_open("card-audio".into());
            true
        })),
        ("expand paused quick audio", Box::new(move |app, window, _| {
            let Some((_, at)) = quick() else { return false };
            if at < 0.5 || !bridge(window).get_has_waveform() || !app.active_report().transcript_focused
                || artifacts_view::selected(app).as_deref() != Some("card-audio") { return false; }
            check(!bridge(window).get_preparing(), "quick playback finished preparing without a player timer");
            window.global::<ArtifactBridge>().invoke_open("card-audio".into());
            saved.set(quick().unwrap());
            let generation = bridge(window).get_item_generation();
            headless::press_with(&[Key::Shift], "O");
            check(playback::floating_state().is_some() && bridge(window).get_item_generation() == generation,
                "Shift+O on the selected completed audio kept the quick player");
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
        ("resumed once", Box::new(|app, window, _| {
            let Some((_, at, true)) = playback::floating_state() else { return false };
            if at < 2.2 { return false; }
            let reads = requests("GET", AUDIO);
            check(reads.len() == 1 && reads[0]["authorization"] == "Bearer probe-token", "one authenticated audio download");
            check(escape() && quick().is_none() && !playback::active(), "close stops quick audio too");
            let mut row = app.engine.borrow().artifact_by_id("card-audio").unwrap();
            row["agent_id"] = json!("card-media-id");
            check(control("/__control/gallery", &json!({"artifacts":[row]})).is_ok(), "gallery names this revision");
            window.global::<PublicationsBridge>().invoke_open(CHAT.into());
            true
        })),
        ("play matching publication", Box::new(|app, window, _| {
            if app.engine.borrow().publications(CHAT).is_empty() { return false; }
            window.global::<PublicationsBridge>().invoke_activate(0);
            true
        })),
        ("float gallery audio", Box::new(move |app, window, _| {
            let b = bridge(window);
            if !b.get_playing() || b.get_position() < 0.5 || !b.get_has_waveform() { return false; }
            started.set((b.get_item_generation(), requests("GET", AUDIO).len()));
            check(b.invoke_key("p".into(), false), "P floats the gallery");
            let card = artifacts_view::card_item(app, "card-audio").unwrap();
            let cards = window.global::<ArtifactBridge>();
            check(card.media_state == "playing" && card.action == "Pause" && cards.get_player_audio() == card.player_key,
                "gallery audio controls and clock belong to the playing card");
            cards.invoke_open(card.id);
            true
        })),
        ("pause and reveal gallery audio", Box::new(move |app, window, _| {
            let Some((generation, _, false)) = playback::floating_state() else { return false };
            let card = artifacts_view::card_item(app, "card-audio").unwrap();
            if card.media_state != "paused" { return false; }
            check(card.action == "Play", "paused gallery offers Play");
            button(window, "card-audio").unwrap().invoke_accessible_default_action();
            check((generation, requests("GET", AUDIO).len()) == paused.get()
                && playback::floating_state().is_some_and(|(g, _, playing)| g == generation && !playing),
                "revealing gallery audio did not restart, resume or fetch it");
            let mut row = app.engine.borrow().artifact_by_id("card-audio").unwrap();
            row["agent_id"] = json!("card-media-id");
            row["version"] = json!(99);
            row["title"] = json!("Replacement");
            check(control("/__control/gallery", &json!({"artifacts":[row]})).is_ok(), "same asset and timestamp, newer version");
            window.global::<PublicationsBridge>().invoke_open(CHAT.into());
            true
        })),
        ("replacement book cannot reassign the mounted player", Box::new(move |app, window, _| {
            let (original, replacement) = {
                let e = app.engine.borrow();
                let Some(item) = e.publications(CHAT).first().filter(|i| i.title == "Replacement") else { return false };
                let request = artifacts_view::current_media(&e, "card-audio").unwrap();
                let (key, _) = artifacts_view::publication_key(&e, CHAT, item).unwrap();
                check(request.key != key, "equal-stamp publication revisions have different keys");
                let replacement = playback::Request { key, ..request.clone() };
                (request, replacement)
            };
            window.global::<PublicationsBridge>().invoke_close();
            check(!playback::controls_card(app, &replacement, true), "the new revision cannot stop the older gallery output");
            check(playback::controls_card(app, &original, false), "the original card still owns the paused gallery output");
            check((bridge(window).get_item_generation(), requests("GET", AUDIO).len()) == gallery.get(),
                "refresh preserved decoder and range count");
            playback::close();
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
            b.invoke_media_action(app.active_id(), "card-video".into(), old_key.borrow().clone(), "expand".into());
            b.invoke_media_action(app.active_id(), "unknown".into(), card.player_key, "expand".into());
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
            app.engine.borrow_mut().select(&Session::new(PEER));
            crate::pump();
            true
        })),
        ("quick peer play", Box::new(|_, window, _| {
            if button(window, "peer-audio").is_none() { return false; }
            window.global::<ArtifactBridge>().invoke_open("peer-audio".into());
            true
        })),
        ("quick peer plays without a window", Box::new(|app, window, _| {
            if !bridge(window).get_playing() || bridge(window).get_position() < 0.2 { return false; }
            check(quick().is_none() && playback::floating_state().is_none()
                && artifacts_view::card_item(app, "peer-audio").is_some_and(|c| c.action == "Pause"),
                "ordinary peer Play uses only the peer decoder");
            true
        })),
        ("peer EOF releases the hidden decoder", Box::new(|app, _, _| {
            !playback::active() && artifacts_view::card_item(app, "peer-audio").is_some_and(|c| c.media_state == "idle")
        })),
        ("focus another visible chat", Box::new(|app, _, _| {
            app.engine.borrow_mut().with_panes(|p| p.split_active("vertical", &clarp_core::chat_key::Session::new("rachel")));
            crate::pump();
            true
        })),
        ("same path on inactive peer pane", Box::new(|app, window, elapsed| {
            if elapsed < Duration::from_millis(400) || app.active_session() != "rachel" { return false; }
            let Some(btn) = button(window, "peer-audio") else { return false };
            btn.invoke_accessible_default_action();
            check(app.active_session() == PEER, "the accessible action focused the issuing pane");
            true
        })),
        ("peer playback", Box::new(move |app, window, _| {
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
                    && requests("GET", AUDIO).len() == peer_baseline.get().1,
                "peer uses only its token and host",
            );
            check(quick().is_none(), "peer never used the primary quick output");
            let generation = bridge(window).get_item_generation();
            check(playback::floating_key("p") && playback::floating_state().is_none()
                && window.global::<PublicationsBridge>().get_playing()
                && bridge(window).get_item_generation() == generation, "P docks a card without stopping it");
            check(bridge(window).invoke_key("p".into(), false)
                && playback::floating_state().is_some_and(|(g, _, _)| g == generation),
                "gallery P floats the same peer decoder again");
            app.engine.borrow_mut().set_all_hosts(false);
            crate::pump();
            true
        })),
        ("peer removed", Box::new(move |app, window, _| {
            if playback::active() || playback::floating_state().is_some() { return false; }
            check(requests("GET", AUDIO).len() == final_baseline.get().1, "losing the pairing closed the player without a primary retry");
            crate::artifacts_library_view::open(app, window);
            true
        })),
        ("library completed audio", Box::new(|_, window, _| {
            let library = window.global::<crate::ArtifactsLibraryBridge>();
            let Some(row) = library.get_items().iter().find(|r| r.id == "card-audio") else { return false };
            check(row.can_open && !row.player_key.is_empty(), "completed recording is playable in the library");
            library.invoke_open_artifact(row.id.clone(), row.session.clone(), "stale".into());
            check(!playback::active(), "a stale library callback did not start playback");
            library.invoke_open_artifact(row.id, row.session, row.player_key);
            true
        })),
        ("library started primary output", Box::new(|_, _, _| {
            if !quick().is_some_and(|(_, at)| at > 0.1) { return false; }
            playback::close();
            true
        })),
    ];
    run_stages(stages);
}
