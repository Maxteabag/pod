//! Drive the pickers, edit and apply a custom theme, replace it in the
//! same slot and check the replacement again in a fresh process.
mod timestamps;

use super::{Stage, check, rect, run_stages, shot};
use crate::{App, AppWindow, ChatLook, Design, Look, Palette, Studio, headless};
use clarp_core::json::Object;
use clarp_core::prefs::THEME_KEY;
use clarp_core::reading_theme::{self, CUSTOM_ID, CUSTOM_KEY};
use i_slint_backend_testing::{ElementHandle, ElementQuery};
use serde_json::Value;
use slint::{ComponentHandle, Model, platform::Key};
use std::time::Duration;

const PRESET: &str = "cyber-terminal";

// Use the compiled catalog as the source of expected values, independent of
// the custom slot. All three designs have different accents and streams.
fn draft(base: &str, name: &str) -> Object {
    let mut spec = reading_theme::theme(base).clone();
    spec.insert("id".into(), CUSTOM_ID.into());
    spec.insert("label".into(), name.into());
    spec
}

fn fern() -> Object {
    draft("nordic-paper", "Fern")
}

fn juniper() -> Object {
    draft("arctic-glass", "Juniper")
}

fn unreadable() -> Object {
    let mut spec = fern();
    spec.insert("text".into(), spec["window"].clone());
    spec
}

fn color(spec: &Object, key: &str) -> slint::Color {
    spec[key]
        .as_str()
        .and_then(crate::view::color)
        .expect("compiled theme color")
}

fn check_live(w: &AppWindow, spec: &Object, when: &str) {
    let palette = w.global::<Palette>();
    let design = w.global::<Design>();
    let grammar = &spec["grammar"];
    check(
        palette.get_accent() == color(spec, "accent")
            && palette.get_window() == color(spec, "window")
            && palette.get_text() == color(spec, "text"),
        &format!(
            "{when} shows the {} palette with accent {}",
            spec["label"], spec["accent"]
        ),
    );
    check(
        design.get_stream() == grammar["stream"].as_str().unwrap()
            && design.get_material() == grammar["material"].as_str().unwrap()
            && design.get_rhythm() == grammar["rhythm"].as_str().unwrap()
            && design.get_chrome() == grammar["chrome"].as_str().unwrap(),
        &format!(
            "{when} uses the {} grammar with stream {}",
            spec["label"], grammar["stream"]
        ),
    );
}

fn check_saved(app: &App, w: &AppWindow, expected: &Object, when: &str) {
    // This check starts with a fresh settings file. Until the first Apply
    // the selected preset must be intact and there must be no custom slot.
    let id = expected["id"].as_str().unwrap();
    let matches = |settings: &Object| {
        settings.get(THEME_KEY).and_then(Value::as_str) == Some(id)
            && match settings.get(CUSTOM_KEY) {
                Some(value) => id == CUSTOM_ID && value.as_object() == Some(expected),
                None => id != CUSTOM_ID,
            }
    };
    let engine = app.engine.borrow();
    check(
        engine.reading_theme() == id
            && matches(engine.settings().values())
            && reading_theme::effective(id).as_ref() == expected
            && (id == CUSTOM_ID || reading_theme::effective(CUSTOM_ID)["id"] != CUSTOM_ID),
        &format!("{when} selects the complete {} document", expected["label"]),
    );
    let file = engine
        .settings()
        .path()
        .and_then(|path| std::fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice::<Object>(&bytes).ok());
    check(
        file.as_ref().is_some_and(matches),
        &format!("{when} has the expected selection and Studio slot on disk"),
    );
    if w.get_surface() == "settings" {
        let label = reading_theme::local(expected["label"].as_str().unwrap());
        check(
            w.get_setting_rows().iter().any(|row| {
                row.id == "reading-theme"
                    && row.detail == label.as_str()
                    && row.sample.present
                    && row.sample.accent == color(expected, "accent")
            }),
            &format!("{when} shows {label} and its swatch in Settings"),
        );
    }
    check_live(w, expected, when);
}

fn element(w: &AppWindow, id: &'static str) -> Option<ElementHandle> {
    ElementQuery::from_root(w)
        .match_predicate(move |e| {
            e.accessible_id().is_some_and(|a| a == id)
                && e.size().width > 0.0
                && e.size().height > 0.0
        })
        .find_first()
}

fn click(element: &ElementHandle) {
    let (x, y, width, height) = rect(element);
    headless::click(x + width / 2.0, y + height / 2.0);
}

fn paste(w: &AppWindow, spec: &Object) {
    let Some(editor) = element(w, "studio-source") else {
        check(false, "the Studio editor is drawn");
        return;
    };
    click(&editor);
    headless::press_with(&[Key::Control], "a");
    check(
        crate::platform::keyboard::focused_selected_text(w.window()).as_deref()
            == Some(w.global::<Studio>().get_source().as_str()),
        "Ctrl+A selects the Studio document in the focused editor",
    );

    let Some(path) = std::env::var_os("CLARP_TEST_CLIPBOARD") else {
        check(false, "the check has a private clipboard");
        return;
    };
    let source = serde_json::to_string_pretty(spec).unwrap();
    if let Err(error) = std::fs::write(path, &source) {
        check(false, &format!("write test clipboard ({error})"));
        return;
    }
    headless::press_with(&[Key::Control], "v");
}

/// Clipboard delivery and theme validation can both finish after a UI tick.
/// Never accept the previous draft's success or failure for the next edit.
fn evaluated(w: &AppWindow, expected: &str) -> bool {
    let studio = w.global::<Studio>();
    studio.get_source() == expected && !studio.get_pending()
}

fn check_source(w: &AppWindow, spec: &Object) {
    let expected = serde_json::to_string_pretty(spec).unwrap();
    check(
        element(w, "studio-source")
            .and_then(|e| e.accessible_value())
            .is_some_and(|text| text == expected.as_str())
            && w.global::<Studio>().get_source() == expected.as_str(),
        "the editor and Studio both contain the exact input",
    );
}

fn feedback_shows(w: &AppWindow, needle: &str) -> bool {
    element(w, "studio-feedback")
        .and_then(|e| e.accessible_label())
        .is_some_and(|text| text.contains(needle))
}

fn check_preview(w: &AppWindow, spec: &Object) {
    check_source(w, spec);
    let studio = w.global::<Studio>();
    check(
        studio.get_valid()
            && element(w, "studio-feedback").is_none()
            && studio.get_name() == spec["label"].as_str().unwrap()
            && studio.get_sample().accent == color(spec, "accent"),
        &format!(
            "{} has a preview with its own accent and nothing to correct",
            spec["label"]
        ),
    );
}

fn click_apply(w: &AppWindow, enabled: bool) {
    let Some(button) = element(w, "studio-apply") else {
        check(false, "the Apply button is drawn");
        return;
    };
    check(
        button.accessible_enabled() == Some(enabled),
        &format!("Apply enabled = {enabled}"),
    );
    click(&button);
}

// Re-read the cursor after each key. Results may be re-ranked while typing,
// and Settings skips section headings when moving between rows.
fn activate_row(current: i32, target: Option<usize>) -> bool {
    let Some(target) = target else { return false };
    let target = target as i32;
    if current == target {
        headless::press(Key::Return);
        return true;
    }
    headless::press(if current < target {
        Key::DownArrow
    } else {
        Key::UpArrow
    });
    false
}

fn activate_setting(w: &AppWindow, id: &str) -> bool {
    if w.get_surface() != "settings" || !w.get_settings_focused() || w.get_switcher_open() {
        return false;
    }
    let target = w.get_setting_rows().iter().position(|row| row.id == id);
    activate_row(w.get_setting_current(), target)
}

pub(super) fn start(out: String) {
    if std::env::var("CLARP_CHECK_PASS").as_deref() == Ok("restart") {
        return run_stages(vec![(
            "restored",
            Box::new(move |app, w, elapsed| {
                if elapsed < Duration::from_millis(500) || headless::frames_drawn() == 0 {
                    return false;
                }
                check_saved(app, w, &juniper(), "Restart");
                shot(&out, "theme-restored");
                true
            }),
        )]);
    }
    let picker = out.clone();
    let invalid = out.clone();
    let studio_out = out.clone();
    let preview_out = out.clone();
    let mut history = vec![timestamps::seed(), timestamps::scroll_up()];
    history.extend(timestamps::round_trip(out.clone()));
    let stages: Vec<Stage> = vec![
        (
            "open",
            Box::new(|app, _, _| {
                // A live transport can precede the first conversation layout.
                // Send Ctrl+K only once the composer owns the keyboard.
                if !app.engine.borrow().conversation("rachel").is_some_and(|c| !c.rows().is_empty())
                    || !super::report().composer_focused
                {
                    return false;
                }
                headless::press_with(&[Key::Control], "k");
                true
            }),
        ),
        (
            "query",
            Box::new(|_, w, _| {
                if !w.get_switcher_open() {
                    return false;
                }
                headless::type_text("reading theme");
                true
            }),
        ),
        (
            "open picker",
            Box::new(|_, w, _| {
                if w.get_switcher_query() != "reading theme" {
                    return false;
                }
                let target = w
                    .get_switcher_rows()
                    .iter()
                    .position(|row| row.setting && row.sample.present);
                activate_row(w.get_switcher_current(), target)
            }),
        ),
        (
            "all entries",
            Box::new(move |_, w, elapsed| {
                if !w.get_switcher_open() || elapsed < Duration::from_millis(550) {
                    return false;
                }
                let rows = w.get_switcher_rows();
                check(
                    rows.row_count() == reading_theme::available().count(),
                    "all presets are available",
                );
                check(
                    rows.iter().zip(reading_theme::available()).all(|(row, theme)| {
                        row.sample.present
                            && !row.sample.tagline.is_empty()
                            && row.sample.paper == color(&theme, "window")
                            && row.sample.accent == color(&theme, "accent")
                    }),
                    "each preset has its own swatch and tagline in catalog order",
                );
                check(
                    rows.row_data(w.get_switcher_current() as usize)
                        .is_some_and(|r| !r.value.is_empty()),
                    "Ctrl+K opens on the current preset",
                );
                shot(&picker, "theme-picker");
                headless::type_text("cyber terminal");
                true
            }),
        ),
        (
            "select",
            Box::new(|_, w, _| {
                if w.get_switcher_query() != "cyber terminal"
                    || w.get_switcher_rows().row_count() != 1
                {
                    return false;
                }
                headless::press(Key::Return);
                true
            }),
        ),
        (
            "live",
            Box::new(|app, w, elapsed| {
                if w.get_switcher_open() || elapsed < Duration::from_millis(500) {
                    return false;
                }
                check(
                    app.engine.borrow().reading_theme() == PRESET,
                    "Ctrl+K changes the theme live",
                );
                let preset = reading_theme::theme(PRESET);
                check_live(w, preset, "Ctrl+K");
                let first = fern();
                let second = juniper();
                let [a, b, c] = [preset, &first, &second].map(|spec| color(spec, "accent"));
                check(
                    a != b
                        && b != c
                        && a != c
                        && preset["grammar"]["stream"] == "log"
                        && first["grammar"]["stream"] == "editorial"
                        && second["grammar"]["stream"] == "bubble",
                    "the preset and both Studio documents have distinct accents and streams",
                );
                let motion = w.global::<ChatLook>();
                motion.set_reduced_motion(true);
                check(
                    w.global::<Design>().get_duration() == 0
                        && w.global::<Look>().get_t_fast() == 0,
                    "reduce motion collapses both durations",
                );
                motion.set_reduced_motion(false);
                headless::press_with(&[Key::Control], ",");
                true
            }),
        ),
        (
            "search Settings",
            Box::new(|_, w, _| {
                if w.get_surface() != "settings" || !w.get_settings_focused() {
                    return false;
                }
                headless::press("/");
                true
            }),
        ),
        (
            "find both theme controls",
            Box::new(|_, w, _| {
                if !w.get_settings_search_focused() {
                    return false;
                }
                headless::type_text("theme");
                headless::press(Key::Return);
                true
            }),
        ),
        (
            "settings picker",
            Box::new(|_, w, _| {
                w.get_settings_query() == "theme" && activate_setting(w, "reading-theme")
            }),
        ),
        (
            "current",
            Box::new(|_, w, elapsed| {
                if !w.get_switcher_open() || elapsed < Duration::from_millis(500) {
                    return false;
                }
                let current = w
                    .get_switcher_rows()
                    .row_data(w.get_switcher_current() as usize);
                check(
                    current.is_some_and(|r| {
                        r.sample.present
                            && !r.value.is_empty()
                            && r.label.contains("Cyber Terminal")
                    }),
                    "Settings opens on the current theme",
                );
                headless::press(Key::Escape);
                true
            }),
        ),
        (
            "back to Settings",
            Box::new(|_, w, _| {
                if w.get_switcher_open() || !w.get_settings_focused() {
                    return false;
                }
                check(
                    w.get_surface() == "settings"
                        && w.get_setting_rows()
                            .row_data(w.get_setting_current() as usize)
                            .is_some_and(|r| r.id == "reading-theme"),
                    "Escape returns to the Theme row in Settings",
                );
                true
            }),
        ),
        (
            "studio",
            Box::new(|_, w, _| activate_setting(w, "theme-studio")),
        ),
        (
            "draft",
            Box::new(move |_, w, elapsed| {
                if w.get_overlay() != "theme-studio" || elapsed < Duration::from_millis(550) {
                    return false;
                }
                let studio = w.global::<Studio>();
                check(
                    studio.get_valid()
                        && element(w, "studio-feedback").is_none()
                        && studio.get_sample().accent
                            == color(reading_theme::theme(PRESET), "accent"),
                    "a valid draft has nothing to correct",
                );
                shot(&studio_out, "theme-studio");
                paste(w, &unreadable());
                true
            }),
        ),
        (
            "rejected",
            Box::new(move |_, w, elapsed| {
                if elapsed < Duration::from_millis(500)
                    || !evaluated(w, &serde_json::to_string_pretty(&unreadable()).unwrap())
                {
                    return false;
                }
                check_source(w, &unreadable());
                let studio = w.global::<Studio>();
                check(
                    !studio.get_valid() && feedback_shows(w, "too hard to read") && !feedback_shows(w, ":1"),
                    "hard to read text is said in plain words",
                );
                shot(&invalid, "theme-rejected");
                click_apply(w, false);
                true
            }),
        ),
        (
            "correct contrast",
            Box::new(|app, w, _| {
                check(
                    w.get_overlay() == "theme-studio",
                    "clicking disabled Apply keeps the draft open",
                );
                check_source(w, &unreadable());
                check_saved(app, w, reading_theme::theme(PRESET), "Rejected draft");
                paste(w, &fern());
                true
            }),
        ),
        (
            "edit JSON",
            Box::new(|_, w, _| {
                if !evaluated(w, &serde_json::to_string_pretty(&fern()).unwrap()) {
                    return false;
                }
                check_preview(w, &fern());
                headless::press(Key::Backspace);
                true
            }),
        ),
        (
            "repair JSON",
            Box::new(|_, w, _| {
                let studio = w.global::<Studio>();
                let json = serde_json::to_string_pretty(&fern()).unwrap();
                if !evaluated(w, json.strip_suffix('}').unwrap()) {
                    return false;
                }
                check(
                    !studio.get_valid() && feedback_shows(w, "Check line"),
                    "deleting the closing brace invalidates the preview",
                );
                headless::press("}");
                true
            }),
        ),
        (
            "apply corrected document",
            Box::new(|app, w, _| {
                if !evaluated(w, &serde_json::to_string_pretty(&fern()).unwrap()) {
                    return false;
                }
                check_preview(w, &fern());
                check_saved(app, w, reading_theme::theme(PRESET), "Before Apply");
                click_apply(w, true);
                true
            }),
        ),
        (
            "first save",
            Box::new(|app, w, _| {
                if !w.get_overlay().is_empty() {
                    return false;
                }
                check_saved(app, w, &fern(), "First Apply");
                true
            }),
        ),
        (
            "reopen Studio",
            Box::new(|_, w, _| activate_setting(w, "theme-studio")),
        ),
        (
            "replace custom theme",
            Box::new(|_, w, elapsed| {
                if w.get_overlay() != "theme-studio" || elapsed < Duration::from_millis(500) {
                    return false;
                }
                check_preview(w, &fern());
                paste(w, &juniper());
                true
            }),
        ),
        (
            "apply replacement",
            Box::new(move |app, w, elapsed| {
                if elapsed < Duration::from_millis(500)
                    || !evaluated(w, &serde_json::to_string_pretty(&juniper()).unwrap())
                {
                    return false;
                }
                check_preview(w, &juniper());
                check_saved(app, w, &fern(), "Before replacement");
                shot(&preview_out, "theme-replacement-preview");
                click_apply(w, true);
                true
            }),
        ),
        (
            "saved",
            Box::new(move |app, w, elapsed| {
                if !w.get_overlay().is_empty() || elapsed < Duration::from_millis(500) {
                    return false;
                }
                check_saved(app, w, &juniper(), "Replacement Apply");
                shot(&out, "theme-applied");
                true
            }),
        ),
    ];
    history.extend(stages);
    run_stages(history);
}
