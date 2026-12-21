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

// Use simultaneous siblings so the viewport, scale and rail origin are
// identical. Restore the original model before continuing the scenario.
fn rail_centers(window: &crate::AppWindow) {
    use beauty_compiler::geometry::{Box2, RAIL_BADGES, rail_aligned};
    let bridge = window.global::<crate::NavBridge>();
    let saved = bridge.get_primary_items();
    let items = RAIL_BADGES.map(|badge| crate::RailItem {
        badge,
        icon_key: format!("probe-{badge}").into(),
        accessible_id: format!("rail-probe-{badge}").into(),
        ..Default::default()
    });
    bridge.set_primary_items(Rc::new(slint::VecModel::from(items.to_vec())).into());
    let _ = headless::frame_rgb();
    let bounds = |id: &str| {
        let (x, y, w, h) = rect(&element(id));
        Box2(x, y, w, h)
    };
    let rail = bounds("navigation-rail");
    let icons = RAIL_BADGES.map(|badge| {
        let count = element(&format!("rail-probe-{badge}")).accessible_value()
            .filter(|v| !v.is_empty()).map_or(0, |v| v.parse().unwrap_or(-1));
        (count, bounds(&format!("rail-icon:probe-{badge}")))
    });
    bridge.set_primary_items(saved);
    check(rail_aligned(rail, icons), &format!("rail {rail:?} centres across badge values {icons:?}"));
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
pub(super) use split::copy_pair;
use split::minimum_split;

pub(super) fn workspace_chrome(out: String) {
    let standard = out.clone();
    let [prepare_clocks, log, bubbles, restore_clocks] = split::clock_stages();
    run_stages(vec![
        ("load artifacts", Box::new(|app, window, _| {
            if !report().composer_focused || view().session != "rachel" || app.engine.borrow().updates_loading() {
                return false;
            }
            if let Ok(theme) = std::env::var("CLARP_CHECK_THEME") {
                app.engine.borrow_mut().set_reading_theme(&theme);
                crate::pump();
            }
            crate::look::set_pref(&app_now(), window, "navrail", "on");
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
            rail_centers(window);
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
        ("shortcut bar", Box::new(|_, window, _| {
            if view().session != "rachel" || !report().composer_focused { return false; }
            counts(2);
            check(!window.get_shortcuts_visible(), "the shortcut bar is hidden by default");
            headless::press_with(&[Key::Control, Key::Shift], "K");
            true
        })),
        ("hints shown", Box::new(|_, window, _| {
            check(window.get_shortcuts_visible(), "Ctrl+Shift+K shows keyboard hints");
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
        ("open a split with a context warning", Box::new(|_, window, elapsed| {
            if view().name.len() < 100 || !view().meter_warn || elapsed < Duration::from_millis(800) {
                return false;
            }
            window.window().set_size(slint::LogicalSize::new(1120., 720.));
            headless::press_with(&[Key::Control, Key::Alt], "v");
            true
        })),
        prepare_clocks,
        ("drag split to its minimum", Box::new(|_, window, _| {
            let Some(divider) = window.get_splits().row_data(0) else { return false };
            check(divider.vertical, "the split is vertical");
            window.invoke_resize_split(divider.id, 0.15);
            true
        })),
        ("focus the narrow left pane", Box::new(|_, window, _| {
            if view().x > 0. {
                headless::press_with(&[Key::Control, Key::Alt], Key::LeftArrow);
                return false;
            }
            (view().width - 0.15).abs() < 0.001 && window.get_splits().row_count() == 1
        })),
        minimum_split(88., "standard-split-88", standard.clone()),
        compact_menu::walk(standard.clone()),
        minimum_split(92., "standard-split-92", standard.clone()),
        split::use_copy("compact-copy", standard.clone(), false),
        split::use_copy("compact-bridge", standard.clone(), true),
        log,
        split::tight_lines(14, 2, standard.clone()),
        split::tight_lines(15, 0, standard.clone()),
        split::with_track(122., "copy-log-122", standard.clone()),
        split::with_track(92., "copy-log-92", standard.clone()),
        bubbles,
        split::share(55, standard.clone()),
        split::share(30, standard.clone()),
        split::with_track(122., "copy-bubble-122", standard.clone()),
        split::with_track(97., "copy-bubble-97", standard.clone()),
        split::with_track(88., "copy-bubble-88", standard.clone()),
        restore_clocks,
        ("restore the compact workspace", Box::new(|_, window, _| {
            window.window().set_size(slint::LogicalSize::new(1120., 720.));
            true
        })),
        ("Standard split header", Box::new(move |app, window, elapsed| {
            if elapsed < Duration::from_millis(500) {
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
            // Check the ink against the full-width glass stroke. Flat
            // headers still need to respect the 8px leading limit.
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
