//! Distinguish an empty collection from a search that hides existing items.
use super::feeds::capture;
use super::*;
use crate::{AppWindow, ArtifactsLibraryBridge, DashboardsBridge, IntentionsBridge, UpdatesBridge};
use i_slint_core::{item_tree::ItemRc, window::WindowInner};

fn check_text(w: &AppWindow, text: &str) {
    let root = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let bounds = errorbar::label_bounds(&root, text);
    check(
        in_window(w, bounds),
        &format!("{text:?} fits at {bounds:?}"),
    );
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push((
        "open the library",
        Box::new(|app, w, _| {
            crate::artifacts_library_view::open(app, w);
            true
        }),
    ));
    stages.push((
        "filter out the document",
        Box::new(|_, w, _| {
            let library = w.global::<ArtifactsLibraryBridge>();
            if library.get_loading() || !library.get_items().iter().any(|item| item.id == "doc1") {
                return false;
            }
            library.invoke_set_query("winter timetable".into());
            true
        }),
    ));
    stages.push(capture(
        out,
        "empty-01-filter",
        |w| {
            let library = w.global::<ArtifactsLibraryBridge>();
            library.get_total_count() > 0
                && library.get_items().row_count() == 0
                && library.get_query() == "winter timetable"
                && !library.get_loading()
        },
        |w| {
            check_text(w, "No artifacts match this filter");
            let button = labelled("Show all artifacts");
            check(in_window(w, button), "clear-filter button is visible");
            if let Some((x, y, width, height)) = button {
                click_at(w, x + width / 2., y + height / 2.);
            }
        },
    ));
    stages.push((
        "restore the original document and empty the Host",
        Box::new(|app, w, _| {
            let library = w.global::<ArtifactsLibraryBridge>();
            if !library.get_query().is_empty()
                || !library.get_items().iter().any(|item| item.id == "doc1")
            {
                return false;
            }
            let blank = serde_json::json!({"seed":[],"attention":[],"jobs":[]});
            check(
                control("/__control/stream", &blank).is_ok(),
                "clear the three feeds",
            );
            crate::updates_view::open(app, w);
            true
        }),
    ));
    stages.push(capture(
        out,
        "empty-02-updates",
        |w| {
            let updates = w.global::<UpdatesBridge>();
            w.get_surface() == "updates"
                && !updates.get_loading()
                && updates.get_error().is_empty()
                && updates.get_jobs().row_count() == 0
                && updates.get_attention().row_count() == 0
                && updates.get_snoozed().row_count() == 0
                && updates.get_stories().row_count() == 0
                && updates.get_artifacts().row_count() == 0
        },
        |w| {
            check_text(w, "No updates");
            crate::artifacts_library_view::open(&app_now(), w);
        },
    ));
    stages.push(capture(
        out,
        "empty-03-artifacts",
        |w| {
            let library = w.global::<ArtifactsLibraryBridge>();
            w.get_surface() == "artifacts"
                && !library.get_loading()
                && library.get_error().is_empty()
                && library.get_total_count() == 0
                && library.get_items().row_count() == 0
        },
        |w| {
            check_text(w, "No artifacts yet");
            crate::intentions_view::open(&app_now(), w);
        },
    ));
    stages.push(capture(
        out,
        "empty-04-intentions",
        |w| {
            let requests = w.global::<IntentionsBridge>();
            w.get_surface() == "intentions"
                && !requests.get_loading()
                && requests.get_error().is_empty()
                && requests.get_count_all() == 0
                && requests.get_items().row_count() == 0
        },
        |w| {
            check_text(w, "No saved intentions yet");
            crate::dashboards_view::open(&app_now(), w);
        },
    ));
    stages.push(capture(
        out,
        "empty-05-dashboards",
        |w| {
            let d = w.global::<DashboardsBridge>();
            w.get_surface() == "dashboards"
                && !d.get_loading()
                && d.get_error().is_empty()
                && d.get_dashboards().row_count() == 0
                && d.get_selected_id().is_empty()
        },
        |w| {
            check_text(w, "No custom dashboards on this Host yet");
            check_text(
                w,
                concat!(
                    "Drop JSON specs or HTML dashboards into your Host's dashboards directory, ",
                    "or ask any Pod agent to build a live dashboard for you.",
                ),
            );
            check_text(w, "/tmp/dashboards");
        },
    ));
}
