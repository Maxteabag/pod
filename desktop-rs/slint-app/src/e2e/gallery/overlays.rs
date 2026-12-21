//! In-window overlays only. No OS capture, prompt submission or audio playback.
use super::*;
use crate::{
    AppWindow, QuickSummonBridge, StorySegmentBar, StoryViewerBridge, VoiceBridge, quick_summon,
    stories_view, voice_view,
};

const PROMPT: &str = "Which milestones moved since the last planning review?";

fn capture(out: &str, name: &'static str, overlay: &'static str, inspect: fn(&AppWindow)) -> Stage {
    let out = out.to_owned();
    (
        name,
        Box::new(move |_, window, elapsed| {
            if elapsed < Duration::from_millis(300) || window.get_overlay() != overlay {
                return false;
            }
            inspect(window);
            shot(&out, name);
            true
        }),
    )
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push((
        "open quick summon",
        Box::new(|_, window, _| {
            let context = quick_summon::ActiveWindow {
                app: "Calendar".into(),
                title: "Quarterly planning — Product and engineering milestones".into(),
                ..Default::default()
            };
            quick_summon::open(&app_now(), window, Some(context), false);
            true
        }),
    ));
    stages.push((
        "draft a question",
        Box::new(|_, window, elapsed| {
            if elapsed < Duration::from_millis(300) || !spoken_drawn("quick-summon-target") {
                return false;
            }
            headless::type_text(PROMPT);
            check(
                window.global::<QuickSummonBridge>().get_prompt() == PROMPT,
                "summon receives typing",
            );
            true
        }),
    ));
    stages.push(capture(
        out,
        "overlays-01-summon",
        quick_summon::OVERLAY,
        |window| {
            let bridge = window.global::<QuickSummonBridge>();
            let send = native_ui_checks::element("quick-summon-send")
                .as_ref()
                .map(rect);
            let chip = native_ui_checks::element("quick-summon-capture")
                .as_ref()
                .map(rect);
            check(
                send.zip(chip)
                    .is_some_and(|(s, c)| c.0 + c.2 <= s.0 + s.2 + 0.5),
                &format!("screenshot {chip:?} clears the panel edge at send {send:?}"),
            );
            check(
                !bridge.get_picker_open() && bridge.get_target_name() == "Rachel",
                "Rachel is selected",
            );
            for id in [
                "quick-summon-target",
                "quick-summon-context-chip",
                "quick-summon-send",
            ] {
                check(
                    in_window(window, native_ui_checks::element(id).as_ref().map(rect)),
                    id,
                );
            }
        },
    ));
    stages.push((
        "expand summon targets",
        Box::new(|_, _, _| native_ui_checks::click("quick-summon-target")),
    ));
    stages.push(capture(
        out,
        "overlays-02-targets",
        quick_summon::OVERLAY,
        |window| {
            let bridge = window.global::<QuickSummonBridge>();
            check(
                bridge.get_picker_open() && bridge.get_targets().row_count() > 1,
                "target list expanded",
            );
            check(
                in_window(
                    window,
                    native_ui_checks::element("quick-summon-option:rachel")
                        .as_ref()
                        .map(rect),
                ),
                "active target is visible",
            );
        },
    ));
    stages.push((
        "dismiss summon",
        Box::new(|_, window, _| {
            window.global::<QuickSummonBridge>().invoke_dismiss();
            true
        }),
    ));
    stages.push((
        "open Rachel's voices",
        Box::new(|_, window, _| {
            if !window.get_overlay().is_empty() {
                return false;
            }
            voice_view::open(&app_now(), window, "rachel", "Rachel");
            true
        }),
    ));
    stages.push((
        "load voice choices",
        Box::new(|_, window, _| {
            let bridge = window.global::<VoiceBridge>();
            !bridge.get_loading() && bridge.get_voices().row_count() >= 2
        }),
    ));
    stages.push(capture(out, "overlays-03-voices", "voices", |window| {
        let bridge = window.global::<VoiceBridge>();
        check(
            bridge.get_agent_name() == "Rachel" && !bridge.get_bio().is_empty(),
            "voice bio loaded",
        );
        for voice in bridge.get_voices().iter() {
            println!("gallery voice {:?} {:?}", voice.id.as_str(), voice.label.as_str());
            check(
                in_window(window, labelled(voice.label.as_str())),
                "voice choice fits in the window",
            );
        }
    }));
    stages.push((
        "close voices",
        Box::new(|_, window, _| {
            window.global::<VoiceBridge>().invoke_close();
            true
        }),
    ));
    stages.push((
        "show a planning story",
        Box::new(|app, window, _| {
            if !window.get_overlay().is_empty() {
                return false;
            }
            // The standard fake Host has no Story feed. Use the real overlay and
            // project two fixed slides without starting a timer or fetching media.
            let story = window.global::<StoryViewerBridge>();
            story.set_session("rachel".into());
            story.set_agent_name("Rachel".into());
            story.set_agent_initial("R".into());
            story.set_agent_portrait(crate::avatar_view::portrait(app, "rachel", 36.));
            story.set_host_label("Studio workstation".into());
            story.set_stamp("09:42".into());
            story.set_group_count(3);
            story.set_slide_count(4);
            story.set_media_kind("none".into());
            story.set_artifact_label("STORY".into());
            story.set_title("The pilot moves to Thursday".into());
            story.set_caption(
                concat!(
                    "The design review is complete. Support will join the first two onboarding ",
                    "sessions and collect feedback before Friday’s rollout."
                )
                .into(),
            );
            progress(window, 1);
            crate::commands::open_overlay(app, window, stories_view::OVERLAY);
            window.invoke_focus_story_viewer();
            true
        }),
    ));
    stages.push(capture(
        out,
        "overlays-04-story",
        stories_view::OVERLAY,
        |window| {
            let story = window.global::<StoryViewerBridge>();
            check(
                in_window(window, labelled(story.get_title().as_str())),
                "story title is drawn",
            );
            check(
                in_window(window, labelled(story.get_caption().as_str())),
                "story caption is drawn",
            );
        },
    ));
    stages.push((
        "pause on a video without a poster and draft a reply",
        Box::new(|_, window, _| {
            let story = window.global::<StoryViewerBridge>();
            story.invoke_toggle_pause();
            progress(window, 2);
            story.set_media_kind("video".into());
            story.set_duration_label("0:42".into());
            story.set_artifact_label("VIDEO".into());
            story.set_title("A walkthrough of the new onboarding flow".into());
            story.set_caption("The final step now includes the team invitation.".into());
            story.set_reply_text("Can we show the invite on mobile too?".into());
            true
        }),
    ));
    stages.push(capture(
        out,
        "overlays-05-story-video",
        stories_view::OVERLAY,
        |window| {
            let story = window.global::<StoryViewerBridge>();
            check(
                story.get_paused() && !story.get_reply_text().is_empty(),
                "paused with an unsent reply",
            );
            let play = labelled(&clarp_core::tr!("Play video"));
            let title = labelled(story.get_title().as_str());
            let caption = labelled(story.get_caption().as_str());
            check(
                in_window(window, title)
                    && in_window(window, play)
                    && in_window(window, caption)
                    && play
                        .zip(caption)
                        .is_some_and(|(p, c)| p.1 >= c.1 + c.3 + 6.),
                &format!(
                    "video play target {play:?} sits below title {title:?} and caption {caption:?}"
                ),
            );
        },
    ));
}

fn progress(window: &AppWindow, index: usize) {
    let story = window.global::<StoryViewerBridge>();
    story.set_slide_index(index as i32);
    let bars: Vec<_> = clarp_presenter::stories::segment_fills(4, index, 0.45)
        .into_iter()
        .map(|fill| StorySegmentBar { fill })
        .collect();
    story.set_segments(slint::ModelRc::new(slint::VecModel::from(bars)));
}
