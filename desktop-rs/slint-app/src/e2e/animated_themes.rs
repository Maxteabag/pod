//! Exercise direct animated-to-animated transitions while motion is off.
//! Each capture comes from the normal welcome screen against the fake Host.
use super::{Stage, check, live_checks, run_stages, shot};
use crate::{ChatLook, LiquidPrism, Palette};
use slint::{ComponentHandle, Image};
use std::time::Duration;

pub(super) fn run(out: String) {
    let mut stages: Vec<Stage> = vec![(
        "open welcome",
        Box::new(|app, _, _| {
            if app.engine.borrow().connection_state() != "live" {
                return false;
            }
            app.engine
                .borrow_mut()
                .with_panes(|panes| panes.set_active_session(""));
            live_checks::set_reduced_motion(true);
            true
        }),
    )];
    for id in crate::liquid_shader::theme_ids() {
        let out = out.clone();
        stages.push((
            "switch shader",
            Box::new(move |app, window, _| {
                if !window.global::<ChatLook>().get_reduced_motion() {
                    return false;
                }
                let prism = window.global::<LiquidPrism>();
                let before = prism.get_frame();
                app.engine.borrow_mut().set_reading_theme(id);
                crate::pump();
                check(
                    prism.get_enabled()
                        && prism.get_theme() == id
                        && prism.get_frame() != before
                        && prism.get_frame() != Image::default(),
                    id,
                );
                check(
                    window.global::<Palette>().get_light()
                        == matches!(id, "riso-halftone" | "compass-field" | "sunlit-muscat"),
                    "correct ink polarity",
                );
                true
            }),
        ));
        let mut frame = None;
        stages.push((
            "capture settled theme",
            Box::new(move |_, window, elapsed| {
                let prism = window.global::<LiquidPrism>();
                let (sampled, still) = frame.get_or_insert_with(|| (elapsed, prism.get_frame()));
                if elapsed.saturating_sub(*sampled) < Duration::from_millis(160) {
                    return false;
                }
                check(
                    *still == prism.get_frame(),
                    "reduced motion holds this frame",
                );
                shot(&out, &format!("{id}-desktop"));
                true
            }),
        ));
    }
    stages.push((
        "hide window with motion enabled",
        Box::new(|_, window, _| {
            live_checks::set_reduced_motion(false);
            window.global::<ChatLook>().set_window_shown(false);
            true
        }),
    ));
    let mut hidden = None;
    stages.push((
        "hidden window holds its frame",
        Box::new(move |_, window, elapsed| {
            let prism = window.global::<LiquidPrism>();
            let (sampled, held) = hidden.get_or_insert_with(|| (elapsed, prism.get_frame()));
            if elapsed.saturating_sub(*sampled) < Duration::from_millis(300) {
                return false;
            }
            check(
                !window.global::<ChatLook>().get_reduced_motion() && *held == prism.get_frame(),
                "hidden backdrop pauses",
            );
            window.global::<ChatLook>().set_window_shown(true);
            true
        }),
    ));
    let mut visible = None;
    stages.push((
        "visible window resumes",
        Box::new(move |_, window, elapsed| {
            let prism = window.global::<LiquidPrism>();
            let (sampled, start) = visible.get_or_insert_with(|| (elapsed, prism.get_frame()));
            if elapsed.saturating_sub(*sampled) < Duration::from_millis(300) {
                return false;
            }
            check(*start != prism.get_frame(), "visible backdrop advances");
            true
        }),
    ));
    stages.push((
        "return to flat",
        Box::new(|app, window, _| {
            app.engine
                .borrow_mut()
                .set_reading_theme("obsidian-frost-dark");
            crate::pump();
            let prism = window.global::<LiquidPrism>();
            check(
                !prism.get_enabled() && prism.get_frame() == Image::default(),
                "flat theme releases frame",
            );
            true
        }),
    ));
    run_stages(stages)
}
