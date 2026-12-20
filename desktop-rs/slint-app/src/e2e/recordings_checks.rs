use super::{Stage, check, requests, run_stages, shot};
use crate::{PlaybackBridge, RecordingsBridge, control::registry::DesktopCommandRegistry};
use serde_json::{Value, json};
use slint::{ComponentHandle, Model};

fn command(name: &str, p: Value) {
    let result = DesktopCommandRegistry::recording(name, p);
    check(result.is_ok(), &format!("recording.{name} {result:?}"));
}

fn search_after_rows(count: usize, query: &'static str) -> Stage {
    (
        query,
        Box::new(move |_, w, _| {
            if w.global::<RecordingsBridge>().get_clips().row_count() != count {
                return false;
            }
            command("search", json!({"query":query}));
            true
        }),
    )
}

pub(super) fn run(out: String) {
    if std::env::var("CLARP_CHECK_PASS").as_deref() == Ok("first") {
        run_stages(vec![
            (
                "start",
                Box::new(|app, w, _| {
                    if !app.engine.borrow().connected() {
                        return false;
                    }
                    command("open", json!({}));
                    w.global::<RecordingsBridge>().invoke_recording_action(
                        "start".into(),
                        "".into(),
                        "".into(),
                    );
                    check(w.get_surface() == "recordings", "recordings open");
                    true
                }),
            ),
            (
                "pause",
                Box::new(|_, w, _| {
                    if w.global::<RecordingsBridge>().get_elapsed() != "00:01" {
                        return false;
                    }
                    command("pause", json!({}));
                    check(
                        w.global::<RecordingsBridge>().get_paused(),
                        "microphone paused",
                    );
                    command("resume", json!({}));
                    check(
                        !w.global::<RecordingsBridge>().get_paused(),
                        "microphone resumed",
                    );
                    command("stop_save", json!({}));
                    true
                }),
            ),
            (
                "durable offline save",
                Box::new(|app, _, _| {
                    let e = app.engine.borrow();
                    let r = e.recordings();
                    r.pending == 1 && r.notice.contains("Retrying")
                }),
            ),
        ]);
        return;
    }
    run_stages(vec![
        (
            "automatic retry",
            Box::new(|app, _, _| {
                if !app.engine.borrow().connected() {
                    return false;
                }
                command("open", json!({}));
                true
            }),
        ),
        (
            "library",
            Box::new(|app, w, _| {
                if w.global::<RecordingsBridge>().get_clips().row_count() != 1
                    || app.engine.borrow().recordings().pending != 0
                {
                    return false;
                }
                check(
                    true,
                    "Host accepted the original WAV and retry key after restart",
                );
                command("notes", json!({"id":"rec_1","notes":"Morning birdsong"}));
                true
            }),
        ),
        (
            "notes saved",
            Box::new(|_, w, _| {
                let bridge = w.global::<RecordingsBridge>();
                if bridge
                    .get_clips()
                    .row_data(0)
                    .is_none_or(|r| r.notes != "Morning birdsong")
                {
                    return false;
                }
                bridge.invoke_recording_action(
                    "tags".into(),
                    "rec_1".into(),
                    "Nature, Outdoor".into(),
                );
                true
            }),
        ),
        (
            "tags saved",
            Box::new(|_, w, _| {
                if w.global::<RecordingsBridge>()
                    .get_clips()
                    .row_data(0)
                    .is_none_or(|r| r.tags != "Nature, Outdoor" || r.notes != "Morning birdsong")
                {
                    return false;
                }
                command("search", json!({"query":"absent"}));
                true
            }),
        ),
        // Require an empty result between matches to rule out stale rows.
        search_after_rows(0, ".wav"),
        search_after_rows(1, "absent"),
        search_after_rows(0, "Outdoor"),
        search_after_rows(1, "absent"),
        search_after_rows(0, "Dawn"),
        search_after_rows(1, "absent"),
        search_after_rows(0, "birdsong"),
        (
            "search by birdsong",
            Box::new(|_, w, _| {
                if w.global::<RecordingsBridge>().get_clips().row_count() != 1 {
                    return false;
                }
                command("play", json!({"id":"rec_1"}));
                true
            }),
        ),
        (
            "inline playback",
            Box::new(move |_, w, _| {
                if requests("GET", "/recordings/rec_1/audio").is_empty()
                    || !w.global::<PlaybackBridge>().get_playing()
                {
                    return false;
                }
                command("seek", json!({"position_sec":0.5}));
                shot(&out, "recordings");
                command("rename", json!({"id":"rec_1","title":"Sunrise"}));
                true
            }),
        ),
        (
            "renamed",
            Box::new(|app, w, _| {
                if w.global::<RecordingsBridge>()
                    .get_clips()
                    .row_data(0)
                    .is_none_or(|r| r.title != "Sunrise")
                {
                    return false;
                }
                app.set_draft_at(&app.active_id(), "Listen", 6);
                command("send_to_agent", json!({"id":"rec_1"}));
                let draft = app.active_draft();
                check(
                    w.get_surface() == "chats"
                        && draft.starts_with("Listen")
                        && draft.contains("pod-recordings get rec_1")
                        && draft.contains("pod-recordings path rec_1")
                        && draft.contains("/recordings/dawn.wav"),
                    "active draft preserved and recording attached",
                );
                command("open", json!({}));
                command("delete", json!({"id":"rec_1"}));
                true
            }),
        ),
        (
            "large pending file",
            Box::new(|app, w, _| {
                if w.global::<RecordingsBridge>().get_clips().row_count() != 0 {
                    return false;
                }
                let dir = app.engine.borrow().recording_directory().unwrap();
                let path = dir.join(format!("{}_600000.wav", uuid::Uuid::new_v4()));
                std::fs::File::create(path)
                    .unwrap()
                    .set_len(16 * 1024 * 1024 + 1)
                    .unwrap();
                command("search", json!({"query":""}));
                app.engine.borrow_mut().recordings_saved();
                true
            }),
        ),
        (
            "chunked upload",
            Box::new(|app, w, _| {
                app.engine.borrow().recordings().pending == 0
                    && w.global::<RecordingsBridge>()
                        .get_clips()
                        .row_data(0)
                        .is_some_and(|r| r.key == "rec_2")
            }),
        ),
    ]);
}
