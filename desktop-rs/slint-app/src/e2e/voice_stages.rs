//! Populated visual fixtures only. No provider, live microphone or recording.
use super::super::{Stage, check, run_stages};
use crate::{
    AppWindow, LiquidPrism, MeetingBridge, RecordingRow, RecordingsBridge, StageAgent, StageBridge,
};
use slint::{ComponentHandle, ModelRc};
use std::time::Duration;

fn person(name: &str, status: &str) -> StageAgent {
    StageAgent {
        name: name.into(),
        initial: name[..1].into(),
        status: status.into(),
        speaking: status == "Speaking",
        held: status == "On hold",
        ..Default::default()
    }
}
fn populate(w: &AppWindow, mode: &str) {
    let b = w.global::<StageBridge>();
    b.set_mode(mode.into());
    b.set_elapsed("07:42".into());
    b.set_status("Speaking".into());
    b.set_speaker(true);
    b.set_level(0.82);
    b.set_caption("We have two open questions about the launch. Let’s start with timing.".into());
    b.set_people(ModelRc::from(
        &[
            person("Mira", "Speaking"),
            person("Kai", "Listening"),
            person("Iris", "On hold"),
        ][..],
    ));
    b.set_choices(ModelRc::from(&[person("Finn", ""), person("Leo", "")][..]));
    b.set_handoff(if mode == "oracle" { "Mira" } else { "" }.into());
    if mode == "meetings" {
        let m = w.global::<MeetingBridge>();
        m.set_title("Launch review".into());
        m.set_tags("design, launch".into());
        m.set_notes(
            "Walk through the timeline.\nConfirm owners for release notes and follow-up.".into(),
        );
        m.set_preview_id("meeting_1".into());
        m.set_preview("Mira will review the new navigation with the team on Friday.".into());
        m.set_level(0.78);
        m.set_active(true);
        let r = w.global::<RecordingsBridge>();
        r.set_elapsed("18:26".into());
        r.set_status("Saved on this Host".into());
        m.set_recent(ModelRc::from(
            &[
                RecordingRow {
                    key: "meeting_1".into(),
                    title: "Design check-in".into(),
                    detail: "22:14   ·   Dec 18".into(),
                    notes: "Review the new navigation with the team on Friday.".into(),
                    ..Default::default()
                },
                RecordingRow {
                    key: "meeting_2".into(),
                    title: "Weekly planning".into(),
                    detail: "36:10   ·   Dec 15".into(),
                    notes: "The first release will include the audio workspace.".into(),
                    ..Default::default()
                },
            ][..],
        ));
    }
}
pub(super) fn run(out: String) {
    let mut stages: Vec<Stage> = vec![];
    for theme in ["cobalt-pool", "sunlit-muscat"] {
        for mode in ["calls", "oracle", "meetings"] {
            stages.push((
                "prepare stage",
                Box::new(move |app, w, _| {
                    if !app.engine.borrow().connected() {
                        return false;
                    }
                    w.window().set_size(slint::PhysicalSize::new(1280, 800));
                    w.window().set_position(slint::PhysicalPosition::new(0, 0));
                    app.engine.borrow_mut().set_reading_theme(theme);
                    crate::pump();
                    super::super::quiet(true);
                    w.set_surface(mode.into());
                    populate(w, mode);
                    true
                }),
            ));
            let out = out.clone();
            stages.push((
                "capture stage",
                Box::new(move |_, w, t| {
                    let prism = w.global::<LiquidPrism>();
                    if t < Duration::from_millis(1900)
                        || !prism.get_gpu()
                        || prism.get_theme() != theme
                    {
                        return false;
                    }
                    check(w.get_surface() == mode, "correct surface");
                    let saved = std::process::Command::new("ffmpeg")
                        .args([
                            "-nostdin",
                            "-loglevel",
                            "error",
                            "-y",
                            "-f",
                            "x11grab",
                            "-draw_mouse",
                            "0",
                            "-video_size",
                            "1280x800",
                            "-i",
                            &std::env::var("DISPLAY").unwrap(),
                            "-frames:v",
                            "1",
                            &format!("{out}/{mode}-{theme}.png"),
                        ])
                        .status();
                    check(saved.is_ok_and(|s| s.success()), mode);
                    true
                }),
            ));
        }
    }
    run_stages(stages);
}
