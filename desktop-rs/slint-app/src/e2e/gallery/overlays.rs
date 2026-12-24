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

// Inspect shaped text inside the summon panel even when the accessible
// name belongs to the button around it.
fn summon_text(window: &AppWindow, label: &str) -> Option<Rect> {
    use i_slint_core::{item_tree::ItemRc, window::WindowInner};
    let root = ItemRc::new_root(WindowInner::from_pub(window.window()).component());
    let panel = chrome_layout_checks::descendant(&root, "quick-summon")?;
    errorbar::label_bounds(&panel, label)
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
    stages.push(capture(
        out,
        "overlays-00-empty",
        quick_summon::OVERLAY,
        |window| {
            let bridge = window.global::<QuickSummonBridge>();
            // i18n: Quick chat, prompt placeholder
            let hint = clarp_core::tr!("Ask an agent anything…");
            let area = summon_text(window, &hint);
            check(
                bridge.get_prompt().is_empty() && in_window(window, area),
                &format!("the empty prompt shows its placeholder {hint:?} {area:?}"),
            );
        },
    ));
    // Simulate a pending capture on the bridge. Never invoke OS capture.
    stages.push((
        "press Enter during a pending attachment",
        Box::new(|_, window, _| {
            let bridge = window.global::<QuickSummonBridge>();
            if !bridge.get_prompt().is_empty() {
                check(false, "expected an empty draft during capture");
                return true;
            }
            bridge.set_capturing_screenshot(true);
            headless::press(slint::platform::Key::Return);
            true
        }),
    ));
    stages.push(capture(
        out,
        "overlays-00-pending",
        quick_summon::OVERLAY,
        |window| {
            let bridge = window.global::<QuickSummonBridge>();
            // i18n: Quick chat, attachment chip while capturing a window
            let pending = clarp_core::tr!("Capturing…");
            check(
                bridge.get_capturing_screenshot()
                    && !bridge.get_prompt_required()
                    && bridge.get_status_note().is_empty()
                    && in_window(window, summon_text(window, &pending)),
                &format!("pending attachment keeps its status {pending:?}"),
            );
        },
    ));
    stages.push((
        "request validation on an empty draft",
        Box::new(|_, window, _| {
            window.global::<QuickSummonBridge>().set_capturing_screenshot(false);
            if !window.global::<QuickSummonBridge>().get_prompt().is_empty() {
                check(false, "expected an empty draft before pressing Enter");
                return true;
            }
            headless::press(slint::platform::Key::Return);
            true
        }),
    ));
    stages.push(capture(
        out,
        "overlays-00-required",
        quick_summon::OVERLAY,
        |window| {
            // i18n: Quick chat, inline hint for an empty submission
            let warning = clarp_core::tr!("Type a prompt or attach a screenshot");
            check(
                window.global::<QuickSummonBridge>().get_prompt_required()
                    && in_window(window, labelled(&warning)),
                &format!("empty draft warning {warning:?}"),
            );
        },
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
            check(
                !bridge.get_prompt_required()
                    // i18n: Quick chat, inline hint for an empty submission
                    && labelled(&clarp_core::tr!("Type a prompt or attach a screenshot")).is_none(),
                "editing the draft clears the empty hint",
            );
            for label in [
                // i18n: Quick chat, accessible name of the floating panel
                clarp_core::tr!("Quick chat"),
                // i18n: Quick chat, accessible name of the prompt field
                clarp_core::tr!("Quick chat message"),
                // i18n: Quick chat, checkbox to open the chat after sending
                clarp_core::tr!("Open in main window"),
                // i18n: Quick chat, button to attach an image of the active window
                clarp_core::tr!("Attach active window screenshot"),
                // i18n: Quick chat, checkbox to include the active window title
                clarp_core::tr!("Include active window context"),
            ] {
                check(in_window(window, labelled(&label)), &format!("summon control {label:?}"));
            }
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
    // A capture error belongs to the attachment and must survive a prompt edit.
    stages.push((
        "edit with a simulated capture error",
        Box::new(|_, window, _| {
            let bridge = window.global::<QuickSummonBridge>();
            // i18n: Quick chat, error when the active window could not be captured
            bridge.set_status_note(clarp_core::tr!("Could not capture window screenshot").into());
            headless::type_text("!");
            true
        }),
    ));
    stages.push(capture(
        out,
        "overlays-01-warning",
        quick_summon::OVERLAY,
        |window| {
            let bridge = window.global::<QuickSummonBridge>();
            // i18n: Quick chat, error when the active window could not be captured
            let warning = clarp_core::tr!("Could not capture window screenshot");
            check(
                bridge.get_prompt().as_str().strip_suffix('!') == Some(PROMPT)
                    && !bridge.get_prompt_required()
                    && in_window(window, labelled(&warning)),
                &format!("editing preserves attachment error {warning:?}"),
            );
        },
    ));
    // Project only the attachment chip. No OS capture or file is involved.
    stages.push((
        "preview a window attachment",
        Box::new(|_, window, _| {
            let bridge = window.global::<QuickSummonBridge>();
            headless::press(slint::platform::Key::Backspace);
            bridge.set_status_note("".into());
            // i18n: Quick chat, attached screenshot with width and height in pixels
            bridge.set_screenshot_label(clarp_core::tr!("Window screenshot, {}×{}", 1920, 1080).into());
            bridge.set_has_screenshot(true);
            true
        }),
    ));
    stages.push(capture(
        out,
        "overlays-01-window",
        quick_summon::OVERLAY,
        |window| {
            // i18n: Quick chat, attached screenshot with width and height in pixels
            let name = clarp_core::tr!("Window screenshot, {}×{}", 1920, 1080);
            // i18n: Quick chat, button to discard the attached image
            let remove = clarp_core::tr!("Remove screenshot");
            let button = labelled(&remove);
            let label = summon_text(window, &name);
            check(
                in_window(window, button)
                    && in_window(window, label)
                    && label.zip(button).is_some_and(|(l, b)| l.0 + l.2 <= b.0 + 0.5),
                &format!("window attachment {name:?} clears {remove:?}"),
            );
        },
    ));
    stages.push((
        "remove the preview",
        Box::new(|_, _, _| native_ui_checks::click("quick-summon-remove-screenshot")),
    ));
    stages.push((
        "return to the same draft",
        Box::new(|_, window, _| {
            if !spoken_drawn("quick-summon-capture") {
                return false;
            }
            check(
                window.global::<QuickSummonBridge>().get_prompt() == PROMPT,
                "removing the attachment preserves the draft",
            );
            true
        }),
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
        "choose a new quick chat",
        Box::new(|_, _, _| {
            native_ui_checks::click(&format!("quick-summon-option:{}", quick_summon::NEW_CHAT_SESSION))
        }),
    ));
    stages.push((
        "retry a draft with a retired startup backend",
        Box::new(|app, window, _| {
            let bridge = window.global::<QuickSummonBridge>();
            if bridge.get_picker_open() || !bridge.get_target_is_new() {
                return false;
            }
            if app.engine.borrow().quick_start_backend() != clarp_core::catalog::LEGACY_ANTIGRAVITY {
                check(false, "the scratch profile must have the retired backend");
                return true;
            }
            headless::press(slint::platform::Key::Return);
            true
        }),
    ));
    stages.push(capture(
        out,
        "overlays-02-refused",
        quick_summon::OVERLAY,
        |window| {
            let bridge = window.global::<QuickSummonBridge>();
            let reason = bridge.get_launch_error();
            check(
                bridge.get_target_is_new()
                    && bridge.get_prompt() == PROMPT
                    // i18n: Quick chat, choose a new backend when a saved one has been retired
                    && reason.as_str() == clarp_core::tr!("Choose a provider for the new chat")
                    && reason == window.get_error()
                    && in_window(window, summon_text(window, &reason))
                    // i18n: Accessibility label of the app error notification
                    && labelled(&clarp_core::tr!("Error banner")).is_none()
                    && posts("/agents").is_empty(),
                &format!("a refused quick chat keeps the draft and shows one reason {reason:?}"),
            );
        },
    ));
    stages.push((
        "return to the active chat with the same draft",
        Box::new(|_, _, _| {
            headless::press_with(&[slint::platform::Key::Shift], slint::platform::Key::Backtab);
            true
        }),
    ));
    stages.push(capture(
        out,
        "overlays-02-retargeted",
        quick_summon::OVERLAY,
        |window| {
            let bridge = window.global::<QuickSummonBridge>();
            check(
                bridge.get_target_name() == "Rachel"
                    && !bridge.get_target_is_new()
                    && bridge.get_prompt() == PROMPT
                    && bridge.get_launch_error().is_empty()
                    && !window.get_error().is_empty()
                    && summon_text(window, &window.get_error()).is_none()
                    && posts("/agents").is_empty(),
                "returning to Rachel keeps the draft and clears the inline startup error",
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
        "dismiss the retained launch warning",
        Box::new(|app, window, elapsed| {
            if !window.get_overlay().is_empty() || elapsed < Duration::from_millis(200) {
                return false;
            }
            check(
                !window.get_error().is_empty()
                    // i18n: Accessibility label of the app error notification
                    && labelled(&clarp_core::tr!("Error banner")).is_some(),
                "the outstanding startup warning returns after dismissal",
            );
            app.engine.borrow_mut().clear_error();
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
            story.set_artifact_label(clarp_presenter::artifacts::card_label("story").into());
            story.set_title("The pilot moves to Thursday".into());
            story.set_caption(
                concat!(
                    "The design review is complete. Support will join the first two onboarding ",
                    "sessions and collect feedback before Friday’s rollout."
                )
                .into(),
            );
            // A three-part story occupies three of this agent's four slides.
            story.set_part_label(clarp_presenter::stories::part_label(Some(2), Some(3)).into());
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
            let part = story.get_part_label();
            let area = labelled(part.as_str());
            let host = labelled(story.get_host_label().as_str());
            check(
                !part.is_empty()
                    && in_window(window, area)
                    && area.zip(host).is_some_and(|(p, h)| p.0 >= h.0 + h.2),
                &format!("story part {part:?} at {area:?} beside host {host:?}"),
            );
            let badge = story.get_artifact_label();
            check(
                in_window(window, labelled(badge.as_str())),
                &format!("story badge {badge:?}"),
            );
            check(
                // i18n: Story viewer, button to pause playback
                in_window(window, labelled(&clarp_core::tr!("Pause story (Space)"))),
                "the playing story exposes its pause control",
            );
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
    // Project a pending download without fetching media.
    stages.push((
        "show pending story media",
        Box::new(|_, window, _| {
            let story = window.global::<StoryViewerBridge>();
            story.set_media_kind("image".into());
            story.set_media_loading(true);
            true
        }),
    ));
    stages.push(capture(
        out,
        "overlays-04-loading",
        stories_view::OVERLAY,
        |window| {
            let story = window.global::<StoryViewerBridge>();
            // i18n: Story viewer, status while media downloads
            let status = labelled(&clarp_core::tr!("Loading media…"));
            let caption = labelled(story.get_caption().as_str());
            check(
                in_window(window, status)
                    && status.zip(caption).is_some_and(|(s, c)| s.1 >= c.1 + c.3),
                &format!("story loading status {status:?} below the caption {caption:?}"),
            );
        },
    ));
    stages.push((
        "pause on a video without a poster and draft a reply",
        Box::new(|_, window, _| {
            let story = window.global::<StoryViewerBridge>();
            story.set_media_loading(false);
            story.invoke_toggle_pause();
            story.set_part_label("".into());
            progress(window, 2);
            story.set_media_kind("video".into());
            story.set_duration_label("0:42".into());
            story.set_artifact_label(clarp_presenter::artifacts::card_label("video").into());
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
            let badge = story.get_artifact_label();
            check(
                in_window(window, labelled(badge.as_str())),
                &format!("story badge {badge:?}"),
            );
            check(
                story.get_paused() && !story.get_reply_text().is_empty(),
                "paused with an unsent reply",
            );
            // i18n: Story viewer, buttons to resume playback or close the viewer
            for label in [
                clarp_core::tr!("Resume story (Space)"),
                clarp_core::tr!("Close stories (Esc)"),
            ] {
                check(
                    in_window(window, labelled(&label)),
                    &format!("story control {label:?}"),
                );
            }
            // i18n: Story viewer, button to start video playback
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
