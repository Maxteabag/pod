//! Fresh fake Host and real window per gallery walk. Set CLARP_CHECK_THEME
//! to a catalog ID and CLARP_CHECK_SCALE to the desired UI percentage.
mod audit;
mod binding_names;
mod bindings;
mod connection;
mod dashboard;
pub(super) mod edges;
mod edits;
mod empty;
pub(super) mod errorbar;
mod exports;
mod feeds;
mod field_ink;
mod findbar;
mod inspector;
mod intentions;
mod key_help;
pub(super) mod labels;
mod launch;
mod library;
mod menus;
mod marks;
mod motion;
mod onboarding;
pub(super) mod options;
mod org_activity;
mod org_agents;
mod org_artifacts;
mod org_budgets;
mod org_connectors;
mod org_hosts;
mod org_members;
mod org_overview;
mod org_parts;
mod org_policies;
mod org_report;
mod org_reviews;
mod org_rooms;
mod org_routing;
mod org_servers;
mod org_skills;
mod org_tabs;
mod overlays;
mod panebar;
mod presets;
mod publications;
mod queuebar;
mod scrollbars;
pub(super) mod settings;
pub(super) mod sheets;
mod values;

use clarp_core::chat_key::Session;
use super::*;

fn preset() -> String {
    std::env::var("CLARP_CHECK_THEME").unwrap_or_else(|_| "studio-light".into())
}

pub(super) fn verify_theme(name: &str, expected: &str) {
    let app = app_now();
    let engine = app.engine.borrow();
    let selected = engine.reading_theme();
    let w = crate::window().expect("gallery window");
    let live = w.global::<crate::Palette>();
    let spec = clarp_core::prefs::themed(engine.settings(), expected);
    check(
        expected == selected
            && Some(live.get_accent()) == spec["accent"].as_str().and_then(crate::view::color)
            && Some(live.get_window()) == spec["window"].as_str().and_then(crate::view::color),
        &format!("{name} uses {expected} with its live palette (selected {selected})"),
    );
}

fn shot(out: &str, name: &str) {
    verify_theme(name, &preset());
    println!("gallery locale {name} {}", clarp_core::i18n::current());
    super::shot(out, name);
}

fn in_window(w: &crate::AppWindow, bounds: Option<Rect>) -> bool {
    let size = w.window().size().to_logical(w.window().scale_factor());
    bounds.is_some_and(|r| r.2 > 0. && r.3 > 0. && within(&r, &(0., 0., size.width, size.height)))
}

fn dropdown_open(w: &crate::AppWindow) -> bool {
    !i_slint_core::window::WindowInner::from_pub(w.window())
        .active_popups()
        .is_empty()
}

pub(super) fn start(name: &str, out: String) {
    let mut stages: Vec<Stage> = vec![
        (
            "apply gallery theme",
            Box::new(|app, w, _| {
                if app.engine.borrow().connection_state() != "live" {
                    return false;
                }
                let theme = preset();
                let percent = std::env::var("CLARP_CHECK_SCALE").unwrap_or_else(|_| "100".into());
                assert!(
                    clarp_core::reading_theme::themes()
                        .iter()
                        .any(|item| item["id"] == theme.as_str())
                );
                crate::look::set_pref(&app_now(), w, "chromesize", &percent);
                crate::look::set_pref(&app_now(), w, "chatzoom", &percent);
                app.engine.borrow_mut().set_reading_theme(&theme);
                app.engine.borrow_mut().select(&Session::new("rachel"));
                crate::pump();
                app.focus_composer();
                check(true, &format!("gallery {theme} at {percent}%"));
                true
            }),
        ),
        (
            "initial chat loaded",
            Box::new(|app, window, elapsed| {
                elapsed >= Duration::from_millis(400)
                    && window.global::<crate::Look>().get_zoom_note().is_empty()
                    && (report().composer_focused || std::env::var("CLARP_NATIVE_RAIL").as_deref() == Ok("1"))
                    && app
                        .engine
                        .borrow()
                        .conversation("rachel")
                        .is_some_and(|c| !c.loading() && !c.rows().is_empty())
            }),
        ),
    ];
    use scrollbars::Scene;
    match name {
        "gallery-scroll-models" => scrollbars::stages(&mut stages, &out, Scene::Models),
        "gallery-scroll-chat" => scrollbars::stages(&mut stages, &out, Scene::Chat),
        "gallery-scroll-jobs" => scrollbars::stages(&mut stages, &out, Scene::Jobs),
        "gallery-scroll-keys" => scrollbars::stages(&mut stages, &out, Scene::Keys),
        "gallery-presets" => presets::stages(&mut stages, &out),
        "gallery-settings" => settings::stages(&mut stages, &out),
        "gallery-org-activity" => org_activity::stages(&mut stages, &out),
        "gallery-org-agents" => org_agents::stages(&mut stages, &out),
        "gallery-org-artifacts" => org_artifacts::stages(&mut stages, &out),
        "gallery-org-budgets" => org_budgets::stages(&mut stages, &out),
        "gallery-org-connectors" => org_connectors::stages(&mut stages, &out),
        "gallery-org-hosts" => org_hosts::stages(&mut stages, &out),
        "gallery-org-members" => org_members::stages(&mut stages, &out),
        "gallery-org-overview" => org_overview::stages(&mut stages, &out),
        "gallery-org-policies" => org_policies::stages(&mut stages, &out),
        "gallery-org-report" => org_report::stages(&mut stages, &out),
        "gallery-org-reviews" => org_reviews::stages(&mut stages, &out),
        "gallery-org-rooms" => org_rooms::stages(&mut stages, &out),
        "gallery-org-routing" => org_routing::stages(&mut stages, &out),
        "gallery-org-servers" => org_servers::stages(&mut stages, &out),
        "gallery-org-skills" => org_skills::stages(&mut stages, &out),
        "gallery-org-tabs" => org_tabs::stages(&mut stages, &out),
        "gallery-inspector" => inspector::stages(&mut stages, &out),
        "gallery-key-help" => key_help::stages(&mut stages, &out),
        "gallery-sheets" => sheets::stages(&mut stages, &out),
        "gallery-values" | "gallery-values-fit" => {
            values::stages(&mut stages, &out, name == "gallery-values-fit")
        }
        "gallery-binding-names" => binding_names::stages(&mut stages, &out),
        "gallery-bindings" => bindings::stages(&mut stages, &out),
        "gallery-options" => options::stages(&mut stages, &out),
        "gallery-connection" => connection::stages(&mut stages, &out),
        "gallery-connection-scope" => connection::scope::stages(&mut stages, &out),
        "gallery-dashboard" => dashboard::stages(&mut stages, &out),
        "gallery-intentions" => intentions::stages(&mut stages, &out),
        "gallery-library" => library::stages(&mut stages, &out),
        "gallery-launch-choices" => launch::choices::stages(&mut stages, &out),
        "gallery-launch-fit" => launch::compact::stages(&mut stages, &out),
        "gallery-launch-folders" => launch::folders::stages(&mut stages, &out),
        "gallery-launch" => launch::stages(&mut stages, &out),
        "gallery-goal" => feeds::goal(&mut stages, &out),
        "gallery-audit" => audit::stages(&mut stages, &out),
        "gallery-edits" => edits::stages(&mut stages, &out),
        "gallery-empty" => empty::stages(&mut stages, &out),
        "gallery-feeds" => feeds::stages(&mut stages, &out),
        "gallery-overlays" => overlays::stages(&mut stages, &out),
        "gallery-errorbar" => errorbar::stages(&mut stages, &out),
        "gallery-copy-pair" | "gallery-pair-width" => {
            chrome_checks::copy_pair(&mut stages, &out, name == "gallery-pair-width")
        }
        "gallery-findbar" => findbar::stages(&mut stages, &out),
        "gallery-marks" => marks::stages(&mut stages, &out),
        "gallery-mark-dismiss" => marks::dismiss::stages(&mut stages, &out),
        "gallery-mark-focus" => marks::navigation::focus(&mut stages),
        "gallery-mark-input" => marks::input::stages(&mut stages, &out),
        "gallery-onboarding" => onboarding::stages(&mut stages, &out),
        "gallery-motion" => motion::stages(&mut stages, &out),
        "gallery-menus" => menus::stages(&mut stages, &out),
        "gallery-exports" => exports::stages(&mut stages, &out),
        "gallery-panebar" => panebar::stages(&mut stages, &out),
        "gallery-publications" => publications::stages(&mut stages, &out),
        "gallery-queuebar" => queuebar::stages(&mut stages, &out),
        _ => panic!("unknown gallery walk {name}"),
    }
    run_stages(stages);
}
