//! Toggle the shortcut bar from Settings, then reopen the same settings file.
use super::*;
use slint::platform::Key;

pub fn run(out: String) {
    let restart = std::env::var("CLARP_CHECK_PASS").as_deref() == Ok("restart");
    run_stages(vec![
        ("chat with saved shortcut visibility", Box::new(move |app, window, _| {
            if !report().composer_focused || view().session != "rachel" {
                return false;
            }
            check(window.get_shortcuts_visible() == restart, "the shortcut bar follows the saved preference");
            check(app.engine.borrow().settings().path().is_some(), "the check uses a settings file");
            headless::press_with(&[Key::Control], ",");
            true
        })),
        ("search Settings for keyboard hints", Box::new(|_, window, _| {
            if window.get_surface() != "settings" || !window.get_settings_focused() {
                return false;
            }
            headless::press("/");
            headless::type_text("keyboard hints");
            true
        })),
        ("focus the matching row", Box::new(|_, window, _| {
            if window.get_settings_query() != "keyboard hints" {
                return false;
            }
            headless::press(Key::Return);
            true
        })),
        ("toggle the matching row with Space", Box::new(move |_, window, _| {
            if !window.get_settings_focused() {
                return false;
            }
            let row = window.get_setting_rows().row_data(window.get_setting_current() as usize);
            check(row.is_some_and(|r| r.id == "shortcut-bar" && r.kind == "toggle" && r.on == restart),
                "Settings exposes the shortcut bar and its current value");
            headless::press(" ");
            true
        })),
        ("confirm and dismiss Settings", Box::new(move |_, window, elapsed| {
            // Capture the switch after its thumb and track finish animating.
            if elapsed < Duration::from_millis(400) {
                return false;
            }
            let row = window.get_setting_rows().row_data(window.get_setting_current() as usize);
            check(window.get_shortcuts_visible() != restart && row.is_some_and(|r| {
                r.id == "shortcut-bar" && r.on == window.get_shortcuts_visible()
            }), "the switch and footer agree after Space");
            shot(&out, if restart { "settings-hints-off" } else { "settings-hints-on" });
            headless::press(Key::Escape);
            true
        })),
    ]);
}
