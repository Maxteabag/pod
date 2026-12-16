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
        pane.artifact_count == header && chat.as_deref() == Some(header.to_string().as_str()) && rail.as_deref().unwrap_or_default().is_empty(),
        &format!("{} has {header} artifacts and the rail has no badge (header {chat:?}, rail {rail:?})", pane.session),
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

fn warning_ink(meter: beauty_compiler::geometry::Box2, window: &crate::AppWindow) {
    let image = headless::frame_rgb();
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

mod split;
mod compact_menu;
use split::{compact_prompt, minimum_split};

pub(super) fn workspace_chrome(out: String) {
    let before = Rc::new(Cell::new(None));
    let measured = before.clone();
    let frame = out.clone();
    let narrow = out.clone();
    let split = out.clone();
    let standard = out.clone();
    let (log, after_log) = split::clock_theme("hacker");
    let (bubbles, after_bubbles) = split::clock_theme("lemon-pop");
    run_stages(vec![
        ("load artifacts", Box::new(|app, window, _| {
            if !report().composer_focused || view().session != "rachel" || app.engine.borrow().updates_loading() {
                return false;
            }
            if let Ok(theme) = std::env::var("CLARP_CHECK_THEME") {
                app.engine.borrow_mut().set_reading_theme(&theme);
                crate::pump();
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
            check(element("rail-artifacts").accessible_value().as_deref().unwrap_or_default().is_empty(), "the rail stays clear with a panel open");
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
            check(!spoken_drawn(&format!("composer-meter:{}", app.active_id())),
                "healthy context usage stays out of the Keyboard header");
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
            headless::press_with(&[Key::Control, Key::Shift], "H");
            true
        })),
        ("header hidden", Box::new(|_, window, _| {
            check(!window.global::<crate::Look>().get_chat_header() && !spoken_drawn(&format!("pane-name:{}", view().id)),
                "Ctrl+Shift+H removes the header");
            headless::press_with(&[Key::Control, Key::Shift], "H");
            true
        })),
        ("header restored", Box::new(|_, window, _| {
            check(window.global::<crate::Look>().get_chat_header() && spoken_drawn(&format!("pane-name:{}", view().id)),
                "Ctrl+Shift+H restores the header");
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
        ("empty chat in second workspace", Box::new(|app, window, _| {
            if view().session != "mike" { return false; }
            counts(0);
            crate::chat_menu::open(app, window, &view().id);
            true
        })),
        ("switch away from an open menu", Box::new(|_, window, _| {
            if window.global::<crate::ChatMenu>().get_open() != view().id { return false; }
            headless::press_with(&[Key::Control, Key::Shift], Key::Backtab);
            true
        })),
        ("original workspace", Box::new(|_, window, _| {
            if view().session != "rachel" { return false; }
            check(window.global::<crate::ChatMenu>().get_open().is_empty(),
                "the old workspace leaves no hidden chat menu");
            crate::chat_menu::close(window);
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
            warning_ink(bounds, window);
            // Reproduce a 15% split in an 800px workspace. The old width
            // reserve ran out before the icon and the chat menu fitted.
            window.window().set_size(slint::LogicalSize::new(1120., 720.));
            headless::press_with(&[Key::Control, Key::Alt], "v");
            true
        })),
        ("use the full AM/PM clock", Box::new(|_, window, _| {
            let handle = app_now();
            crate::look::set_pref(&handle, window, "timestamps", "on");
            crate::look::set_pref(&handle, window, "timeformat", "12h");
            true
        })),
        ("drag split to its minimum", Box::new(|_, window, _| {
            let Some(divider) = window.get_splits().row_data(0) else { return false };
            check(divider.vertical, "the split is vertical");
            window.invoke_resize_split(divider.id, 0.15);
            true
        })),
        ("warning in a fifteen percent split", Box::new(move |_, window, elapsed| {
            let Some(pane) = window.get_panes().iter().find(|p| p.shown && p.x == 0. && p.session == "rachel")
                else { return false };
            if (pane.width - 0.15).abs() > 0.001 || !pane.meter_warn || elapsed < Duration::from_millis(600) {
                return false;
            }
            shot(&split, "keyboard-split-meter");
            let area = |role: &str| {
                let (x,y,w,h) = rect(&element(&format!("{role}:{}", pane.id)));
                beauty_compiler::geometry::Box2(x, y, w, h)
            };
            let chat = area("chat");
            compact_prompt(window, chat, split::Clock::Keyboard);
            let meter = area("composer-meter");
            let identity = area("pane-name");
            let library = area("pane-artifacts");
            let menu = area("chat-menu");
            check(chat.2 <= 120. && chat.split_header(meter, library, menu),
                &format!("narrow chat {chat:?} fits warning {meter:?}, library {library:?}, menu {menu:?}"));
            warning_ink(meter, window);
            check(identity.2 >= 14. && identity.right() <= meter.0,
                &format!("the compact agent initial {identity:?} clears the warning {meter:?}"));
            check(!pane.active, "the small pane is inactive before the click");
            headless::click(menu.0 + menu.2 / 2., menu.1 + menu.3 / 2.);
            true
        })),
        ("inactive menu click", Box::new(|app, window, elapsed| {
            if elapsed < Duration::from_millis(300) { return false; }
            let open = window.global::<crate::ChatMenu>().get_open();
            check(open == app.active_id() && view().session == "rachel" && view().x == 0.,
                &format!("one click activates the left pane and opens its own menu: {open:?}"));
            headless::press(Key::Escape);
            true
        })),
        ("open profile from the keyboard split", Box::new(|app, _, elapsed| {
            if elapsed < Duration::from_millis(250) { return false; }
            let name = rect(&element(&format!("pane-name:{}", app.active_id())));
            headless::click(name.0 + name.2 / 2., name.1 + name.3 / 2.);
            true
        })),
        ("keyboard split profile", Box::new(|_, window, elapsed| {
            if elapsed < Duration::from_millis(300) { return false; }
            check(window.get_overlay() == "profile" && window.global::<crate::ProfileBridge>().get_info().session == "rachel",
                "the initial opens Rachel’s profile in Keyboard focus mode");
            headless::press(Key::Escape);
            true
        })),
        split::keyboard_split(88., "keyboard-frame-88", standard.clone()),
        split::use_copy("keyboard-copy", standard.clone()),
        compact_menu::walk(standard.clone()),
        split::keyboard_split(92., "keyboard-frame-92", standard.clone()),
        ("return to Standard with the split still at its minimum", Box::new(|_, window, _| {
            run_command(window, "mode-standard");
            true
        })),
        ("settle Standard mode", Box::new(|_, window, elapsed| {
            if elapsed < Duration::from_millis(500) || window.global::<crate::Look>().get_keyboard_focus() {
                return false;
            }
            if let Ok(theme) = std::env::var("CLARP_CHECK_THEME") {
                gallery::verify_theme("compact workspace", &theme);
            }
            // A profile with no explicit theme can inherit a different
            // timestamp default when returning from Keyboard mode.
            crate::look::set_pref(&app_now(), window, "timestamps", "on");
            true
        })),
        minimum_split(88., "standard-split-88", standard.clone()),
        minimum_split(92., "standard-split-92", standard.clone()),
        split::use_copy("compact-copy", standard.clone()),
        log,
        split::tight_lines(14, 2, standard.clone()),
        split::tight_lines(15, 0, standard.clone()),
        after_log,
        bubbles,
        split::share(55, standard.clone()),
        split::share(30, standard.clone()),
        after_bubbles,
        ("restore the compact workspace", Box::new(|_, window, _| {
            let handle = app_now();
            for name in ["timestamps", "timeformat"] {
                crate::look::reset_pref(&handle, window, name);
            }
            window.window().set_size(slint::LogicalSize::new(1120., 720.));
            true
        })),
        ("Standard split header", Box::new(move |app, window, elapsed| {
            if elapsed < Duration::from_millis(500) || window.global::<crate::Look>().get_keyboard_focus() {
                return false;
            }
            let area = |role: &str| rect(&element(&format!("{role}:{}", app.active_id())));
            let (chat, name, library, menu) = (
                area("chat"), area("pane-name"), area("pane-artifacts"), area("chat-menu"),
            );
            check(window.get_panes().iter().filter(|pane| pane.shown).all(|pane|
                !spoken_drawn(&format!("header-sidebar-toggle:{}", pane.id))),
                "the split panes have no sidebar toggle in their headers");
            let right = |r: Rect| r.0 + r.2;
            // Glass has an inset rim. Check the title's ink against the
            // rim too, while preserving the flat header's 8px limit.
            let glass = window.global::<crate::Design>().get_glass();
            gallery::edges::header(window);
            let leading = name.0 - chat.0;
            let expected = if glass { 8. ..=14. } else { 0. ..=8. };
            check(
                (view().width - 0.15).abs() < 0.001 && chat.2 < 140.
                    && expected.contains(&leading)
                    && name.2 >= 10. && right(name) <= library.0
                    && right(library) + 1.99 <= menu.0 && right(menu) <= right(chat)
                    && [library, menu].iter().all(|r| r.2 >= 24.),
                &format!("narrow Standard chat {chat:?} fits the identity {name:?}, Artifacts {library:?} and menu {menu:?}"),
            );
            shot(&standard, "standard-split-header");
            headless::click(menu.0 + menu.2 / 2., menu.1 + menu.3 / 2.);
            true
        })),
        ("compact chat menu", Box::new(|app, window, elapsed| {
            if elapsed < Duration::from_millis(150) { return false; }
            let search = rect(&element("chat-menu-search"));
            compact_menu::search_fits(window, search);
            headless::press(Key::Escape);
            let library = rect(&element(&format!("pane-artifacts:{}", app.active_id())));
            headless::click(library.0 + library.2 / 2., library.1 + library.3 / 2.);
            true
        })),
        ("compact Artifacts target", Box::new(|app, window, elapsed| {
            if elapsed < Duration::from_millis(300) { return false; }
            let panel = window.global::<ArtifactPanelBridge>();
            check(panel.get_open() && panel.get_total_count() == 2 && window.global::<crate::ChatMenu>().get_open().is_empty(),
                "the compact Artifacts button opens Rachel's two artifacts and leaves the menu closed");
            crate::artifact_panel::close(app, window);
            true
        })),
        ("compact profile target", Box::new(|app, _, elapsed| {
            if elapsed < Duration::from_millis(300) { return false; }
            let name = rect(&element(&format!("pane-name:{}", app.active_id())));
            headless::click(name.0 + name.2 / 2., name.1 + name.3 / 2.);
            true
        })),
        ("initial opens the profile", Box::new(|_, window, elapsed| {
            if elapsed < Duration::from_millis(300) { return false; }
            check(window.get_overlay() == "profile" && window.global::<crate::ProfileBridge>().get_info().session == "rachel",
                "the identity opens Rachel's profile in Standard mode");
            true
        })),
    ]);
}
