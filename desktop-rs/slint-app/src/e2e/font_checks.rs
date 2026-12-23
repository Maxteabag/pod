//! `--check fonts --out DIR` checks per-theme reading fonts. Tactile prose
//! and the editor follow a proportional override even when Code font changes.
//! On Hacker, preview a font and size from the keyboard, cancel, then choose
//! both. Paper keeps its own font. Terminal falls back from a missing family
//! and reports it in Settings. Reset Terminal alone, restart with the same
//! settings and verify that Ctrl+R in the picker restores Hacker's default.
//! The first pass also edits and sends at the smallest Tactile reading width.

mod editor;

use std::time::Duration;

use clarp_core::reading_theme::{self, FontOverride};
use i_slint_core::{
    accessibility::AccessibleStringProperty, item_tree::ItemRc, items::TextInput,
    window::WindowInner,
};
use slint::platform::Key;
use slint::{ComponentHandle, Model};

use super::{Stage, app_now, check, report, run_stages, shot};
use crate::headless;

const TACTILE: &str = "teenage-tactile";
const DRAFT: &str = "Check this paragraph";

fn family(window: &crate::AppWindow) -> String {
    window.global::<crate::Palette>().get_body_family().to_string()
}

fn theme_family(theme: &str) -> String {
    crate::view::resolved_font(&reading_theme::effective(theme), None).family
}

// Plain prose and the editor draw TextInputs. Find each under its own
// accessible container so a matching preview, sidebar label or off-screen
// measurement cannot stand in for the actual text.
fn input_family(item: &ItemRc, container: Option<&str>, words: &str) -> Option<String> {
    if !item.is_visible() {
        return None;
    }
    let container = container.filter(|id| {
        item.accessible_string_property(AccessibleStringProperty::Id).as_deref() != Some(*id)
    });
    if container.is_none()
        && let Some(input) = item.downcast::<TextInput>()
        && input.as_pin_ref().text().trim() == words
        && item.geometry().size.width > 0.
        && item.geometry().size.height > 0.
    {
        return Some(input.as_pin_ref().font_family().to_string());
    }
    let mut child = item.first_child();
    while let Some(current) = child {
        if let Some(found) = input_family(&current, container, words) {
            return Some(found);
        }
        child = current.next_sibling();
    }
    None
}

fn check_reading(window: &crate::AppWindow, expected: &str, draft: bool) {
    let root = ItemRc::new_root(WindowInner::from_pub(window.window()).component());
    let inputs = [("row:r1", "Hello"), ("row:r2", "Hi, how can I help?")];
    for (id, words) in inputs.into_iter().chain(draft.then_some(("composer-editor", DRAFT))) {
        let actual = input_family(&root, Some(id), words);
        check(actual.as_deref() == Some(expected),
            &format!("{id} draws {words:?} with {expected}, observed {actual:?}"));
    }
}

// A family property alone cannot distinguish a real face from a fallback.
// Query the window's actual text shaper and compare the selected font bytes.
fn check_paper_faces(window: &crate::AppWindow) {
    use i_slint_core::graphics::FontRequest;

    let context = WindowInner::from_pub(window.window()).context();
    let mut fonts = context.font_context().borrow_mut();
    let inner = &mut fonts.inner;
    let faces: [(i32, &[u8]); 4] = [
        (400, include_bytes!("../../../assets/fonts/PaperMono-Regular.ttf")),
        (500, include_bytes!("../../../assets/fonts/PaperMono-Medium.ttf")),
        (600, include_bytes!("../../../assets/fonts/PaperMono-SemiBold.ttf")),
        (700, include_bytes!("../../../assets/fonts/PaperMono-Bold.ttf")),
    ];
    for (weight, bytes) in faces {
        let request = FontRequest {
            family: Some(window.global::<crate::Palette>().get_body_family()),
            weight: Some(weight),
            ..Default::default()
        };
        let face = request.query_fontique(&mut inner.collection, &mut inner.source_cache);
        check(face.is_some_and(|face| face.blob.as_ref() == bytes),
            &format!("Slint selects the bundled Paper Mono face at {weight}"));
    }
}

fn size(window: &crate::AppWindow) -> f32 {
    window.global::<crate::Palette>().get_body_size()
}

fn bar(window: &crate::AppWindow) -> Vec<String> {
    window.get_hints().iter().map(|h| format!("{} {}", h.keys, h.label).trim().to_owned()).collect()
}

fn font_detail(window: &crate::AppWindow) -> String {
    window.get_setting_rows().iter().find(|r| r.id == "font").map(|r| r.detail.to_string()).unwrap_or_default()
}

// Move to the registered Chat font action by keyboard so its detail is in
// view in the missing-family capture as well as on the restart pass.
fn focus_font() -> Stage {
    ("focus Chat font", Box::new(|_, window, _| {
        if window.get_surface() != "settings" || !window.get_settings_focused() {
            return false;
        }
        let rows = window.get_setting_rows();
        let Some(target) = rows.iter().position(|r| r.id == "font") else { return false };
        let current = window.get_setting_current();
        if current == target as i32 {
            check(rows.row_data(target).is_some_and(|r| r.kind == "action" && !r.label.is_empty()),
                "the Chat font action is selected");
            return true;
        }
        headless::press(if current < target as i32 { Key::DownArrow } else { Key::UpArrow });
        false
    }))
}

fn saved(theme: &str) -> Option<FontOverride> {
    app_now().engine.borrow().font_override(theme)
}

/// Let the previous overlay give the keyboard back before reopening the
/// switcher. Keep key activation, query input and Return on separate turns.
fn command(words: &'static str, label: &'static str) -> Stage {
    let mut opened = None;
    let mut typed = false;
    (words, Box::new(move |_, w, elapsed| {
        let Some(start) = opened else {
            if elapsed < Duration::from_millis(300) || !w.get_overlay().is_empty() {
                return false;
            }
            headless::press_with(&[Key::Control], "k");
            opened = Some(elapsed);
            return false;
        };
        if !typed && w.get_switcher_open() && elapsed - start >= Duration::from_millis(250) {
            headless::type_text(words);
            typed = true;
            return false;
        }
        let first = w.get_switcher_rows().row_data(0).map(|r| r.label);
        if !typed || w.get_switcher_query() != words || first.as_deref() != Some(label) {
            if elapsed > Duration::from_secs(8) {
                check(false, &format!("{label} open={} query={:?} first={first:?} mode={} overlay={}",
                    w.get_switcher_open(), w.get_switcher_query(), crate::e2e::key_scope(w), w.get_overlay()));
                return true;
            }
            return false;
        }
        headless::press(Key::Return);
        true
    }))
}

pub fn fonts_check(out: String) {
    if std::env::var("CLARP_CHECK_PASS").as_deref() == Ok("restart") {
        return fonts_restart_check(out);
    }
    let tactile = out.clone();
    let (out1, out2, out3, out4) = (out.clone(), out.clone(), out.clone(), out.clone());
    let mut stages: Vec<Stage> = vec![
        ("ready", Box::new(|app, _, _| {
            let open = app.engine.borrow().conversation("rachel").is_some_and(|c| c.rows().len() == 2);
            if !open || !report().composer_focused {
                return false;
            }
            app.engine.borrow_mut().set_reading_theme(TACTILE);
            app.set_draft_at(&app.active_id(), DRAFT, DRAFT.len());
            crate::pump();
            true
        })),
        // The installed families load off the UI thread.
        ("tactile default", Box::new(|app, window, elapsed| {
            if elapsed < Duration::from_millis(1500) {
                return false;
            }
            let expected = theme_family(TACTILE);
            check(window.global::<crate::Design>().get_tactile() && saved(TACTILE).is_none()
                && family(window) == expected && expected != "Figtree", "Tactile starts with its own reading family");
            check_reading(window, &expected, true);
            app.engine.borrow_mut().set_font_override(TACTILE, Some(FontOverride { family: "Figtree".into(), size: None }));
            crate::pump();
            true
        })),
        ("tactile reading override", Box::new(move |_, window, elapsed| {
            if elapsed < Duration::from_millis(300) {
                return false;
            }
            check(saved(TACTILE).is_some_and(|f| f.family == "Figtree") && family(window) == "Figtree",
                "Tactile keeps the explicit proportional reading choice");
            check(window.global::<crate::Palette>().get_code_family() == "IBM Plex Mono",
                "the proportional choice leaves code in IBM Plex Mono");
            check_reading(window, "Figtree", true);
            shot(&tactile, "fonts-tactile-override");
            crate::look::set_pref(&app_now(), window, "codefont", "Paper Mono");
            true
        })),
        ("independent code font", Box::new(|app, window, elapsed| {
            if elapsed < Duration::from_millis(300) {
                return false;
            }
            check(window.global::<crate::Palette>().get_code_family() == "Paper Mono"
                && family(window) == "Figtree", "changing Code font leaves the reading choice alone");
            check_reading(window, "Figtree", true);
            crate::look::reset_pref(&app_now(), window, "codefont");
            app.set_draft_at(&app.active_id(), "", 0);
            app.engine.borrow_mut().set_font_override(TACTILE, None);
            app.engine.borrow_mut().set_reading_theme("hacker");
            crate::pump();
            true
        })),
        ("hacker", Box::new(|_, window, elapsed| {
            if elapsed < Duration::from_millis(300) || !report().composer_focused {
                return false;
            }
            let expected = theme_family("hacker");
            check(family(window) == expected && size(window) == 15.0 && saved("hacker").is_none(),
                &format!("Hacker opens with its resolved reading font {expected}"));
            check_reading(window, &expected, false);
            true
        })),
        command("choose font", "Choose font…"),
        ("open", Box::new(move |_, window, elapsed| {
            if window.get_overlay() != "fonts" || elapsed < Duration::from_millis(300) {
                return false;
            }
            check(crate::e2e::key_scope(window) == "fonts", &format!("Ctrl+K Choose font… opens the picker with the keyboard in it: {}", crate::e2e::key_scope(window)));
            let hints = bar(window);
            for hint in ["Up/Down Move", "Enter Choose", "Ctrl+M Monospace only", "Ctrl+Up/Down Size", "Ctrl+R Theme default", "Esc Cancel"] {
                check(hints.iter().any(|h| h == hint), &format!("the bar shows {hint}: {hints:?}"));
            }
            check(report().at_end, "the chat is at its latest message");
            shot(&out1, "fonts-01-open");
            headless::press_with(&[Key::Control], "m");
            headless::type_text("paper");
            true
        })),
        ("preview", Box::new(move |_, window, elapsed| {
            if family(window) != "Paper Mono" || elapsed < Duration::from_millis(600) {
                return false;
            }
            let picker = window.global::<crate::FontBridge>();
            let fonts = picker.get_fonts();
            check(picker.get_monospace_only()
                && fonts.iter().all(|f| f.monospace && f.name.to_lowercase().contains("paper"))
                && fonts.row_data(picker.get_current() as usize).is_some_and(|f| f.name == "Paper Mono"),
                "the monospace filter and search select Paper Mono");
            check_reading(window, "Paper Mono", false);
            check_paper_faces(window);
            check(report().at_end, "the chat stays at its latest message as it changes");
            check(saved("hacker").is_none(), "nothing is saved while previewing");
            shot(&out2, "fonts-02-preview");
            check(window.global::<crate::Palette>().get_code_family() == "Paper Mono",
                "the bundled monospace preview also selects Paper Mono for code");
            headless::press_with(&[Key::Control], Key::UpArrow);
            true
        })),
        ("cancel preview", Box::new(|_, window, _| {
            if size(window) != 16.0 {
                return false;
            }
            check(saved("hacker").is_none(), "the previewed size is temporary too");
            headless::press(Key::Escape);
            true
        })),
        ("cancelled", Box::new(|_, window, _| {
            if window.get_overlay() != "" {
                return false;
            }
            let expected = theme_family("hacker");
            check(family(window) == expected && size(window) == 15.0 && saved("hacker").is_none(),
                "Escape restores the theme's family and size without saving");
            check_reading(window, &expected, false);
            true
        })),
        command("choose font", "Choose font…"),
        ("reopened", Box::new(|_, window, elapsed| {
            if window.get_overlay() != "fonts" || elapsed < Duration::from_millis(300) {
                return false;
            }
            headless::type_text("dejavu sans");
            true
        })),
        ("first", Box::new(|_, window, _| {
            if family(window) != "DejaVu Sans" {
                return false;
            }
            check(!window.global::<crate::FontBridge>().get_monospace_only(),
                "every family again (monospace only is off), the first match previewed");
            check_reading(window, "DejaVu Sans", false);
            headless::press(Key::DownArrow);
            true
        })),
        ("down", Box::new(|_, window, _| {
            if family(window) != "DejaVu Sans Mono" {
                return false;
            }
            check(true, "Down previews the next family");
            headless::press_with(&[Key::Control], Key::UpArrow);
            true
        })),
        ("larger", Box::new(|_, window, _| {
            if size(window) != 16.0 {
                return false;
            }
            check(true, "Ctrl+Up previews a larger size");
            headless::press(Key::Return);
            true
        })),
        ("chosen", Box::new(move |app, window, elapsed| {
            if window.get_overlay() != "" || elapsed < Duration::from_millis(600) {
                return false;
            }
            let chosen = saved("hacker");
            check(
                chosen == Some(FontOverride { family: "DejaVu Sans Mono".into(), size: Some(16.0) }),
                &format!("Enter keeps DejaVu Sans Mono at 16 px for Hacker: {chosen:?}"),
            );
            check(family(window) == "DejaVu Sans Mono" && size(window) == 16.0, "and the chat shows it");
            check_reading(window, "DejaVu Sans Mono", false);
            let code = window.global::<crate::Palette>().get_code_family();
            check(code == "DejaVu Sans Mono", &format!("a monospace choice sets the code blocks too: {code}"));
            shot(&out3, "fonts-03-chosen");
            app.engine.borrow_mut().set_reading_theme("paper");
            crate::pump();
            true
        })),
        ("paper", Box::new(|app, window, _| {
            if size(window) != 17.0 {
                return false;
            }
            check(family(window) == theme_family("paper") && saved("paper").is_none(), &format!("Paper keeps its own font: {}", family(window)));
            check(window.global::<crate::Palette>().get_code_family() == crate::view::mono_family(), "and its code blocks theirs");
            // A family chosen once and since uninstalled.
            app.engine.borrow_mut().set_reading_theme("terminal");
            app.engine.borrow_mut().set_font_override("terminal", Some(FontOverride { family: "Gone Mono".into(), size: None }));
            crate::pump();
            true
        })),
        ("missing", Box::new(|_, window, _| {
            if size(window) != 15.0 {
                return false;
            }
            let expected = theme_family("terminal");
            check(family(window) == expected && saved("terminal").is_some_and(|f| f.family == "Gone Mono"),
                &format!("an uninstalled choice falls back to Terminal's reading family {expected}"));
            check_reading(window, &expected, false);
            headless::press_with(&[Key::Control], ",");
            true
        })),
        focus_font(),
        ("settings say so", Box::new(move |_, window, elapsed| {
            if window.get_surface() != "settings" || elapsed < Duration::from_millis(300) {
                return false;
            }
            let detail = font_detail(window);
            check(detail.contains("Gone Mono") && detail.contains("not installed") && detail.contains(&theme_family("terminal")), &format!("Settings says so: {detail}"));
            shot(&out4, "fonts-04-missing");
            headless::press(Key::Escape);
            true
        })),
        ("chats", Box::new(|_, window, _| {
            if window.get_surface() != "chats" {
                return false;
            }
            true
        })),
        command("reset font", "Reset font to theme default"),
        ("reset", Box::new(|app, _, _| {
            if saved("terminal").is_some() {
                return false;
            }
            check(saved("hacker").is_some(), "Ctrl+K Reset font to theme default removes this theme's font only");
            app.engine.borrow_mut().set_reading_theme("hacker");
            crate::pump();
            true
        })),
        ("hacker again", Box::new(|_, window, _| {
            if family(window) != "DejaVu Sans Mono" || size(window) != 16.0 {
                return false;
            }
            check(true, "back on Hacker, its font is there");
            true
        })),
    ];
    editor::append(&mut stages, out);
    run_stages(stages);
}

fn fonts_restart_check(out: String) {
    let (out1, out2) = (out.clone(), out);
    let stages: Vec<Stage> = vec![
        ("ready", Box::new(move |app, window, elapsed| {
            let open = app.engine.borrow().conversation("rachel").is_some_and(|c| !c.rows().is_empty());
            if !open || !report().composer_focused || elapsed < Duration::from_millis(1500) {
                return false;
            }
            check(app.engine.borrow().reading_theme() == "hacker", "Hacker is still the theme");
            check(family(window) == "DejaVu Sans Mono" && size(window) == 16.0, &format!("its font survives a restart: {} {}", family(window), size(window)));
            check_reading(window, "DejaVu Sans Mono", false);
            shot(&out1, "fonts-05-restart");
            headless::press_with(&[Key::Control], ",");
            true
        })),
        focus_font(),
        ("font row", Box::new(|_, window, _| {
            let detail = font_detail(window);
            check(detail.contains("DejaVu Sans Mono") && detail.contains("16"), &format!("Settings shows the font: {detail}"));
            headless::press(Key::Return);
            true
        })),
        ("picker", Box::new(|_, window, elapsed| {
            if window.get_overlay() != "fonts" || elapsed < Duration::from_millis(300) {
                return false;
            }
            check(window.get_surface() == "chats", "the picker opens over the chat, to preview in it");
            headless::press_with(&[Key::Control], "r");
            true
        })),
        ("default", Box::new(move |_, window, elapsed| {
            if window.get_overlay() != "" || elapsed < Duration::from_millis(600) {
                return false;
            }
            check(saved("hacker").is_none(), "Ctrl+R removes Hacker's font");
            check(family(window) == theme_family("hacker") && size(window) == 15.0, &format!("the theme's default is back: {} {}", family(window), size(window)));
            check(window.get_surface() == "settings", "back in Settings, where it was opened");
            let detail = font_detail(window);
            check(detail.contains("theme default") && detail.contains(&theme_family("hacker")), &format!("Settings says so: {detail}"));
            shot(&out2, "fonts-06-reset");
            true
        })),
    ];
    run_stages(stages);
}
