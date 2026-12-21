use super::{Stage, check, media_capture, requests, run_stages};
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

// Use the visible recording card actions. A repeated label elsewhere
// must never be mistaken for the intended control.
fn activate_clip_action(stage: &'static str, label: String) -> Stage {
    use i_slint_backend_testing::{AccessibleRole, ElementQuery};
    (stage, Box::new(move |_, w, _| {
        if w.get_surface() != "recordings" {
            return false;
        }
        let target = label.clone();
        let buttons = ElementQuery::from_root(w)
            .match_predicate(move |e| {
                e.type_name().as_deref() == Some("TextButton")
                    && e.accessible_role() == Some(AccessibleRole::Button)
                    && e.accessible_label().as_deref() == Some(target.as_str())
                    && e.size().width > 0. && e.size().height > 0.
            })
            .find_all();
        let [button] = buttons.as_slice() else { return false };
        button.invoke_accessible_default_action();
        true
    }))
}

fn capture(out: &str, name: &'static str, ready: fn(&RecordingsBridge<'_>) -> bool) -> Stage {
    media_capture(
        out,
        "recordings",
        name,
        move |w, _| ready(&w.global::<RecordingsBridge>()),
        move |w| {
            let bridge = w.global::<RecordingsBridge>();
            if matches!(name, "recordings-library" | "recordings-empty" | "recordings-chunked") {
                println!("recordings count {name} {:?}", bridge.get_status().as_str());
            }
            if name == "recordings-retry" {
                println!("recordings retry status {:?}", bridge.get_status().as_str());
            }
            if matches!(name, "recordings-library" | "recordings-chunked")
                && let Some(clip) = bridge.get_clips().row_data(0)
            {
                println!("recordings metadata {} {:?}", clip.key, clip.detail.as_str());
            }
        },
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
                    true
                }),
            ),
            capture(&out, "recordings-paused", |b| b.get_capturing() && b.get_paused()),
            (
                "resume and save",
                Box::new(|_, w, _| {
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
                    // i18n: Recordings, prefix of the notice shown when an upload fails
                    let retry = clarp_core::tr!("Saved locally · Retrying: {}", "");
                    r.pending == 1 && r.notice.starts_with(&retry) && r.notice.len() > retry.len()
                }),
            ),
            capture(&out, "recordings-retry", |b| {
                // The UI refreshes on a timer. A nonempty status can still
                // be the previous upload count when the engine reports failure.
                let app = super::app_now();
                let engine = app.engine.borrow();
                let state = engine.recordings();
                !b.get_capturing()
                    && state.pending == 1
                    && state.uploading.is_none()
                    && !state.notice.is_empty()
                    && b.get_status().as_str() == state.notice.as_str()
            }),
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
        capture(&out, "recordings-library", |b| b.get_clips().row_data(0)
            .is_some_and(|r| r.notes == "Morning birdsong" && r.tags == "Nature, Outdoor")),
        // i18n: Recording card, edit the notes for the clip
        activate_clip_action("open notes editor", clarp_core::tr!("Notes")),
        capture(&out, "recordings-notes", |_| {
            // i18n: Recording editor, save changed notes
            super::labelled(&clarp_core::tr!("Save")).is_some()
        }),
        // i18n: Recording editor, close without saving
        activate_clip_action("cancel editing", clarp_core::tr!("Cancel")),
        // i18n: Recording card, ask for confirmation before removing the clip
        activate_clip_action("open delete confirmation", clarp_core::tr!("Delete")),
        capture(&out, "recordings-confirm", |_| {
            // i18n: Recording card, final action to delete a clip
            super::labelled(&clarp_core::tr!("Permanently delete recording")).is_some()
        }),
        // i18n: Recording card, close the confirmation and keep the clip
        activate_clip_action("cancel deleting", clarp_core::tr!("Cancel")),
        (
            "verify cancellation",
            Box::new(|_, w, _| {
                // i18n: Recording card, final action to delete a clip
                if super::labelled(&clarp_core::tr!("Permanently delete recording")).is_some() {
                    return false;
                }
                check(
                    requests("DELETE", "/recordings/rec_1").is_empty()
                        && w.global::<RecordingsBridge>().get_clips().row_data(0)
                            .is_some_and(|r| r.key == "rec_1" && r.notes == "Morning birdsong"),
                    "cancel keeps the clip and its notes without a delete request",
                );
                true
            }),
        ),
        (
            "no matching recording",
            Box::new(|_, _, _| {
                command("search", json!({"query":"absent"}));
                true
            }),
        ),
        // Require an empty result between matches to rule out stale rows.
        capture(&out, "recordings-empty", |b| b.get_query() == "absent" && b.get_clips().row_count() == 0),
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
            Box::new(|_, w, _| {
                if requests("GET", "/recordings/rec_1/audio").is_empty()
                    || !w.global::<PlaybackBridge>().get_playing()
                {
                    return false;
                }
                command("seek", json!({"position_sec":0.5}));
                true
            }),
        ),
        capture(&out, "recordings", |b| b.get_player()),
        (
            "rename after seeking",
            Box::new(|_, _, _| {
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
                check(
                    requests("DELETE", "/recordings/rec_1").len() == 1,
                    "explicit removal deletes the recording once",
                );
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
        capture(&out, "recordings-chunked", |b| b.get_clips().row_data(0).is_some_and(|r| r.key == "rec_2")),
    ]);
}
