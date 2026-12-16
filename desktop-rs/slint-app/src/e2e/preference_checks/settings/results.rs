//! Long action paths and shortcut descriptions share a search with their row
//! names. The spoken label alone can survive even when only “…” is painted.
use super::{AppWindow, Duration, Key, Model, Stage, check, headless, shot};
use crate::e2e::{
    app_now,
    chrome_layout_checks::descendant,
    gallery::{errorbar::label_bounds, options::text_size},
    row_overlap_checks::rect,
};
use beauty_compiler::geometry::Box2;
use i_slint_core::{item_tree::ItemRc, window::WindowInner};
use slint::ComponentHandle;

fn inspect(w: &AppWindow, labels: &[&str], inline: bool) {
    let tree = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let Some(list) = descendant(&tree, "settings-list") else {
        return check(false, "visible Settings results");
    };
    let (x, y, width, height) = rect(&list);
    let bounds = Box2(x, y, width, height);
    let scale = w.window().scale_factor();
    let painted = |label: &str| label_bounds(&list, label).map(|(x, y, w, h)| Box2(x, y, w, h));
    let mut last = None;
    for &label in labels {
        let Some(row) = w.get_setting_rows().iter().find(|r| r.label == label) else {
            check(false, &format!("missing {label} search fixture"));
            continue;
        };
        let title = painted(label);
        let detail = painted(&row.detail);
        let natural = text_size(&list, label);
        check(
            natural.zip(title).is_some_and(|((width, line), b)| {
                b.2 + 1. >= width && b.3 + 1. >= line && bounds.shows(Some(b), scale)
            }),
            &format!("{label} shows its full name {natural:?} in {title:?}"),
        );
        check(
            title.zip(detail).is_some_and(|(a, b)| {
                let side = a.right() + 4. <= b.0 && a.1 < b.bottom() && b.1 < a.bottom();
                let below = a.bottom() + 2. <= b.1;
                (side || (!inline && below))
                    && bounds.shows(Some(b), scale)
                    && last.is_none_or(|end: f32| end + 2. <= a.1.min(b.1))
            }),
            &format!(
                "{label} keeps its complete value {detail:?} clear of its title and neighbours in {bounds:?}, inline required {inline}"
            ),
        );
        last = title.zip(detail).map(|(a, b)| a.bottom().max(b.bottom()));
    }
}

fn query(w: &AppWindow, words: &str) {
    w.invoke_focus_settings_search();
    headless::press_with(&[Key::Control], "a");
    for letter in words.chars() {
        headless::press(letter.to_string());
    }
}

pub(super) fn stages(out: String) -> Vec<Stage> {
    let mut stages: Vec<Stage> = vec![(
        "search for the export path and navigation keys",
        Box::new(|app, w, _| {
            let theme = std::env::var("CLARP_CHECK_THEME").unwrap_or_else(|_| "hacker".into());
            app.engine.borrow_mut().set_reading_theme(&theme);
            crate::pump();
            w.window().set_size(slint::LogicalSize::new(760., 660.));
            query(w, "home");
            true
        }),
    )];
    for (name, width, scale) in [
        ("settings-results", 1280., 100),
        ("settings-wide", 760., 150),
        ("settings-large", 760., 100),
        ("settings-short", 760., 100),
    ] {
        let out = out.clone();
        stages.push((
            name,
            Box::new(move |_, w, elapsed| {
                if elapsed < Duration::from_millis(500) {
                    return false;
                }
                if name == "settings-short" {
                    inspect(w, &["Show / hide sidebar"], true);
                } else {
                    check(
                        w.get_settings_query() == "home",
                        "the Settings search kept its query",
                    );
                    inspect(
                        w,
                        &["Export settings", "Navigate settings"],
                        name == "settings-wide",
                    );
                }
                shot(&out, name);
                if name != "settings-short" {
                    w.window().set_size(slint::LogicalSize::new(width, 660.));
                    crate::look::set_pref(&app_now(), w, "chromesize", &scale.to_string());
                    if name == "settings-large" {
                        query(w, "show / hide sidebar");
                    }
                }
                true
            }),
        ));
    }
    stages
}
