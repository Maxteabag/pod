mod capture;
mod meetings;
mod mix;
use crate::MeetingBridge;
use crate::{
    App, AppWindow, RecordingRow, RecordingsBridge,
    control::{
        bindings::*,
        registry::{
            DesktopCommand::{self, *},
            DesktopCommandRegistry,
        },
    },
    playback,
};
use capture::Capture;
use clarp_core::{i18n::format, tr};
use serde_json::{Value, json};
use slint::ComponentHandle;
use std::{cell::RefCell, rc::Rc, time::Duration};

/// A recording longer than this is not thrown away without a question.
const DISCARD_ASKS_AFTER_MS: u64 = 5_000;

thread_local! {
    static MIC:RefCell<Option<Capture>>=const { RefCell::new(None) };
    static TIMER:slint::Timer=slint::Timer::default();
    static RECOVERED:RefCell<std::path::PathBuf>=RefCell::default();
}

/// The app is closing: a recording under way is saved, to be sent next time.
pub fn shutdown() {
    let Some(mic) = MIC.take() else { return };
    if mic.meeting
        && !mic.stopping()
        && let Some(w) = crate::window()
    {
        mic.metadata(meetings::metadata(&w));
    }
    if !mic.stopping() {
        mic.finish(true);
    }
    if mic.done.recv_timeout(Duration::from_secs(3)).is_err() {
        eprintln!("recordings: the last one is finished at the next start");
    }
}

/// Once for each Host's folder, before anything is recorded into it.
fn recover(app: &App) {
    let Ok(dir) = app.engine.borrow().recording_directory() else { return };
    if RECOVERED.with_borrow(|done| *done == dir) || MIC.with_borrow(Option::is_some) {
        return;
    }
    let Some(found) = capture::recover(&dir, clarp_core::audio::RecordingLease::new(None)) else { return };
    RECOVERED.set(dir);
    if found {
        app.engine.borrow_mut().recordings_saved();
    }
}

const UI_INTERVAL: Duration = Duration::from_millis(250);

fn set_interval(interval: Duration) {
    TIMER.with(|timer| {
        if timer.running() && timer.interval() != interval {
            timer.set_interval(interval);
        }
    });
}

/// A new Host or an opened library needs its first update before the next disk scan.
pub(crate) fn wake() {
    set_interval(UI_INTERVAL);
}

pub fn wire(window: &AppWindow) {
    meetings::wire(window);
    window
        .global::<RecordingsBridge>()
        .bind_recording_action(|action, id, value| {
            let params = match action.as_str() {
                "tags" => json!({"id":id.as_str(),"tags":value.split(',').map(str::trim).filter(|s| !s.is_empty()).collect::<Vec<_>>()}),
                "notes" => json!({"id":id.as_str(),"notes":value.as_str()}),
                "rename" => json!({"id":id.as_str(),"title":value.as_str()}),
                "search" => json!({"query":value.as_str()}),
                _ => json!({"id":id.as_str()}),
            };
            if let Err(e) = DesktopCommandRegistry::recording(&action, params)
                && let Some(w) = crate::window()
            {
                w.global::<RecordingsBridge>().set_problem(e.into());
            }
        });
    TIMER.with(|timer| {
        timer.start(
            slint::TimerMode::Repeated,
            UI_INTERVAL,
            || {
                #[cfg(feature = "e2e")]
                crate::e2e::chat_energy::recording_tick();
                if let (Some(app), Some(w)) = (crate::app(), crate::window()) {
                    update(&app, &w)
                }
            },
        )
    });
}

pub fn open(app: &App, w: &AppWindow) {
    w.set_surface("recordings".into());
    crate::updates_view::clear_if_hidden(w);
    crate::artifacts_library_view::clear_if_hidden(w);
    crate::intentions_view::clear_if_hidden(w);
    crate::dashboards_view::clear_if_hidden(w);
    crate::org_view::clear_if_hidden(w);
    crate::motion::sync(app, w);
    app.engine.borrow_mut().recordings_changed();
    update(app, w);
}

fn clock(ms: u64) -> String {
    format!("{:02}:{:02}", ms / 60000, ms / 1000 % 60)
}

fn recording_detail(clip: &Value, language: &str, clock_format: format::Clock) -> String {
    let duration = clip["duration_ms"].as_u64().map(clock);
    let recorded = clip["recorded_at_ms"]
        .as_i64()
        .filter(|ms| *ms > 0)
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|utc| {
            let at = utc.with_timezone(&chrono::Local);
            let day = format::date(language, at.date_naive());
            let time = format::time(language, at.time(), clock_format);
            format!("{day} {time}")
        });
    [recorded.as_deref(), duration.as_deref()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(clarp_core::text::list_comma())
}

fn update(app: &App, w: &AppWindow) {
    #[cfg(feature = "e2e")]
    if std::env::var_os("CLARP_CHECK_VOICE_STAGES").is_some() {
        return;
    }
    let meeting = w.get_surface() == "meetings";
    let visible = w.get_surface() == "recordings" || meeting;
    let mb = w.global::<MeetingBridge>();
    meetings::scope(app, w);
    let bridge = w.global::<RecordingsBridge>();
    recover(app);
    MIC.with_borrow_mut(|slot| {
        if let Some(mic) = slot.as_ref() {
            // Never keep capturing invisibly or resume on a different Host.
            if !visible
                || mic.meeting != meeting
                || app.engine.borrow().recording_directory().as_ref() != Ok(&mic.directory)
            {
                mic.pause(true);
            }
            mb.set_active(mic.meeting);
            mb.set_level(if mic.meeting { mic.level() } else { 0. });
            match mic.done.try_recv() {
                Ok(capture::Outcome { saved, problem }) => {
                    if saved {
                        if mic.meeting {
                            meetings::clear(w);
                        }
                        app.engine.borrow_mut().recordings_saved();
                    }
                    if let Some(problem) = problem {
                        bridge.set_problem(problem.into());
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    // i18n: Recordings, a microphone disconnected while recording
                    bridge.set_problem(tr!("Microphone stopped").into())
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    if mic.meeting && !mic.stopping() {
                        // Should the microphone go away, the meeting is saved
                        // under what is written now.
                        mic.metadata(meetings::metadata(w));
                    }
                    let elapsed = mic.elapsed();
                    bridge.set_elapsed(clock(elapsed).into());
                    bridge.set_worth_asking(elapsed > DISCARD_ASKS_AFTER_MS);
                    bridge.set_paused(mic.paused());
                    bridge.set_saving(mic.stopping());
                    bridge.set_capturing(true);
                    return;
                }
            }
            mb.set_active(false);
            mb.set_level(0.);
            *slot = None;
            bridge.set_capturing(false);
        }
    });
    app.engine.borrow_mut().recordings_tick(visible);
    // Keep the capture meter, pause-on-leave and upload completion responsive.
    // With no UI or pending work, wait for the engine's existing scan deadline.
    let delay = {
        let engine = app.engine.borrow();
        let state = engine.recordings();
        if visible || MIC.with_borrow(Option::is_some) || state.pending > 0 || state.uploading.is_some() {
            UI_INTERVAL
        } else {
            state.until_scan().max(UI_INTERVAL)
        }
    };
    set_interval(delay);
    if !visible {
        if playback::recording_active() {
            playback::close()
        }
        return;
    }
    bridge.set_player(playback::recording_active());
    let engine = app.engine.borrow();
    let state = engine.recordings();
    bridge.set_pending(state.pending > 0);
    bridge.set_loaded(state.loaded);
    bridge.set_more_note(if state.more {
        // i18n: Recordings, below the list when there are more recordings than it shows; {} is how many it shows
        tr!("Only the newest {} are listed. Search to find older ones.", clarp_engine::recordings::LIST_LIMIT).into()
    } else {
        Default::default()
    });
    if bridge.get_load_problem() != state.list_error.as_str() {
        bridge.set_load_problem(state.list_error.as_str().into());
    }
    bridge.set_status(if !state.notice.is_empty() {
        state.notice.as_str().into()
    } else if state.uploading.is_some() {
        // i18n: Recordings, uploads still in the queue including the current clip
        tr!("Uploading, {n} recording pending" | "Uploading, {n} recordings pending" % state.pending).into()
    } else if state.pending > 0 {
        // i18n: Recordings, clips waiting to sync
        tr!("{n} recording saved locally" | "{n} recordings saved locally" % state.pending).into()
    } else {
        Default::default()
    });
    if bridge.get_query() != state.query.as_str() {
        bridge.set_query(state.query.as_str().into())
    }
    if !state.take_rows_changed() {
        return;
    }
    let (h24, language) = crate::look::clock_key();
    let clock_format = if h24 { format::Clock::H24 } else { format::Clock::H12 };
    let rows: Vec<RecordingRow> = state
        .items
        .iter()
        .map(|v| RecordingRow {
            key: v["id"].as_str().unwrap_or_default().into(),
            title: v["title"].as_str().filter(|s| !s.trim().is_empty()).map_or_else(
                // i18n: Recordings, fallback title when the computer supplied none
                || tr!("Recording").into(),
                Into::into,
            ),
            detail: recording_detail(v, language, clock_format).into(),
            notes: v["notes"].as_str().unwrap_or_default().into(),
            tags: v["tags"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
                .into(),
        })
        .collect();
    let recent = rows
        .iter()
        .filter(|r| r.tags.split(',').any(|tag| tag.trim() == "meeting"))
        .cloned()
        .collect();
    crate::model_sync::sync_model_rc(&mb.get_recent(), recent, |v| mb.set_recent(v));
    crate::model_sync::sync_model_rc(&bridge.get_clips(), rows, |rows| bridge.set_clips(rows));
}

pub fn apply(cmd: DesktopCommand, app: &Rc<App>, w: &AppWindow, p: &Value) -> Result<(), String> {
    if !matches!(cmd, ClipStopSave | ClipDiscard)
        && !app.features.borrow().is_command_allowed("recordings")
    {
        // i18n: Recordings, error when the feature is not available
        return Err(tr!("Recordings unavailable"));
    }
    w.global::<RecordingsBridge>().set_problem("".into());
    app.engine.borrow_mut().recordings_tick(false);
    match cmd {
        ClipOpen => open(app, w),
        ClipStart => {
            if MIC.with_borrow(Option::is_some) {
                // i18n: Recordings and meetings, error when a recording is already being made
                return Err(tr!("Already recording"));
            }
            if playback::recording_active() {
                playback::close()
            }
            let mic = Capture::start(app.engine.borrow().recording_directory()?, false, false)?;
            MIC.set(Some(mic));
            open(app, w);
        }
        ClipPause | ClipResume | ClipStopSave | ClipDiscard => MIC.with_borrow(|slot| {
            let mic = slot
                .as_ref()
                .filter(|m| !m.stopping())
                // i18n: Recordings, error when pausing or stopping with nothing being recorded
                .ok_or_else(|| tr!("No active recording"))?;
            if matches!(cmd, ClipStopSave | ClipDiscard) {
                if mic.meeting && cmd == ClipStopSave {
                    if app.engine.borrow().recording_directory()? != mic.directory {
                        // i18n: Meetings, saving while the app shows another computer than the one the meeting was started on
                        return Err(tr!("Switch back to the meeting’s computer to save it."));
                    }
                    mic.metadata(meetings::metadata(w));
                }
                mic.finish(cmd == ClipStopSave)
            } else {
                if cmd == ClipResume && app.engine.borrow().recording_directory()? != mic.directory
                {
                    // i18n: Recordings, resuming while the app shows another computer than the one the recording was started on
                    return Err(tr!("Switch back to the recording’s computer to resume it."));
                }
                mic.pause(cmd == ClipPause)
            }
            Ok::<_, String>(())
        })?,
        ClipSearch => app
            .engine
            .borrow_mut()
            .search_recordings(p["query"].as_str().ok_or("Missing query")?.into()),
        ClipSeek => {
            if !playback::recording_active() {
                return Err("No recording playing".into());
            }
            playback::seek_to(
                p["position_sec"]
                    .as_f64()
                    .filter(|n| *n >= 0.)
                    .ok_or("Invalid position")?,
            )
        }
        _ => {
            let id = p["id"]
                .as_str()
                .filter(|id| {
                    !id.is_empty()
                        && id
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                })
                .ok_or("Invalid recording ID")?;
            let clip = app
                .engine
                .borrow()
                .recordings()
                .items
                .iter()
                .find(|v| v["id"] == id)
                .cloned()
                .ok_or("Recording not in library")?;
            match cmd {
                ClipRename | ClipNotes | ClipTags => {
                    let patch = match cmd {
                        ClipRename => {
                            json!({"title": p["title"].as_str().map(str::trim).filter(|s|!s.is_empty()).ok_or("Missing title")?})
                        }
                        ClipNotes => json!({"notes": p["notes"].as_str().ok_or("Missing notes")?}),
                        _ => {
                            let tags = p["tags"].as_array().ok_or("Expected a list of tags")?;
                            if !tags.iter().all(Value::is_string) {
                                return Err("Expected text tags".into());
                            }
                            json!({"tags":tags})
                        }
                    };
                    app.engine.borrow_mut().edit_recording(id, patch);
                }
                ClipDelete => {
                    if playback::recording_active() {
                        playback::close()
                    }
                    app.engine.borrow_mut().delete_recording(id);
                }
                ClipSendToAgent => {
                    let session = app.active_session();
                    if session.is_empty() || clarp_core::all_hosts::is_peer_session(&session) {
                        // i18n: Uploads and Recordings, attaching a file without a suitable chat open
                        return Err(tr!("Select a chat on this computer first."));
                    }
                    let mut draft = app.active_draft();
                    if !draft.is_empty() {
                        draft.push('\n');
                    }
                    draft.push_str(&format!(
                        "Recording: {} (pod-recordings get {id})\nAudio: {} (pod-recordings path {id})",
                        clip["title"].as_str().unwrap_or_default(),
                        clip["file_path"].as_str().unwrap_or_default()
                    ));
                    if w.get_surface() == "meetings" {
                        draft.push_str(
                            "
Summarize this meeting, including decisions, owners and next steps.",
                        );
                        let mb = w.global::<MeetingBridge>();
                        if mb.get_preview_id() == id && !mb.get_working() {
                            draft.push('\n');
                            draft.push_str(&mb.get_preview());
                        }
                    }
                    crate::commands::run(app, w, "chats");
                    app.set_draft_at(&app.active_id(), &draft, draft.len());
                    app.focus_composer();
                }
                ClipPlay => {
                    if w.get_surface() != "recordings" {
                        open(app, w)
                    }
                    playback::open(
                        app,
                        playback::Request {
                            key: format!("recording:{id}"),
                            session: String::new(),
                            kind: playback::Kind::Audio,
                            path: format!("/recordings/{id}/audio"),
                            title: clip["title"].as_str().unwrap_or_default().into(),
                            filename: clip["filename"].as_str().unwrap_or("recording.wav").into(),
                            poster: None,
                            duration_ms: clip["duration_ms"].as_i64().unwrap_or_default(),
                            autoplay: true,
                        },
                    );
                }
                _ => return Err("Unknown recording action".into()),
            }
        }
    }
    update(app, w);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_detail_omits_missing_values_and_preserves_real_zero() {
        let describe = |v: Value| recording_detail(&v, "en", format::Clock::H24);
        assert_eq!(describe(json!({"recorded_at_ms":0})), "");
        assert_eq!(describe(json!({"duration_ms":0})), "00:00");
        assert_eq!(
            describe(json!({"duration_ms":-1, "filename":"bird.wav"})),
            ""
        );
        let clip = json!({"duration_ms":61000, "original_filename":" ", "filename":"bird.wav"});
        assert_eq!(describe(clip), "01:01");
    }

    #[test]
    fn recording_detail_uses_local_date_and_selected_clock() {
        let clip = json!({"recorded_at_ms":1773742920000_i64, "duration_ms":61000, "original_filename":"Dawn.wav"});
        let at = chrono::DateTime::from_timestamp_millis(1773742920000).unwrap().with_timezone(&chrono::Local);
        let nb = recording_detail(&clip, "nb", format::Clock::H24);
        assert!(nb.starts_with(&format::date("nb", at.date_naive())));
        assert!(nb.ends_with(&format!("{}, 01:01", at.format("%H:%M"))));
        assert_ne!(nb, recording_detail(&clip, "en", format::Clock::H24));
        assert_ne!(nb, recording_detail(&clip, "nb", format::Clock::H12));
    }
}
