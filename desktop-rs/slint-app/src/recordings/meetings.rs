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
        chrono::Local::now()
            .format("Meeting %b %d, %H:%M")
            .to_string()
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
        return Err("Enable Recordings to save meetings".into());
    }
    let b = w.global::<MeetingBridge>();
    if action == "start" {
        if MIC.with_borrow(Option::is_some) {
            return Err("Already recording".into());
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
        .ok_or("Meeting unavailable")?;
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
                .ok_or("Connect to a computer first")?;
            let net = Channel::new(base, &token)?;
            let rt = app.engine.borrow().runtime();
            let generation = app
                .engine
                .borrow()
                .voice_generation()
                .ok_or("Connect to a computer first")?;
            b.set_preview_id(id.into());
            b.set_preview("Transcribing…".into());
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
                match task.unwrap_or_else(|_| Err("Transcription stopped".into())) {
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
