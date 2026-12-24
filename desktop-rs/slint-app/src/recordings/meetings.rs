use super::*;
use clarp_net::control::Channel;
thread_local! {
    static HOST:RefCell<String>=const{RefCell::new(String::new())};
}
pub(super) fn scope(app: &App, w: &AppWindow) {
    let engine = app.engine.borrow();
    HOST.with_borrow_mut(|host| {
        if host != engine.server_id() {
            *host = engine.server_id().into();
            let b = w.global::<MeetingBridge>();
            b.set_working(false);
            b.set_preview_id("".into());
            b.set_preview("".into());
            if !MIC.with_borrow(|slot| slot.as_ref().is_some_and(|m| m.meeting)) {
                clear(w);
            }
        }
    });
}
pub(super) fn clear(w: &AppWindow) {
    let b = w.global::<MeetingBridge>();
    b.set_title("".into());
    b.set_notes("".into());
    b.set_tags("".into());
    b.set_mix(false);
}
pub(super) fn metadata(w: &AppWindow) -> Value {
    let b = w.global::<MeetingBridge>();
    let mut tags = vec!["meeting".to_owned()];
    tags.extend(
        b.get_tags()
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "meeting")
            .map(str::to_owned),
    );
    let title = b.get_title();
    let title = if title.trim().is_empty() {
        let now = chrono::Local::now();
        let when = clarp_core::time_format::day_and_time(now.timestamp_millis(), &now);
        // i18n: Meetings, the title a meeting gets when none was written; the value is the day and time
        tr!("Meeting {}", when)
    } else {
        title.trim().to_owned()
    };
    json!({"title":title,"notes":b.get_notes().as_str(),"tags":tags})
}
pub(super) fn wire(w: &AppWindow) {
    let b = w.global::<MeetingBridge>();
    b.set_can_mix(cfg!(target_os = "linux"));
    b.bind_meeting_action(|action, id| {
        let (Some(app), Some(w)) = (crate::app(), crate::window()) else {
            return;
        };
        let bridge = w.global::<RecordingsBridge>();
        bridge.set_problem("".into());
        if let Err(e) = apply_action(&app, &w, &action, &id) {
            bridge.set_problem(e.into());
        }
    });
}
fn apply_action(app: &Rc<App>, w: &AppWindow, action: &str, id: &str) -> Result<(), String> {
    if w.get_surface() != "meetings" || !app.features.borrow().is_command_allowed("recordings") {
        // i18n: Meetings, error when the Recordings feature is off
        return Err(tr!("Enable Recordings to save meetings"));
    }
    let b = w.global::<MeetingBridge>();
    if action == "start" {
        if MIC.with_borrow(Option::is_some) {
            // i18n: Recordings and meetings, error when a recording is already being made
            return Err(tr!("Already recording"));
        }
        if playback::recording_active() {
            playback::close()
        }
        let mic = Capture::start(
            app.engine.borrow().recording_directory()?,
            true,
            b.get_can_mix() && b.get_mix(),
        )?;
        MIC.set(Some(mic));
        update(app, w);
        return Ok(());
    }
    let clip = app
        .engine
        .borrow()
        .recordings()
        .items
        .iter()
        .find(|v| v["id"] == id)
        .cloned()
        // i18n: Meetings, error when the chosen meeting is no longer there
        .ok_or_else(|| tr!("Meeting unavailable"))?;
    match action {
        "send" => DesktopCommandRegistry::recording("send_to_agent", json!({"id":id})),
        "open" => {
            open(app, w);
            app.engine
                .borrow_mut()
                .search_recordings(clip["title"].as_str().unwrap_or_default().into());
            Ok(())
        }
        "transcribe" if !b.get_working() => {
            let (base, token) = app
                .engine
                .borrow()
                .endpoint()
                // i18n: Meetings, error when a transcript is asked for with no computer connected
                .ok_or_else(|| tr!("Connect to a computer first"))?;
            let net = Channel::new(base, &token)?;
            let rt = app.engine.borrow().runtime();
            let generation = app
                .engine
                .borrow()
                .voice_generation()
                // i18n: Meetings, error when a transcript is asked for with no computer connected
                .ok_or_else(|| tr!("Connect to a computer first"))?;
            b.set_preview_id(id.into());
            // i18n: Meetings, in place of the transcript while it is being made
            b.set_preview(tr!("Transcribing…").into());
            b.set_working(true);
            let id = id.to_owned();
            let app = app.clone();
            slint::spawn_local(async move {
                let task = rt
                    .spawn(async move { net.meeting_transcript(&id).await })
                    .await;
                let Some(w) = crate::window() else { return };
                let b = w.global::<MeetingBridge>();
                if app.engine.borrow().voice_generation() != Some(generation) {
                    return;
                }
                b.set_working(false);
                // i18n: Meetings, error when making the transcript was interrupted
                match task.unwrap_or_else(|_| Err(tr!("Transcription stopped"))) {
                    Ok(text) => b.set_preview(text.into()),
                    Err(e) => {
                        b.set_preview_id("".into());
                        w.global::<RecordingsBridge>().set_problem(e.into());
                    }
                }
            })
            .unwrap();
            Ok(())
        }
        _ => Err("Meeting action unavailable".into()),
    }
}
