//! Exercise the rail, chat header and keyboard regions in the running window.
use super::*;
use crate::{ArtifactPanelBridge, ArtifactsLibraryBridge};
use i_slint_backend_testing::{ElementHandle, ElementQuery};
use slint::platform::Key;

fn element(id: &str) -> ElementHandle {
    let id = id.to_owned();
    ElementQuery::from_root(&crate::window().unwrap())
        .match_predicate(move |e| e.accessible_id().is_some_and(|a| a == id.as_str()))
        .find_first()
        .expect("workspace control")
}

fn counts(header: i32) {
    let pane = view();
    let chat = element(&format!("pane-artifacts:{}", pane.id)).accessible_value();
    let rail = element("rail-artifacts").accessible_value();
    check(
        pane.artifact_count == header && chat.as_deref() == Some(header.to_string().as_str()) && rail.as_deref() == Some("3"),
        &format!("{} has {header} artifacts and the library has 3 (header {chat:?}, rail {rail:?})", pane.session),
    );
}

fn meter_box(app: &crate::App, window: &crate::AppWindow) -> beauty_compiler::geometry::Box2 {
    let region = |name: &str| {
        let (x, y, w, h) = rect(&element(&format!("{name}:{}", app.active_id())));
        beauty_compiler::geometry::Box2(x, y, w, h)
    };
    let meter = region("composer-meter");
    let title = region("pane-name");
    let actions = region("pane-artifacts");
    check(meter.beside_title(title, actions, window.window().scale_factor()),
        &format!("context {meter:?} sits between the name {title:?} and Artifacts {actions:?}"));
    meter
}

fn warning_ink(path: &str, meter: beauty_compiler::geometry::Box2, window: &crate::AppWindow) {
    let image = image::open(path).unwrap().into_rgb8();
    let color = window.global::<crate::Palette>().get_warning();
    let expected = [color.red(), color.green(), color.blue()];
    let scale = window.window().scale_factor();
    let px = |p: f32| (p * scale).round() as u32;
    let count = (px(meter.1)..px(meter.bottom()).min(image.height())).map(|y| {
        (px(meter.0)..px(meter.right()).min(image.width())).filter(|x| {
            image.get_pixel(*x, y).0.into_iter().zip(expected).all(|(a,b)| a.abs_diff(b) <= 42)
        }).count()
    }).sum::<usize>();
    check(count >= 6, &format!("the warning remains visible at narrow widths ({count} ink pixels)"));
}

pub(super) fn workspace_chrome(out: String) {
    let before = Rc::new(Cell::new(None));
    let measured = before.clone();
    let frame = out.clone();
    let narrow = out.clone();
    run_stages(vec![
        ("load artifacts", Box::new(|app, window, _| {
            if !report().composer_focused || view().session != "rachel" || app.engine.borrow().updates_loading() {
                return false;
            }
            run_command(window, "mode-keyboard");
            control("/__control/agent", &serde_json::json!({
                "session":"rachel", "set":{"context_tokens":198_000, "context_window":1_000_000}
            })).unwrap();
            let seed = serde_json::json!({"seed": [
                {"session":"rachel", "artifact_id":"one", "type":"document", "title":"First"},
                {"session":"rachel", "artifact_id":"two", "type":"plan", "title":"Second"},
                {"session":"other", "artifact_id":"three", "type":"report", "title":"Third"}
            ]});
            control("/__control/stream", &seed).unwrap();
            app.engine.borrow_mut().load_artifacts_library();
            true
        })),
        ("rail before opening library", Box::new(|app, window, _| {
            if app.engine.borrow().updates_loading() || app.engine.borrow().update_artifacts().len() != 3 {
                return false;
            }
            counts(2);
            check(window.global::<ArtifactsLibraryBridge>().get_items().row_count() == 0, "no hidden library rows");
            window.invoke_chat_chosen("mike".into());
            true
        })),
        ("empty chat", Box::new(|_, window, _| {
            if view().session != "mike" { return false; }
            counts(0);
            window.global::<ArtifactPanelBridge>().invoke_open_chat_artifacts("rachel".into());
            true
        })),
        ("side panel", Box::new(|app, window, _| {
            let panel = window.global::<ArtifactPanelBridge>();
            check(panel.get_open() && panel.get_total_count() == 2, "the side panel counts only its publishing agent");
            check(element("rail-artifacts").accessible_value().as_deref() == Some("3"), "the rail stays global with a panel open");
            crate::artifact_panel::close(app, window);
            window.invoke_chat_chosen("rachel".into());
            true
        })),
        ("keyboard mode", Box::new(|_, window, _| {
            if view().session != "rachel" || !report().composer_focused { return false; }
            counts(2);
            check(window.get_shortcuts_visible(), "keyboard mode shows hints by default");
            headless::press(Key::Escape);
            true
        })),
        ("hints on", Box::new(move |app, window, _| {
            if !report().transcript_focused || view().meter.is_empty() { return false; }
            let chat = rect(&element(&format!("chat:{}", app.active_id())));
            let folded = element(&format!("composer-box:{}", app.active_id())).size().height;
            let explorer = element("sidebar-new-chat").absolute_position().y;
            check(folded > 0., "the folded Insert hint occupies a row");
            measured.set(Some((chat, folded, explorer)));
            shot(&frame, "keyboard-hints-on");
            window.invoke_setting_changed("shortcut-bar".into(), 0);
            true
        })),
        ("hints off", Box::new(move |app, window, _| {
            let (old, folded, explorer) = before.get().unwrap();
            let chat = rect(&element(&format!("chat:{}", app.active_id())));
            let height = element(&format!("composer-box:{}", app.active_id())).size().height;
            let top = element("sidebar-new-chat").absolute_position().y;
            check(!window.get_shortcuts_visible() && height == 0., &format!("no footer or folded Insert row ({height}px)"));
            check(chat.1 < old.1 && top < explorer && chat.3 - old.3 > 2. * folded,
                &format!("Chat and Explorer move up and the transcript reclaims both labels and the footer: {old:?} → {chat:?}"));
            check(spoken_drawn(&format!("chat-menu:{}", app.active_id())), "the chat menu stays available");
            meter_box(app, window);
            shot(&out, "keyboard-hints-off");
            headless::press_with(&[Key::Shift], ":");
            true
        })),
        ("command input", Box::new(|_, window, _| {
            check(!window.get_shortcuts_visible() && spoken_drawn("vim-line"), "Vim commands remain visible without hints");
            headless::press(Key::Escape);
            headless::press("i");
            true
        })),
        ("insert without hints", Box::new(|_, window, _| {
            if !report().composer_focused { return false; }
            check(window.get_vim_mode() == "INSERT" && !window.get_shortcuts_visible(), "i still focuses the collapsed editor");
            headless::press_with(&[Key::Control, Key::Shift], "K");
            true
        })),
        ("hints restored", Box::new(|_, window, _| {
            check(window.get_shortcuts_visible(), "Ctrl+Shift+K restores keyboard hints");
            headless::press_with(&[Key::Control], "t");
            let panes = window.get_panes();
            check(
                panes.row_count() == 2
                    && panes.iter().any(|p| !p.shown && p.session == "rachel" && p.artifact_count == 2)
                    && panes.iter().any(|p| p.shown && p.active && p.session.is_empty()),
                "focusing a new tab preserves the hidden chat and its count",
            );
            window.invoke_chat_chosen("mike".into());
            true
        })),
        ("empty chat in second workspace", Box::new(|_, _, _| {
            if view().session != "mike" { return false; }
            counts(0);
            headless::press_with(&[Key::Control, Key::Shift], Key::Backtab);
            true
        })),
        ("original workspace", Box::new(|_, window, _| {
            if view().session != "rachel" { return false; }
            counts(2);
            check(window.get_panes().iter().any(|p| !p.shown && p.session == "mike" && p.artifact_count == 0),
                "returning keeps the other workspace's chat header independent");
            window.invoke_setting_changed("shortcut-bar".into(), 0);
            control("/__control/agent", &serde_json::json!({
                "session":"rachel", "set":{
                    "persona":"Rachel with a long descriptive role in this workspace ".repeat(4),
                    "context_tokens":850_000, "context_window":1_000_000
                }
            })).unwrap();
            window.window().set_size(slint::LogicalSize::new(720., 640.));
            true
        })),
        ("context warning with long name", Box::new(move |app, window, elapsed| {
            if view().name.len() < 100 || !view().meter_warn || elapsed < Duration::from_millis(800) {
                return false;
            }
            check(!window.get_shortcuts_visible(), "the meter is in the header");
            shot(&narrow, "keyboard-narrow-meter");
            let bounds = meter_box(app, window);
            warning_ink(&format!("{narrow}/keyboard-narrow-meter.png"), bounds, window);
            true
        })),
    ]);
}
