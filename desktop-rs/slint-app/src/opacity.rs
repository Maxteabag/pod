//! The window effect is independent of material opacity. The document
//! supplies a verified minimum. Keep the requested percentage so changing
//! themes never discards a preference or weakens the next theme's limit.
use std::cell::Cell;

use clarp_core::{prefs, reading_theme, settings::Settings, tr};
use slint::{ComponentHandle, winit_030::WinitWindowAccessor};

use crate::{App, AppWindow};

thread_local! {
    static CAPABLE: Cell<bool> = const { Cell::new(false) };
    static BLUR: Cell<Option<(slint::winit_030::winit::window::WindowId, bool)>> = const { Cell::new(None) };
}

pub(crate) fn init(headless: bool) {
    // The RGB software backend has no compositor alpha channel.
    let backend = std::env::var("SLINT_BACKEND")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let supported =
        !headless && !backend.contains("software") && !backend.split('-').any(|part| part == "sw");
    CAPABLE.set(supported);
}

fn has_overrides(settings: &Settings, theme: &str) -> bool {
    settings
        .get(prefs::COLOR_OVERRIDES_KEY)
        .and_then(|v| v.get(theme))
        .and_then(|v| v.as_object())
        .is_some_and(|colors| !colors.is_empty())
}

fn limit(settings: &Settings) -> u8 {
    let id = prefs::theme_of(settings);
    if !CAPABLE.get() || has_overrides(settings, &id) {
        return 100;
    }
    reading_theme::minimum_opacity(&id)
}

fn effective(settings: &Settings) -> u8 {
    let requested = prefs::number_of(settings, "windowopacity").round() as u8;
    requested.clamp(limit(settings), 100)
}

pub(crate) fn minimum(app: &App) -> f64 {
    limit(app.engine.borrow().settings()).into()
}

pub(crate) fn current(app: &App) -> f64 {
    effective(app.engine.borrow().settings()).into()
}

pub(crate) fn description(app: &App) -> String {
    let engine = app.engine.borrow();
    let settings = engine.settings();
    if !CAPABLE.get() {
        // i18n: Appearance, this renderer cannot make the window transparent
        return tr!("Window transparency needs a compositor and a compatible renderer.");
    }
    if has_overrides(settings, &prefs::theme_of(settings)) {
        // i18n: Appearance, personal color choices keep the window opaque
        return tr!("Reset custom colors to enable window transparency.");
    }
    // i18n: Appearance, the minimum safe window opacity for the active theme, {} is a number
    tr!(
        "This theme needs at least {}% opacity for readable text.",
        limit(settings)
    )
}

/// Separate windows use the default palette for their own chrome.
pub(crate) fn auxiliary(level: f32) -> f32 {
    let floor = reading_theme::minimum_opacity(reading_theme::default_theme_id());
    level.max(f32::from(floor) / 100.)
}

pub(crate) fn preview(settings: &Settings) -> f32 {
    auxiliary(f32::from(effective(settings)) / 100.)
}

pub(crate) fn auxiliary_blur(window: &slint::Window, enabled: bool) {
    if CAPABLE.get() {
        window.with_winit_window(|w| w.set_blur(enabled));
    }
}

pub(crate) fn apply(window: &AppWindow, settings: &Settings) {
    let look = window.global::<crate::Look>();
    let percent = effective(settings);
    let floor = i32::from(limit(settings));
    if look.get_opacity_floor() != floor {
        look.set_opacity_floor(floor);
    }
    if look.get_opacity_level() != i32::from(percent) {
        look.set_opacity_level(percent.into());
    }
    let level = f32::from(percent) / 100.;
    if window.get_window_opacity() != level {
        window.set_window_opacity(level);
        crate::playback::set_window_opacity(level);
        native(window);
    }
}

/// Winit can have no native window yet at startup. Focus is also delivered
/// after a hidden window's surface has been recreated. The compositor owns
/// blur, which is optional even when transparent pixels are supported.
pub(crate) fn native(window: &AppWindow) {
    if !CAPABLE.get() {
        return;
    }
    let enabled = window.get_window_opacity() < 1.;
    window.window().with_winit_window(|w| {
        let next = (w.id(), enabled);
        let previous = BLUR.replace(Some(next));
        if previous != Some(next)
            && (enabled || previous.is_some_and(|(id, on)| id == w.id() && on))
        {
            w.set_blur(enabled);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn changing_the_theme_clamps_the_effect_without_overwriting_the_request() {
        let mut settings = Settings::in_memory();
        let spec = prefs::find("windowopacity").unwrap();
        let capable = CAPABLE.replace(true);
        assert_eq!(effective(&settings), 100);
        settings.set("appearance/windowOpacity", 70);
        for theme in reading_theme::themes() {
            let id = theme["id"].as_str().unwrap();
            settings.set(prefs::THEME_KEY, id);
            let floor = reading_theme::minimum_opacity(id);
            assert_eq!(effective(&settings), floor);
            assert_eq!(prefs::number_of(&settings, "windowopacity"), 70.);
            assert!(floor < 100, "no transparency available on {id}");
        }
        settings.set(prefs::THEME_KEY, "studio-dark");
        settings.set(
            prefs::COLOR_OVERRIDES_KEY,
            json!({"studio-dark":{"raised":"#00ffffff"}}),
        );
        assert_eq!(effective(&settings), 100);
        settings.set(prefs::COLOR_OVERRIDES_KEY, json!({}));
        assert!(effective(&settings) < 100);
        CAPABLE.set(false);
        assert_eq!(effective(&settings), 100);
        CAPABLE.set(capable);
        prefs::reset(&mut settings, spec, "studio-dark");
        assert_eq!(effective(&settings), 100);
        assert!(prefs::validate(spec, &json!(101)).is_err());
    }
}
