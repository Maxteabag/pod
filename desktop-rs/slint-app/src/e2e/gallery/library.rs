//! Walk from Rachel's artifact pane to the cross-agent library and dashboard picker.
use clarp_core::chat_key::Session;
use super::*;
use crate::{
    AppWindow, ArtifactPanelBridge, ArtifactsLibraryBridge, DashboardsBridge, NativeBridge,
};
use native_ui_checks::{block, element};
use serde_json::json;

fn on_screen(w: &AppWindow, bounds: Rect) -> bool {
    let size = w.window().size().to_logical(w.window().scale_factor());
    bounds.2 > 0. && bounds.3 > 0. && within(&bounds, &(0., 0., size.width, size.height))
}

// Start the settling interval only once the surface and its content are both ready.
fn capture(out: &str, name: &'static str, ready: fn(&AppWindow) -> bool) -> Stage {
    let out = out.to_owned();
    let mut since = None;
    (
        name,
        Box::new(move |_, w, elapsed| {
            if !ready(w) {
                since = None;
                return false;
            }
            if elapsed - *since.get_or_insert(elapsed) < Duration::from_millis(300) {
                return false;
            }
            shot(&out, name);
            true
        }),
    )
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push((
        "publish artifacts for two agents",
        Box::new(|app, _, _| {
            // native_ui also enables the fake Host's /dashboards/health endpoint.
            for seed in [
                json!({"session":"mike","types":["document"]}),
                json!({"session":"rachel","types":["plan","release","native_ui"]}),
            ] {
                check(
                    control("/__control/artifact-chat", &seed).is_ok(),
                    "seed artifact chat",
                );
            }
            let mut engine = app.engine.borrow_mut();
            engine.select(&Session::new("rachel"));
            engine.load_artifacts_library();
            true
        }),
    ));
    stages.push((
        "open Rachel's populated side panel",
        Box::new(|app, w, _| {
            let engine = app.engine.borrow();
            if engine.updates_loading()
                || engine.library_artifact("native-health", "rachel").is_none()
                || engine.library_artifact("plan-ship", "rachel").is_none()
                || engine.library_artifact("doc-spec", "mike").is_none()
                || engine.library_artifact("rel-ready", "rachel").is_none()
                || view().session != "rachel"
            {
                return false;
            }
            drop(engine);
            w.global::<ArtifactPanelBridge>()
                .invoke_open_chat_artifacts("rachel".into());
            true
        }),
    ));
    stages.push(capture(out, "library-side", |w| {
        let panel = w.global::<ArtifactPanelBridge>();
        let items = panel.get_items();
        w.get_surface() == "chats"
            && panel.get_open()
            && !panel.get_fullscreen()
            && panel.get_mode() == "list"
            && items.row_count() >= 3
            && items.iter().any(|a| a.id == "native-health")
            && items.iter().any(|a| a.id == "rel-ready")
            && items.iter().all(|a| a.id != "doc-spec")
            && items.iter().take(2).all(|a| {
                element(&format!("panel-artifact:{}", a.id)).is_some_and(|e| on_screen(w, rect(&e)))
            })
    }));
    stages.push((
        "select Node watch",
        Box::new(|_, w, _| {
            w.global::<ArtifactPanelBridge>()
                .invoke_select_item("native-health".into());
            true
        }),
    ));
    stages.push(capture(out, "library-native", |w| {
        let panel = w.global::<ArtifactPanelBridge>();
        let ui = w.global::<NativeBridge>();
        w.get_surface() == "chats"
            && panel.get_open()
            && panel.get_mode() == "native_ui"
            && !panel.get_webview_active()
            && !ui.get_loading()
            && block(ui.get_bands(), "chart").is_some_and(|b| !b.plot.is_empty())
            && element("native-scroll-viewport").is_some_and(|e| on_screen(w, rect(&e)))
    }));
    stages.push((
        "open all agents' artifacts",
        Box::new(|app, w, _| {
            use i_slint_core::{item_tree::ItemRc, window::WindowInner};
            let root = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
            let card = chrome_layout_checks::descendant(&root, "native-card:native-health");
            for label in ["P95 latency", "84 ms"] {
                let bounds = card.as_ref().and_then(|c| errorbar::label_bounds(c, label));
                check(in_window(w, bounds), &format!("inline metric {label} fits the card at {bounds:?}"));
            }
            w.global::<ArtifactPanelBridge>().invoke_close();
            crate::artifacts_library_view::open(app, w);
            true
        }),
    ));
    stages.push(capture(out, "library-artifacts", |w| {
        let library = w.global::<ArtifactsLibraryBridge>();
        let items = library.get_items();
        w.get_surface() == "artifacts"
            && !library.get_loading()
            && !w.global::<ArtifactPanelBridge>().get_open()
            && items
                .iter()
                .any(|a| a.id == "native-health" && a.session == "rachel")
            && items
                .iter()
                .any(|a| a.id == "doc-spec" && a.session == "mike")
            && items.iter().take(2).all(|a| {
                let mut label = format!("{}, {}", a.title, a.kind);
                if !a.agent_name.is_empty() {
                    label.push_str(&format!(", {}", a.agent_name));
                }
                labelled(&label).is_some_and(|r| on_screen(w, r))
            })
    }));
    stages.push((
        "open dashboards",
        Box::new(|app, w, _| {
            crate::dashboards_view::open(app, w);
            true
        }),
    ));
    stages.push((
        "populate dashboard picker after health loads",
        Box::new(|_, w, _| {
            let d = w.global::<DashboardsBridge>();
            if d.get_loading()
                || d.get_detail_loading()
                || d.get_selected_id() != "health"
                || block(d.get_blocks(), "chart").is_none()
            {
                return false;
            }
            let Some(health) = d.get_dashboards().iter().find(|a| a.selected) else {
                return false;
            };
            // The Host supplies one dashboard. Only its unselected neighbours are synthetic.
            let mut picker = vec![health.clone()];
            for (id, title, subtitle) in [
                ("rollout", "Release readiness", "Desktop, beta channel"),
                (
                    "capacity",
                    "Regional capacity and failover planning",
                    "Oslo, Bergen and Stockholm",
                ),
                ("queue", "Build queue", "Workers, last 24 hours"),
            ] {
                picker.push(crate::DashboardListItem {
                    id: id.into(),
                    title: title.into(),
                    subtitle: subtitle.into(),
                    selected: false,
                    ..health.clone()
                });
            }
            d.set_dashboards(slint::ModelRc::new(slint::VecModel::from(picker)));
            true
        }),
    ));
    stages.push(capture(out, "library-dashboard", |w| {
        let d = w.global::<DashboardsBridge>();
        w.get_surface() == "dashboards"
            && d.get_active_kind() == "native"
            && d.get_selected_id() == "health"
            && d.get_dashboards().row_count() == 4
            && d.get_dashboards()
                .iter()
                .all(|a| labelled(&a.title).is_some_and(|r| on_screen(w, r)))
            && block(d.get_blocks(), "chart").is_some_and(|b| !b.plot.is_empty())
            && spoken_drawn("native-lane:0:0")
    }));
}
