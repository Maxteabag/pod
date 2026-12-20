//! --check settings uses the fresh Standard profile and the unmanaged fake Host.
mod results;

use std::time::Duration;

use clarp_core::presentation::{ALWAYS_VISIBLE, GROUPED};
use slint::{Model, platform::Key};

use crate::e2e::{Stage, check, click_at, labelled, native_ui_checks::element as control, rect as area, report, run_stages, shot, within};
use crate::{AppWindow, SettingRow, headless};

const STAMPS: &str = "conversation/timestampsVisible";
const LAYOUT: &str = "disclosure:appearance-layout";
const KEYBOARD: &str = "disclosure:keyboard-advanced";

fn row(w: &AppWindow, id: &str) -> Option<SettingRow> {
    w.get_setting_rows().iter().find(|r| r.id == id)
}

fn current(w: &AppWindow) -> String {
    w.get_setting_rows().row_data(w.get_setting_current() as usize)
        .map(|r| r.id.to_string()).unwrap_or_default()
}

fn reveal(w: &AppWindow, caption: &str) {
    use beauty_compiler::geometry::Box2;
    use crate::e2e::{native_ui_checks::element, rect};
    use slint::ComponentHandle;
    let bounds = |id: &str| element(id).map(|item| {
        let (x, y, width, height) = rect(&item);
        Box2(x, y, width, height)
    });
    let id = current(w);
    let label = bounds(&format!("setting-label:{id}"));
    let list = bounds("settings-list");
    check(!id.is_empty() && list.is_some_and(|area| area.shows(label, w.window().scale_factor())),
        &format!("{caption} reveals {id} at {label:?} inside {list:?}"));
}

fn check_scope(w: &AppWindow, scope: &str) {
    let misplaced: Vec<_> = w.get_setting_rows().iter()
        .filter(|r| r.kind != "section" && r.scope != scope)
        .map(|r| r.label).collect();
    check(w.get_settings_scope() == scope && w.get_settings_category() == "all"
        && w.get_settings_query().is_empty() && misplaced.is_empty(),
        &format!("All shows only {scope} rows, misplaced {misplaced:?}"));
}

fn check_descriptions(rows: impl Iterator<Item = SettingRow>) {
    let invalid: Vec<_> = rows.filter(|r| {
        let described = !r.label.is_empty() && !r.description.is_empty();
        match r.kind.as_str() {
            "section" | "info" => false,
            "disclosure" => !described || !r.id.starts_with("disclosure:") || r.detail.is_empty(),
            // About loads the release text only when opened.
            "changelog" => r.id != "disclosure:changelog" || r.label.is_empty()
                || r.on == r.description.is_empty(),
            // Dynamic Host controls have their own actions and optional status lines.
            "action" if r.id == "host-modules" => !described || r.scope != "host" || r.scope_label != "Host",
            _ if r.id.starts_with("connector:") => r.scope != "host" || r.label.is_empty(),
            _ => !described || crate::catalogue::setting(&r.id).is_none(),
        }
    }).map(|r| (r.id, r.label)).collect();
    check(invalid.is_empty(), &format!("settings are registered and described, invalid {invalid:?}"));
}

fn check_group(w: &AppWindow, group: &str, children: &[&str], expanded: bool) {
    let rows: Vec<_> = w.get_setting_rows().iter().collect();
    let start = rows.iter().position(|r| r.id == group && r.kind == "disclosure" && r.on == expanded);
    check(start.is_some(), &format!("{group} expanded={expanded}"));
    for &id in children {
        let found = rows.iter().position(|r| r.id == id);
        let ok = if expanded {
            start.zip(found).is_some_and(|(i, j)| i < j && rows[i + 1..j].iter()
                .all(|r| !matches!(r.kind.as_str(), "section" | "disclosure")))
        } else {
            found.is_none()
        };
        check(ok, &format!("{group} controls {id} visibility, expanded={expanded}, row={found:?}"));
    }
}

// Key dispatch is synchronous. Verify each destination against the displayed
// list so inserting a setting does not change which control gets activated.
fn down_to(w: &AppWindow, id: &str, expect_section: bool) -> bool {
    let rows = w.get_setting_rows();
    let Some(target) = rows.iter().position(|r| r.id == id) else {
        check(false, &format!("missing destination {id}"));
        return false;
    };
    let mut crossed = false;
    for (index, r) in rows.iter().enumerate().take(target + 1).skip((w.get_setting_current() + 1) as usize) {
        if r.kind == "section" {
            crossed = true;
        } else if r.kind != "info" {
            headless::press(Key::DownArrow);
            if w.get_setting_current() != index as i32 {
                check(false, &format!("Down expected {}, reached {}", r.id, current(w)));
                return false;
            }
        }
    }
    let ok = current(w) == id && (!expect_section || crossed);
    check(ok, &format!("Down reaches {id}, skipped a section title={crossed}"));
    ok
}

fn inherited_timestamps(app: &crate::App) -> bool {
    let theme = app.engine.borrow().reading_theme();
    let spec = clarp_core::prefs::find("timestamps").expect("timestamp preference");
    clarp_core::prefs::default_value(spec, &theme).as_bool().expect("timestamp toggle")
}

fn host_status(w: &AppWindow) {
    check_scope(w, "host");
    let info = |label: &str| w.get_setting_rows().iter()
        .find(|r| r.kind == "info" && r.label == label).map(|r| r.detail.to_string());
    // This Host reports status "ok" without the newer flag or speech metrics.
    check(info("Diagnostics").as_deref() == Some("Ready"),
        &format!("Host diagnostics {:?}", info("Diagnostics")));
    check(info("TTS queue").is_none() && info("Transcription model").is_none(),
        "unreported speech counts and model are omitted");
    check(row(w, "voice-provider").is_some_and(|r| r.label == "Voice engine" && r.detail == "elevenlabs"),
        &format!("Host voice engine {:?}", row(w, "voice-provider").map(|r| r.detail)));
    check(row(w, "timestamps").is_none() && row(w, LAYOUT).is_none(), "Host excludes local chat and layout controls");
}

// ElementQuery skips fully clipped tabs. Locate the two painted rows
// on each side of the wheel event using the shared Reading tab.
fn visible_categories(scrolled: bool) {
    let viewport = control("settings-categories").as_ref().map(area);
    let tab = |id: &str| control(&format!("settings-category:{id}")).as_ref().map(area);
    let (first, second, hidden) = if scrolled {
        ("reading", "client", "all")
    } else {
        ("all", "reading", "client")
    };
    let (upper, lower, outside) = (tab(first), tab(second), tab(hidden));
    let fits = viewport.zip(upper).zip(lower).is_some_and(|((v,a),b)| {
        within(&a, &v) && within(&b, &v) && (a.0 - b.0).abs() <= 0.5 && a.1 + a.3 < b.1
            && outside.is_none_or(|t| if scrolled { t.1 + t.3 <= v.1 } else { t.1 >= v.1 + v.3 })
    });
    check(fits, &format!("two visible rows {first} {upper:?}, {second} {lower:?} in {viewport:?}, {hidden} outside {outside:?}"));
}

pub(in crate::e2e) fn settings_check(out: String) {
    let (client, host) = (out.clone(), out.clone());
    let jumps = out.clone();
    let initial_tabs = out.clone();
    let narrow = out.clone();
    let hidden = out.clone();
    let shown = out.clone();
    let results_out = out.clone();
    let keyboard_out = out.clone();
    let mut stages: Vec<Stage> = vec![
        ("ready", Box::new(|app, _, _| {
            if !app.engine.borrow().conversation("rachel").is_some_and(|c| !c.rows().is_empty())
                || !report().composer_focused {
                return false;
            }
            app.focus_composer();
            headless::press_with(&[Key::Control], ",");
            true
        })),
        ("open", Box::new(move |app, w, elapsed| {
            if elapsed < Duration::from_millis(300) { return false; }
            if w.get_surface() != "settings" || !w.get_settings_focused() || app.engine.borrow().host_status_loading() {
                return false;
            }
            check(crate::e2e::key_scope(w) == "settings", "Ctrl+, opens Settings with list focus");
            check_scope(w, "client");
            check_descriptions(w.get_setting_rows().iter());
            // Also cover the complete searchable catalogue, including unopened groups.
            let searchable = crate::settings_view::rows(app);
            check(searchable.iter().filter(|r| r.id == "host-modules" && r.kind == "action").count() == 1,
                "one Host modules navigation action in search");
            check_descriptions(searchable.into_iter());
            check(current(w) == "timestamps" && row(w, "timestamps").is_some_and(|r|
                r.label == "Timestamps" && r.on == inherited_timestamps(app) && !r.changed)
                && app.engine.borrow().settings().get(STAMPS).is_none(),
                "Timestamps is first and inherits the theme in a fresh profile");
            check(row(w, "voice-provider").is_none() && !w.get_setting_rows().iter().any(|r| r.label == "Diagnostics" && r.kind == "info"),
                "Client excludes Host speech and health");
            check(row(w, "ui-scale").is_some() && row(w, "windowopacity").is_some_and(|r| r.kind == "number")
                && row(w, "shortcut-bar").is_some_and(|r| r.kind == "toggle" && !r.on),
                "Scale, window opacity and Show keyboard hints are primary Client settings");
            check_group(w, LAYOUT, &["nav-rail"], false);
            check_group(w, KEYBOARD, &["live-preview", "double-press"], false);
            check(row(w, "interaction-mode").is_none() && row(w, "vim").is_none(),
                "Keyboard settings contain no interaction mode control");
            check(row(w, "explorer").is_none(), "The temporary sidebar switch stays out of Settings");
            crate::e2e::layout_proofs::scope(w, "client");
            shot(&client, "settings-01");
            headless::press(Key::End);
            true
        })),
        ("jump to the last setting", Box::new(move |_, w, elapsed| {
            if elapsed < Duration::from_millis(550) { return false; }
            let rows = w.get_setting_rows();
            let last = (0..rows.row_count()).rev().filter_map(|i| rows.row_data(i))
                .find(|r| r.kind != "section" && r.kind != "info").unwrap();
            check(current(w) == last.id.as_str(), "End jumps to the final actionable setting");
            reveal(w, "End");
            shot(&jumps, "settings-01b-end");
            headless::press(Key::Home);
            true
        })),
        ("jump back to the first setting", Box::new(|_, w, elapsed| {
            if elapsed < Duration::from_millis(550) { return false; }
            check(current(w) == "timestamps", "Home returns to the first setting");
            reveal(w, "Home");
            headless::press(" ");
            true
        })),
        ("timestamps", Box::new(|app, w, _| {
            let expected = !inherited_timestamps(app);
            check(row(w, "timestamps").is_some_and(|r| r.on == expected && r.changed)
                && app.prefs.borrow().timestamps == expected
                && app.engine.borrow().settings().get(STAMPS).and_then(|v| v.as_bool()) == Some(expected),
                "Space toggles timestamps and records the explicit preference");
            headless::press(Key::Delete);
            true
        })),
        ("timestamps reset", Box::new(|app, w, _| {
            let inherited = inherited_timestamps(app);
            check(row(w, "timestamps").is_some_and(|r| r.on == inherited && !r.changed)
                && app.prefs.borrow().timestamps == inherited
                && app.engine.borrow().settings().get(STAMPS).is_none(),
                "Delete restores theme inheritance for timestamps");
            if down_to(w, "activity", false) {
                check(row(w, "activity").is_some_and(|r| r.label == "Tool activity" && r.detail == "Grouped"),
                    "Tool activity starts grouped");
                headless::press(Key::RightArrow);
            }
            true
        })),
        ("activity right", Box::new(|app, w, _| {
            check(app.engine.borrow().activity_mode() == ALWAYS_VISIBLE
                && app.engine.borrow().chat_activity_mode("rachel") == ALWAYS_VISIBLE
                && row(w, "activity").is_some_and(|r| r.detail == "Always visible"),
                "Right steps Tool activity and the chat follows the global choice");
            headless::press(Key::LeftArrow);
            true
        })),
        ("activity left", Box::new(|app, w, _| {
            check(app.engine.borrow().activity_mode() == GROUPED && row(w, "activity").is_some_and(|r| r.detail == "Grouped"),
                "Left restores Grouped");
            if down_to(w, LAYOUT, true) {
                headless::press(Key::Return);
            }
            true
        })),
        ("layout expanded", Box::new(|_, w, _| {
            check_group(w, LAYOUT, &["nav-rail"], true);
            check(row(w, "shortcut-bar").is_some_and(|r| !r.on) && !w.get_shortcuts_visible(),
                "Standard mode inherits a hidden shortcut bar");
            check(row(w, "explorer").is_none() && row(w, "live-preview").is_none(),
                "Opening Layout leaves the sidebar command and advanced keyboard controls out");
            headless::press(Key::Return);
            true
        })),
        ("layout collapsed", Box::new(|_, w, _| {
            check_group(w, LAYOUT, &["nav-rail"], false);
            if let Some((x, y, width, height)) = labelled("Keyboard") {
                click_at(w, x + width / 2., y + height / 2.);
            } else {
                check(false, "Keyboard category is drawn");
            }
            true
        })),
        ("keyboard category", Box::new(move |_, w, _| {
            check(w.get_settings_category() == "keyboard" && row(w, "shortcut-bar").is_some()
                && row(w, "windowopacity").is_none(), "Keyboard filters out Appearance");
            check_group(w, KEYBOARD, &["live-preview", "double-press"], false);
            shot(&keyboard_out, "settings-keyboard");
            // The list ends in Advanced keyboard after the key reference.
            headless::press(Key::End);
            check(current(w) == KEYBOARD, &format!("End selects Advanced keyboard, got {}", current(w)));
            headless::press(Key::UpArrow);
            check(!current(w).is_empty() && current(w) != KEYBOARD, "Up crosses the reference rows above Advanced keyboard");
            headless::press(Key::DownArrow);
            check(current(w) == KEYBOARD, "Down crosses the reference rows to Advanced keyboard");
            true
        })),
        ("reveal after help text", Box::new(|_, w, elapsed| {
            if elapsed < Duration::from_millis(550) { return false; }
            reveal(w, "Down across the reference rows");
            if current(w) == KEYBOARD {
                headless::press(" ");
            }
            true
        })),
        ("keyboard expanded", Box::new(|_, w, _| {
            check_group(w, KEYBOARD, &["live-preview", "double-press"], true);
            down_to(w, "double-press", false);
            headless::press("2");
            true
        })),
        ("connected host", Box::new(move |_, w, elapsed| {
            if elapsed < Duration::from_millis(350) { return false; }
            host_status(w);
            check_descriptions(w.get_setting_rows().iter());
            check_group(w, "disclosure:audio-advanced", &["voice-fallback"], false);
            crate::e2e::layout_proofs::scope(w, "host");
            shot(&host, "settings-03-host");
            headless::press("/");
            true
        })),
        ("search", Box::new(|_, w, _| {
            if !w.get_settings_search_focused() {
                return false;
            }
            check(crate::e2e::key_scope(w) == "settings-search", "/ focuses search");
            headless::type_text("hide");
            true
        })),
        ("found", Box::new(move |_, w, elapsed| {
            if w.get_settings_query() != "hide" || elapsed < Duration::from_millis(200) {
                return false;
            }
            let results = w.get_setting_rows();
            let labels: Vec<_> = results.iter().map(|r| r.label).collect();
            check(results.row_data(0).is_some_and(|r| r.id == "nav-rail" && r.label == "Activity bar"
                && r.scope == "client" && r.scope_label == "Client" && !r.on),
                &format!("hide finds the collapsed Client Activity bar first from Host: {labels:?}"));
            check(results.iter().all(|r| {
                let text = format!("{} {} {}", r.label, r.description, r.detail).to_lowercase();
                let alias = crate::catalogue::find(&r.id).is_some_and(|entry|
                    entry.aliases.iter().any(|a| a.to_lowercase().contains("hide")));
                !matches!(r.kind.as_str(), "section" | "disclosure") && r.id != "explorer"
                    && (text.contains("hide") || alias)
            }), &format!("Every result matches hide, excluding the temporary sidebar command: {labels:?}"));
            shot(&out, "settings-02-search");
            check(labelled("Activity bar").is_some(), "The Activity bar result is drawn");
            headless::press(Key::Return);
            true
        })),
        ("results", Box::new(|_, w, _| {
            if !w.get_settings_focused() {
                return false;
            }
            check(current(w) == "nav-rail", &format!("Enter selects the best match, got {}", current(w)));
            if current(w) == "nav-rail" {
                headless::press(" ");
            }
            true
        })),
        ("rail toggled", Box::new(|app, w, _| {
            check(w.get_nav_rail_visible() && w.get_settings_query() == "hide"
                && row(w, "nav-rail").is_some_and(|r| r.on && r.changed)
                && app.engine.borrow().settings().get("appearance/navRail").and_then(|v| v.as_bool()) == Some(true),
                "Space shows the Activity bar and keeps the query");
            headless::press(Key::Delete);
            true
        })),
        ("rail reset", Box::new(|app, w, _| {
            check(!w.get_nav_rail_visible() && row(w, "nav-rail").is_some_and(|r| !r.on && !r.changed)
                && app.engine.borrow().settings().get("appearance/navRail").is_none(),
                "Delete removes the override and restores the hidden Standard bar");
            headless::press("/");
            true
        })),
        ("clear", Box::new(|_, w, _| {
            if !w.get_settings_search_focused() {
                return false;
            }
            headless::press(Key::Escape);
            true
        })),
        ("cleared", Box::new(|_, w, _| {
            if !w.get_settings_query().is_empty() || !w.get_settings_focused() {
                return false;
            }
            host_status(w);
            headless::press("1");
            true
        })),
        ("client restored", Box::new(|_, w, _| {
            check_scope(w, "client");
            check_group(w, LAYOUT, &["nav-rail"], false);
            check_group(w, KEYBOARD, &["live-preview", "double-press"], true);
            headless::press("/");
            true
        })),
        ("voice search", Box::new(|_, w, _| {
            if !w.get_settings_search_focused() {
                return false;
            }
            headless::type_text("voice");
            true
        })),
        ("voice matches", Box::new(|_, w, _| {
            if w.get_settings_query() != "voice" {
                return false;
            }
            check(row(w, "spoken-replies").is_some_and(|r| r.scope_label == "Client")
                && row(w, "voice-provider").is_some_and(|r| r.scope_label == "Host")
                && row(w, "voice-fallback").is_some_and(|r| r.scope_label == "Host"),
                "Voice finds local playback and both Host engines, including the collapsed backup");
            headless::press(Key::Escape);
            true
        })),
        ("voice cleared", Box::new(|_, w, _| {
            if !w.get_settings_focused() || !w.get_settings_query().is_empty() {
                return false;
            }
            check_scope(w, "client");
            headless::press("/");
            true
        })),
        ("colapse", Box::new(|_, w, _| {
            if !w.get_settings_search_focused() {
                return false;
            }
            headless::type_text("colapse");
            true
        })),
        ("forgiven", Box::new(|_, w, elapsed| {
            if w.get_settings_query() != "colapse" || elapsed < Duration::from_millis(200) {
                return false;
            }
            let labels: Vec<_> = w.get_setting_rows().iter().take(3).map(|r| r.label).collect();
            check(labels.iter().any(|l| l.as_str() == "Activity bar"), &format!("colapse still finds Activity bar: {labels:?}"));
            headless::press(Key::Escape);
            true
        })),
        ("list", Box::new(|_, w, _| {
            if !w.get_settings_focused() {
                return false;
            }
            headless::press(Key::Escape);
            true
        })),
        ("back", Box::new(|_, w, _| {
            if w.get_surface() != "chats" || !report().composer_focused {
                return false;
            }
            check(w.get_sidebar_visible(), "Escape returns to chat ready to type with the sidebar visible");
            headless::press_with(&[Key::Control], "b");
            true
        })),
        ("sidebar hidden", Box::new(|_, w, _| {
            check(!w.get_sidebar_visible(), "Ctrl+B hides the sidebar");
            headless::press_with(&[Key::Control], "b");
            true
        })),
        ("sidebar restored", Box::new(|app, w, _| {
            use slint::ComponentHandle;
            check(w.get_sidebar_visible(), "Ctrl+B shows the sidebar again");
            app.engine.borrow_mut().set_reading_theme("cyber-terminal");
            crate::pump();
            w.window().set_size(slint::LogicalSize::new(740., 640.));
            headless::press_with(&[Key::Control], ",");
            true
        })),
        ("last category starts below the two visible rows", Box::new(move |_, w, elapsed| {
            if w.get_surface() != "settings" || elapsed < Duration::from_millis(450) { return false; }
            let viewport = control("settings-categories").as_ref().map(area);
            visible_categories(false);
            shot(&initial_tabs, "settings-04-before-scroll");
            if let Some((x,y,width,height)) = viewport {
                headless::wheel(x + width / 2., y + height / 2., -160.);
            }
            true
        })),
        ("reach the final category", Box::new(move |_, _, elapsed| {
            if elapsed < Duration::from_millis(650) { return false; }
            let viewport = control("settings-categories").as_ref().map(area);
            visible_categories(true);
            let last = control("settings-category:client").as_ref().map(area);
            let list = control("settings-list").as_ref().map(area);
            let reached = viewport.zip(last).zip(list).is_some_and(|((v,t), l)| within(&t,&v) && v.1 + v.3 < l.1);
            check(reached, &format!("Client & File scrolled into its own viewport {last:?} {viewport:?} {list:?}"));
            shot(&narrow, "settings-04-categories");
            if reached && let Some((x,y,width,height)) = last {
                headless::click(x + width / 2., y + height / 2.);
            }
            true
        })),
        ("open the final category", Box::new(|_, w, _| {
            check(w.get_settings_category() == "client" && w.get_setting_rows().row_count() > 0,
                "the scrolled category accepts a pointer click and opens Client & File");
            crate::e2e::layout_proofs::attribution(w);
            check(control("sidebar-row:rachel").is_some(), "the wide page includes the chat list");
            w.invoke_focus_search();
            true
        })),
        ("hide a focused sidebar search", Box::new(|_, w, _| {
            check(w.get_search_focused(), "the visible chat search has the keyboard");
            headless::press_with(&[Key::Control], "b");
            true
        })),
        ("handoff from chat search", Box::new(|_, w, _| {
            check(!w.get_sidebar_visible() && w.get_settings_search_focused(),
                "hiding chat search gives the keyboard to Settings search");
            headless::press_with(&[Key::Control], "b");
            true
        })),
        ("focus the wide chat list", Box::new(|_, w, _| {
            check(w.get_sidebar_visible() && w.get_settings_search_focused(),
                "showing the chat list keeps the Settings search focus");
            w.invoke_focus_sidebar();
            true
        })),
        ("hide the focused list", Box::new(|_, w, _| {
            check(w.get_sidebar_focused(), "the visible chat list has the keyboard");
            headless::press_with(&[Key::Control], "b");
            true
        })),
        ("handoff from the list", Box::new(|_, w, _| {
            check(!w.get_sidebar_visible() && w.get_settings_focused(),
                "hiding the chat list returns the keyboard to the Settings form");
            headless::press_with(&[Key::Control], "b");
            true
        })),
        ("resize Settings with the sidebar enabled", Box::new(|_, w, _| {
            use slint::ComponentHandle;
            check(w.get_sidebar_visible() && w.get_settings_focused(),
                "showing the sidebar preserves the Settings form focus");
            w.window().set_size(slint::LogicalSize::new(520., 640.));
            w.invoke_focus_settings_search();
            true
        })),
        ("toggle the chat sidebar in narrow Settings", Box::new(|_, w, elapsed| {
            if elapsed < Duration::from_millis(380) { return false; }
            check(w.get_settings_search_focused() && w.get_sidebar_visible()
                && control("sidebar-row:rachel").is_none(),
                "narrow Settings borrows the sidebar space and keeps its preference");
            headless::press_with(&[Key::Control], "b");
            true
        })),
        ("sidebar off confirmation", Box::new(move |_, w, elapsed| {
            if elapsed < Duration::from_millis(380) { return false; }
            sidebar_confirmation(w, false);
            shot(&hidden, "settings-05-sidebar-off");
            headless::press_with(&[Key::Control], "b");
            true
        })),
        ("sidebar on confirmation", Box::new(move |_, w, elapsed| {
            if elapsed < Duration::from_millis(380) { return false; }
            sidebar_confirmation(w, true);
            shot(&shown, "settings-06-sidebar-on");
            headless::press("x");
            true
        })),
        ("typing stays in Settings", Box::new(|_, w, _| {
            check(w.get_settings_query() == "x" && w.get_surface() == "settings",
                "typing after Ctrl+B reaches the visible Settings field");
            true
        })),
    ];
    stages.extend(results::stages(results_out));
    run_stages(stages);
}

fn sidebar_confirmation(w: &AppWindow, visible: bool) {
    use slint::ComponentHandle;
    let note = w.global::<crate::ArtifactPanelBridge>().get_save_toast();
    let expected = if visible { "Chats · Sidebar · On" } else { "Chats · Sidebar · Off" };
    check(w.get_sidebar_visible() == visible && note == expected && w.get_settings_search_focused()
        && control("sidebar-row:rachel").is_none(),
        &format!("Ctrl+B confirms {expected:?} without taking Settings focus, got {note:?}"));
}
