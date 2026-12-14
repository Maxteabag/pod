//! User-selected whole-window opacity is separate from verified theme materials.
use std::cell::Cell;

use clarp_core::{prefs, settings::Settings, tr};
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

fn limit() -> u8 {
    if CAPABLE.get() { 40 } else { 100 }
}

fn effective(settings: &Settings) -> u8 {
    let requested = prefs::number_of(settings, "windowopacity").round() as u8;
    requested.clamp(limit(), 100)
}

pub(crate) fn minimum(_: &App) -> f64 {
    limit().into()
}

pub(crate) fn current(app: &App) -> f64 {
    effective(app.engine.borrow().settings()).into()
}

pub(crate) fn description(_: &App) -> String {
    if !CAPABLE.get() {
        // i18n: Appearance, this renderer cannot make the window transparent
        return tr!("Window transparency needs a compositor and a compatible renderer.");
    }
    // i18n: Appearance, effect of window opacity
    tr!("Let the desktop show through. Lower opacity can reduce readability.")
}

pub(crate) fn auxiliary(level: f32) -> f32 {
    level.clamp(0.4, 1.)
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
    let floor = i32::from(limit());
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
    fn opacity_is_independent_of_theme_and_custom_colors() {
        let mut settings = Settings::in_memory();
        let spec = prefs::find("windowopacity").unwrap();
        let capable = CAPABLE.replace(true);
        assert_eq!(effective(&settings), 95);
        settings.set("appearance/windowOpacity", 40);
        for theme in clarp_core::reading_theme::themes() {
            let id = theme["id"].as_str().unwrap();
            settings.set(prefs::THEME_KEY, id);
            settings.set(prefs::COLOR_OVERRIDES_KEY, json!({(id):{"raised":"#00ffffff"}}));
            assert_eq!(effective(&settings), 40);
            assert_eq!(preview(&settings), 0.4);
        }
        CAPABLE.set(false);
        assert_eq!(effective(&settings), 100);
        CAPABLE.set(true);
        prefs::reset(&mut settings, spec, "obsidian-frost-dark");
        assert_eq!(effective(&settings), 95);
        CAPABLE.set(capable);
        assert!(prefs::validate(spec, &json!(39)).is_err());
        assert!(prefs::validate(spec, &json!(101)).is_err());
    }
}
