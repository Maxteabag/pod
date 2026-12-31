//! One picker selection and two real directory swaps in the same running app.
use super::{Stage, check, control, run_stages, shot};
use crate::{Palette, WidgetPalette, headless};
use clarp_core::chat_key::Session;
use clarp_core::reading_theme::{self, OMARCHY_ID};
use serde_json::json;
use slint::{ComponentHandle, Model, platform::Key};
use std::{fs, path::PathBuf, time::Duration};

pub(super) fn run(out: String) {
    let current =
        PathBuf::from(std::env::var_os("CLARP_TEST_OMARCHY").expect("run through check.sh"));
    assert_eq!(
        current,
        clarp_core::dirs::state_home()
            .unwrap()
            .join("omarchy/current")
    );
    let picker = out.clone();
    let mut stages: Vec<Stage> = vec![
        (
            "seed",
            Box::new(|app, _, _| {
                if app.engine.borrow().connection_state() != "live"
                    || !app
                        .engine
                        .borrow()
                        .conversation("rachel")
                        .is_some_and(|c| !c.loading() && !c.rows().is_empty())
                {
                    return false;
                }
                let turns = json!({"session":"rachel", "turns":[
                    {"id":"question","role":"user","text":"How do we keep the reading pane comfortable when the light changes?"},
                    {"id":"answer","role":"assistant","text":"## Reading in changing light\n\nKeep the page, sidebar and composer close in tone. A little extra contrast helps the active conversation stand out.\n\n- Use a quieter color for timestamps.\n- Keep [links](https://example.com/) easy to find in a long reply.\n- Check code against the inset panel.\n\n```rust\nfn readable(ratio: f32) -> bool {\n    ratio >= 7.0\n}\n```\n\nThe same checks apply to the light palette."}
                ]});
                check(control("/__control/turns", &turns).is_ok(), "loaded sample");
                app.engine.borrow_mut().select(&Session::new("rachel"));
                crate::pump();
                true
            }),
        ),
        (
            "picker",
            Box::new(|app, window, _| {
                if !app.engine.borrow().conversation("rachel").is_some_and(|c| {
                    c.rows()
                        .last()
                        .is_some_and(|row| row.id.as_str() == "answer")
                }) {
                    return false;
                }
                crate::commands::open_picker(app, window, "reading-theme");
                true
            }),
        ),
        (
            "search",
            Box::new(|_, window, _| {
                if !window.get_switcher_open() {
                    return false;
                }
                headless::type_text("omarchy");
                true
            }),
        ),
        (
            "select",
            Box::new(move |_, window, elapsed| {
                if elapsed < Duration::from_millis(500) || window.get_switcher_query() != "omarchy"
                {
                    return false;
                }
                let rows = window.get_switcher_rows();
                check(
                    rows.row_count() == 1
                        && rows.row_data(0).is_some_and(|r| {
                            r.label.contains("Omarchy")
                                && r.sample.tagline.contains("Tokyo Night")
                                && r.sample.present
                        }),
                    "one Omarchy choice with the current theme and preview",
                );
                shot(&picker, "omarchy-picker");
                headless::press(Key::Return);
                true
            }),
        ),
    ];
    for (slug, name, light, next) in [
        (
            "tokyo-night",
            "Tokyo Night",
            false,
            Some("catppuccin-latte"),
        ),
        (
            "catppuccin-latte",
            "Catppuccin Latte",
            true,
            Some("gruvbox"),
        ),
        ("gruvbox", "Gruvbox", false, None),
    ] {
        let current = current.clone();
        let out = out.clone();
        let mut ready = None;
        stages.push((
            slug,
            Box::new(move |app, window, elapsed| {
                let spec = reading_theme::effective(OMARCHY_ID);
                if window.get_switcher_open()
                    || app.engine.borrow().reading_theme() != OMARCHY_ID
                    || spec["detail"] != name
                    || spec["light"] != light
                {
                    return false;
                }
                let start = *ready.get_or_insert(elapsed);
                if elapsed - start < Duration::from_millis(600) {
                    return false;
                }
                let palette = window.global::<Palette>();
                let color = |key: &str| crate::view::color(spec[key].as_str().unwrap()).unwrap();
                let scheme = if light {
                    slint::language::ColorScheme::Light
                } else {
                    slint::language::ColorScheme::Dark
                };
                check(
                    palette.get_light() == light
                        && window.global::<WidgetPalette>().get_color_scheme() == scheme
                        && palette.get_window() == color("window")
                        && palette.get_text() == color("text")
                        && palette.get_accent() == color("accent")
                        && palette.get_sunken() == color("sunken")
                        && palette.get_bubble() == color("bubble"),
                    &format!("{name} live palette and widget scheme"),
                );
                shot(&out, slug);
                if let Some(next) = next {
                    fs::rename(current.join("theme"), current.join(slug)).unwrap();
                    fs::rename(current.join(next), current.join("theme")).unwrap();
                    fs::write(current.join("theme.name"), next).unwrap();
                }
                true
            }),
        ));
    }
    run_stages(stages);
}
