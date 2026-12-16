//! Captures the normal chat workspace against the fake Host. Pin the two
//! hero phases only after checking that the production timer advances them.

use std::time::Duration;

use serde_json::json;
use slint::{ComponentHandle, Image};

use super::{app_now, check, control, live_checks, native_ui_checks, rect, run_stages, shot};
use crate::{ChatLook, LiquidPrism, Palette, headless, liquid_shader};

const DRAFT: &str = "Leave a little room for the light.";

pub(super) fn check_theme(out: String) {
    let out_a = out.clone();
    let out_b = out.clone();
    run_stages(vec![
        (
            "apply through theme selection",
            Box::new(move |app, window, _| {
                if app.engine.borrow().connection_state() != "live" {
                    return false;
                }
                crate::look::set_pref(&app_now(), window, "interactionmode", "standard");
                crate::look::set_pref(&app_now(), window, "uiscale", "1");
                app.engine
                    .borrow_mut()
                    .with_panes(|panes| panes.set_active_session(""));
                app.engine.borrow_mut().set_reading_theme("liquid-prism");
                crate::pump();
                let prism = window.global::<LiquidPrism>();
                check(
                    prism.get_enabled(),
                    "the reading theme enables the optical surface",
                );
                // Keep the starting frame for the next stage.
                START.with(|start| start.replace(prism.get_frame()));
                true
            }),
        ),
        (
            "observe the live render",
            Box::new(|_, window, elapsed| {
                if elapsed < Duration::from_millis(200) {
                    return false;
                }
                let changed = START
                    .with(|start| *start.borrow() != window.global::<LiquidPrism>().get_frame());
                check(
                    changed,
                    "the visible welcome surface advances with the production timer",
                );
                live_checks::set_reduced_motion(true);
                true
            }),
        ),
        (
            "freeze at the reduced-motion frame",
            Box::new(move |_, window, _| {
                let prism = window.global::<LiquidPrism>();
                if !window.global::<ChatLook>().get_reduced_motion() {
                    return false;
                }
                START.with(|start| start.replace(prism.get_frame()));
                true
            }),
        ),
        (
            "pose the first hero",
            Box::new(|_, window, elapsed| {
                if elapsed < Duration::from_millis(300) {
                    return false;
                }
                check(
                    START.with(|start| {
                        *start.borrow() == window.global::<LiquidPrism>().get_frame()
                    }),
                    "Reduce Motion holds the optical surface",
                );
                check(
                    native_ui_checks::element("empty-pane-new-chat").is_some(),
                    "the welcome stage offers New chat",
                );
                liquid_shader::show_frame(window, 0.5, 0.25);
                true
            }),
        ),
        (
            "capture the first hero",
            Box::new(move |_, window, _| {
                let frame = headless::frame_rgb();
                check(frame.dimensions() == (1280, 800), "1280×800 capture");
                check(
                    frame
                        .enumerate_pixels()
                        .any(|(x, y, p)| x > 440 && y > 610 && p[2] > 95),
                    "the lower horizon draws luminous pixels",
                );
                shot(&out_a, "liquid-prism-welcome-t0.5");
                HERO.with(|stored| stored.replace(Some(frame)));
                liquid_shader::show_frame(window, 2.4, 0.25);
                true
            }),
        ),
        (
            "capture the second hero and open a chat",
            Box::new(move |app, _, _| {
                let frame = headless::frame_rgb();
                let hero = HERO.with(|stored| stored.take());
                check(
                    hero.as_ref().is_some_and(|a| {
                        (620..780).any(|y| (470..1100).any(|x| a[(x, y)] != frame[(x, y)]))
                    }),
                    "the two phases change the drawn lower horizon",
                );
                shot(&out_b, "liquid-prism-welcome-t2.4");
                check(control("/__control/turns", &json!({"session": "rachel", "turns": [
                {"id": "prism-question", "role": "user", "text": "What makes the light bend in reeded glass?"},
                {"id": "prism-answer", "role": "assistant", "text": "Each rounded reed bends light at a slightly different angle. The curves break a single reflection into narrow bands.\n\nAt the edge of a reed, violet and cyan separate. A little silver catches along the rim before the light fades back into the dark."}
            ]})).is_ok(), "the chat fixture was accepted");
                app.engine.borrow_mut().select("rachel");
                crate::pump();
                true
            }),
        ),
        (
            "show messages and a draft",
            Box::new(|app, window, _| {
                if !app.active_messages().is_some_and(|rows| {
                    use slint::Model;
                    rows.iter().any(|row| row.id == "prism-answer")
                }) {
                    return false;
                }
                app.set_draft_at(&app.active_id(), DRAFT, DRAFT.len());
                liquid_shader::show_frame(window, 1.8, 0.85);
                true
            }),
        ),
        (
            "capture the composer horizon",
            Box::new(move |app, window, _| {
                if app.active_draft() != DRAFT {
                    return false;
                }
                let palette = window.global::<Palette>();
                let bytes = |c: slint::Color| [c.red(), c.green(), c.blue()];
                let ink = bytes(palette.get_text());
                let canvas = bytes(palette.get_window());
                let ratio = beauty_compiler::color::contrast(ink, canvas);
                check(
                    ratio >= 7.0,
                    &format!("reading ink on obsidian is {ratio:.2}:1"),
                );
                let id = format!("composer-box:{}", app.active_id());
                let Some(dock) = native_ui_checks::element(&id) else {
                    return false;
                };
                let (x, y, width, height) = rect(&dock);
                if height < 30. {
                    return false;
                }
                let frame = headless::frame_rgb();
                check(
                    frame.get_pixel(x as u32 + 8, y as u32 - 12).0 == canvas,
                    "the reading lane stays obsidian above the dock",
                );
                check(
                    ((y + height * 0.5) as u32..(y + height - 1.) as u32).any(|py| {
                        ((x + 15.) as u32..(x + width * 0.13) as u32)
                            .any(|px| frame.get_pixel(px, py)[2] > canvas[2] + 4)
                    }),
                    "the composer dock draws the restrained optical horizon",
                );
                shot(&out, "liquid-prism-active-chat");
                check(
                    native_ui_checks::click("sidebar-new-chat"),
                    "open New chat from the sidebar",
                );
                true
            }),
        ),
        (
            "the new-chat stage shares the hero surface",
            Box::new(|app, _, _| {
                if native_ui_checks::element("instant-new-chat-canvas").is_none() {
                    return false;
                }
                let blue_pixels = headless::frame_rgb()
                    .enumerate_pixels()
                    .filter(|(x, y, p)| {
                        *x > 440 && *y > 610 && p[2] > 95 && p[2] > p[0].saturating_add(20)
                    })
                    .count();
                check(
                    blue_pixels > 200,
                    "the optical horizon shows through New chat",
                );
                app.engine
                    .borrow_mut()
                    .set_reading_theme("obsidian-frost-dark");
                crate::pump();
                live_checks::set_reduced_motion(false);
                true
            }),
        ),
        (
            "leaving Liquid Prism stops the animation",
            Box::new(|_, window, elapsed| {
                if elapsed < Duration::from_millis(200) {
                    return false;
                }
                check(
                    !window.global::<LiquidPrism>().get_enabled()
                        && window.global::<LiquidPrism>().get_frame() == Image::default(),
                    "leaving the theme releases its frame and disables its timer",
                );
                true
            }),
        ),
    ]);
}

thread_local! {
    static START: std::cell::RefCell<Image> = std::cell::RefCell::new(Image::default());
    static HERO: std::cell::RefCell<Option<image::RgbImage>> = const { std::cell::RefCell::new(None) };
}
