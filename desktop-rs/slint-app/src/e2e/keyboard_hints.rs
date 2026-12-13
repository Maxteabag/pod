//! check.sh keyboard-hints runs twice with the same scratch settings file.
//! Compare rendered boxes at the same focus and scale, including the space
//! the transcript gets back when the footer goes away.
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use i_slint_core::{
    accessibility::AccessibleStringProperty,
    item_tree::ItemRc,
    items::{ComplexText, SimpleText},
    window::WindowInner,
};
use serde_json::json;
use slint::{ComponentHandle, Model, platform::Key};

use super::{Rect, Stage, app_now, check, report, run_stages, shot, within};
use crate::{AppWindow, headless};

#[derive(Default)]
struct Probe {
    footer: Option<Rect>,
    chat: Option<Rect>,
    composer: Option<Rect>,
    legends: Vec<String>,
    settings_legend: Option<Rect>,
    footer_text: Vec<String>,
}

fn bounds(item: &ItemRc) -> Rect {
    let g = item.geometry();
    let p = item.map_to_window(g.origin);
    (p.x, p.y, g.size.width, g.size.height)
}

impl Probe {
    fn visit(&mut self, item: ItemRc, pane: &str, in_footer: bool) {
        if !item.is_visible() {
            return;
        }
        let id = item.accessible_string_property(AccessibleStringProperty::Id).unwrap_or_default();
        let in_footer = in_footer || id == "shortcut-footer";
        match id.as_str() {
            "shortcut-footer" => self.footer = Some(bounds(&item)),
            "settings-key-legend" => self.settings_legend = Some(bounds(&item)),
            id if id.strip_prefix("chat:") == Some(pane) => self.chat = Some(bounds(&item)),
            id if id.strip_prefix("composer-box:") == Some(pane) => self.composer = Some(bounds(&item)),
            _ => {}
        }
        if in_footer || id == "pane-key-legend" {
            let text = item.downcast::<SimpleText>().map(|t| t.as_pin_ref().text().to_string())
                .or_else(|| item.downcast::<ComplexText>().map(|t| t.as_pin_ref().text().to_string()));
            if let Some(text) = text {
                if in_footer {
                    self.footer_text.push(text);
                } else {
                    self.legends.push(text);
                }
            }
        }
        let mut child = item.first_child();
        while let Some(current) = child {
            child = current.next_sibling();
            self.visit(current, pane, in_footer);
        }
    }
}

fn capture(w: &AppWindow, out: &str, name: &str, keyboard: bool, hints: bool) -> Probe {
    shot(out, name);
    let root = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let screen = bounds(&root);
    let mut p = Probe::default();
    p.visit(root, &app_now().active_id(), false);
    let data = json!({
        "screen": screen, "chat": p.chat, "composer": p.composer, "footer": p.footer,
        "legends": p.legends, "footerText": p.footer_text,
    });
    let saved = std::fs::write(format!("{out}/{name}.json"), data.to_string());
    check(saved.is_ok(), &format!("{name} probe {saved:?} {data}"));
    check(crate::commands::vim_on(&app_now()) == keyboard, "interaction mode matches");
    check(w.get_shortcuts_visible() == hints, "persistent hints match the setting");
    let transient = !w.get_vim_line().is_empty() || !w.get_vim_message().is_empty();
    check(p.footer.is_some() == (hints || transient), "footer visibility matches its content");
    if let Some(bar) = p.footer {
        check(bar.3 > 0. && within(&bar, &screen) && (bar.1 + bar.3 - screen.3).abs() <= 1.,
              "footer is at the window bottom");
    }
    let keys_present = w.get_hints().iter().any(|h| !h.keys.is_empty()
        && p.footer_text.iter().any(|t| t == h.keys.as_str()));
    check(keys_present == hints, "only an enabled hint strip draws shortcut chords");
    if keyboard && hints {
        for key in ["[i] ", "[esc] ", "[ctrl+e] "] {
            check(p.legends.iter().any(|s| s.starts_with(key)), &format!("{key} legend is drawn"));
        }
    } else {
        check(p.legends.is_empty(), "no inline key legends");
    }
    let folded = keyboard && !hints && !report().composer_focused && app_now().active_draft().is_empty();
    if folded {
        check(p.composer.is_none_or(|r| r.3 == 0.), "the unused Insert row is gone");
    }
    for area in std::iter::once(p.chat).chain((!folded).then_some(p.composer)) {
        check(area.is_some_and(|r| r.2 > 0. && r.3 > 0. && within(&r, &screen)
            && r.1 + r.3 <= p.footer.map_or(screen.3, |bar| bar.1) + 1.), "content fits above the footer");
    }
    p
}

fn toggle_bar() {
    headless::press_with(&[Key::Control, Key::Shift], "K");
}

fn settings_toggle(out: Rc<String>, before: bool) -> Vec<Stage> {
    vec![
        ("keyboard settings", Box::new(|_, w, _| {
            if w.get_surface() != "settings" || !w.get_settings_focused() {
                return false;
            }
            check(w.get_setting_rows().iter().any(|r| r.id == "shortcut-bar"),
                  "the toggle is on the main Settings page");
            headless::press("/");
            true
        })),
        ("search settings", Box::new(|_, w, _| {
            if !w.get_settings_search_focused() {
                return false;
            }
            headless::type_text("keyboard hints");
            true
        })),
        ("search results", Box::new(|_, w, elapsed| {
            if w.get_settings_query() != "keyboard hints" || elapsed < Duration::from_millis(300) {
                return false;
            }
            headless::press(Key::Return);
            true
        })),
        ("hints toggle", Box::new(move |_, w, elapsed| {
            if !w.get_settings_focused() || elapsed < Duration::from_millis(300) {
                return false;
            }
            let row = w.get_setting_rows().row_data(w.get_setting_current() as usize);
            let found = row.is_some_and(|r| r.id == "shortcut-bar" && r.kind == "toggle" && r.on == before);
            check(found, "Enter finds the Keyboard toggle with its current value");
            let mut probe = Probe::default();
            probe.visit(ItemRc::new_root(WindowInner::from_pub(w.window()).component()), &app_now().active_id(), false);
            check(probe.settings_legend.is_some() == before && probe.footer.is_some() == before,
                  "Settings key help and footer follow the same toggle");
            shot(&out, if before { "03-settings-on" } else { "07-settings-off" });
            if !found {
                return true;
            }
            headless::press(" ");
            true
        })),
        ("hints changed", Box::new(move |_, w, _| {
            check(w.get_setting_rows().iter().any(|r| r.id == "shortcut-bar" && r.on != before),
                  "Space changes the Keyboard setting in place");
            headless::press(Key::Escape);
            true
        })),
    ]
}

pub fn run(out: String) {
    let restart = std::env::var("CLARP_CHECK_PASS").as_deref() == Ok("restart");
    let out = Rc::new(out);
    let previous = Rc::new(Cell::new(None::<(bool, Rect, Rect, f32)>));
    let scene = |name: &'static str, keyboard: bool, hints: bool, next: fn(&AppWindow)| -> Stage {
        let (out, previous) = (out.clone(), previous.clone());
        (name, Box::new(move |app, w, elapsed| {
            if elapsed < Duration::from_millis(500) || w.get_surface() != "chats"
                || !report().composer_focused || !app.engine.borrow().conversation("rachel").is_some_and(|c| !c.rows().is_empty()) {
                return false;
            }
            let p = capture(w, &out, name, keyboard, hints);
            if let (Some(chat), Some(composer)) = (p.chat, p.composer) {
                let bar = p.footer.map_or(0., |r| r.3);
                if let Some((mode, old_chat, old_composer, old_bar)) =
                    previous.replace(Some((keyboard, chat, composer, bar)))
                    && mode == keyboard && old_bar != bar
                {
                    let footer = old_bar - bar;
                    let top = old_chat.1 - chat.1;
                    let insert = old_composer.3 - composer.3;
                    let gained = chat.3 - old_chat.3;
                    let bottom = composer.1 + composer.3 - old_composer.1 - old_composer.3;
                    let labels = if keyboard {
                        top * footer > 0. && insert * footer > 0.
                    } else {
                        top.abs() < 1. && insert.abs() < 1.
                    };
                    check(labels && (bottom - footer).abs() <= 1.
                            && (gained - footer - top - insert).abs() <= 1.,
                          &format!("chat gains {gained}px from footer {footer}, title {top} and Insert {insert}"));
                }
            }
            next(w);
            true
        }))
    };
    let open_settings = |_: &AppWindow| headless::press_with(&[Key::Control], ",");
    let mut stages: Vec<Stage> = Vec::new();
    if restart {
        stages.push(scene("07-restarted-minimal", true, false, open_settings));
        stages.extend(settings_toggle(out.clone(), false));
        stages.push(scene("08-restored", true, true, |_| {
            check(app_now().engine.borrow().settings().get("appearance/shortcutsVisible").is_none(),
                "restoring the Keyboard default returns to mode-dependent visibility");
            toggle_bar();
        }));
        stages.push(scene("09-keyboard-shortcut", true, false, |w| {
            check(crate::commands::run(&app_now(), w, "mode-standard"), "switch to Standard");
        }));
        stages.push(scene("10-standard-kept", false, false, |_| toggle_bar()));
        stages.push(scene("11-standard-on", false, true, |w| {
            check(crate::commands::run(&app_now(), w, "mode-keyboard"), "return to Keyboard");
        }));
        stages.push(scene("12-keyboard-kept", true, true, |_| toggle_bar()));
        stages.push(scene("13-keyboard-off", true, false, |w| {
            check(crate::commands::run(&app_now(), w, "mode-standard"), "return to Standard");
        }));
        stages.push(scene("14-standard-still-off", false, false, |_| {}));
    } else {
        stages.push(scene("01-standard", false, false, |_| toggle_bar()));
        stages.push(scene("02-standard-bar", false, true, |w| {
            check(crate::commands::run(&app_now(), w, "mode-keyboard"), "switch to Keyboard");
        }));
        stages.push(scene("03-keyboard", true, true, open_settings));
        stages.extend(settings_toggle(out.clone(), true));
        stages.push(scene("04-minimal", true, false, |_| headless::press(Key::Escape)));
        stages.push(("command", Box::new(|_, w, elapsed| {
            if w.get_vim_mode() != "NORMAL" || elapsed < Duration::from_millis(300) {
                return false;
            }
            headless::press_with(&[Key::Shift], ":");
            headless::type_text("invalidcommand");
            true
        })));
        let line_out = out.clone();
        stages.push(("command line", Box::new(move |_, w, _| {
            let p = capture(w, &line_out, "05-command", true, false);
            check(p.footer_text.iter().any(|s| s.starts_with(":invalidcommand")), "the command line is visible");
            headless::press(Key::Return);
            true
        })));
        let error_out = out.clone();
        stages.push(("command error", Box::new(move |_, w, _| {
            let p = capture(w, &error_out, "06-error", true, false);
            check(!w.get_vim_message().is_empty() && p.footer_text.iter().any(|s| s == w.get_vim_message().as_str()),
                  "command errors are visible without the hints");
            headless::press("i");
            true
        })));
        stages.push(scene("06-insert", true, false, |w| {
            check(w.get_vim_mode() == "INSERT", "i still enters Insert mode");
            check(app_now().engine.borrow().settings().path().is_some(), "restart uses a real settings file");
        }));
    }
    run_stages(stages);
}
