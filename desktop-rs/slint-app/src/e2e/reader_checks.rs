//! Navigation in the mounted report, including replacement while a search
//! is queued and a scroll across rows of different heights.

use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::time::{Duration, Instant};

use super::{Stage, check, run_stages, shot};
use crate::{App, AppWindow, ArtifactPanelBridge, artifact_panel, headless};

fn show(app: &App, window: &AppWindow, source: &str) {
    let blocks = crate::view::coalesce_plain_prose(
        clarp_engine::blocks::blocks(source)
            .iter()
            .map(|b| crate::view::message_block(b, false))
            .collect(),
    );
    let model = ModelRc::new(VecModel::from(blocks));
    artifact_panel::show_report(
        app, window, "", "Reader", "", "document", false, false, 0, model, source,
    );
}

pub(super) fn run(out: String) {
    let first = out.clone();
    let stages: Vec<Stage> = vec![
        (
            "open native document",
            Box::new(|app, window, _| {
                if app.engine.borrow().connection_state() != "live" {
                    return false;
                }
                let mut source = String::new();
                for n in 1..=120 {
                    source.push_str(&format!(
                        "## Section {n}\n\n{}\n\n",
                        "Measured content. ".repeat(n % 6 + 2)
                    ));
                }
                source.push_str("```rust\n// ÆØÅ.* end\n```");
                let started = Instant::now();
                show(app, window, &source);
                let b = window.global::<ArtifactPanelBridge>();
                check(
                    b.get_copy_text() == source.as_str(),
                    "direct copy uses the document source",
                );
                check(
                    !b.get_reader_active() && b.get_reader_results().row_count() == 0,
                    "opening does not build a search index",
                );
                println!(
                    "perf reader projection_ms={:.3}",
                    started.elapsed().as_secs_f64() * 1000.0
                );
                true
            }),
        ),
        (
            "open outline",
            Box::new(|_, window, elapsed| {
                if elapsed < Duration::from_millis(600) {
                    return false;
                }
                window.invoke_focus_artifact_panel();
                headless::press_with(&[slint::platform::Key::Control], "f");
                true
            }),
        ),
        (
            "headings",
            Box::new(move |_, window, elapsed| {
                let b = window.global::<ArtifactPanelBridge>();
                if b.get_reader_busy() || elapsed < Duration::from_millis(400) {
                    return false;
                }
                check(
                    b.get_reader_results().row_count() == 120,
                    "all headings are available",
                );
                shot(&first, "reader-outline");
                check(b.get_reader_typing(), "the report field has focus");
                headless::type_text("æøå.*b1");
                headless::press(slint::platform::Key::Backspace);
                headless::press(slint::platform::Key::Backspace);
                check(b.get_reader_text() == "æøå.*", "characters and deletion stay in the query");
                headless::press(slint::platform::Key::Return);
                true
            }),
        ),
        (
            "find code literally",
            Box::new(|_, window, elapsed| {
                let b = window.global::<ArtifactPanelBridge>();
                if b.get_reader_busy() || elapsed < Duration::from_millis(250) {
                    return false;
                }
                let labels = b.get_reader_results();
                check(
                    labels.row_count() == 1
                        && labels.row_data(0).is_some_and(|t| t.contains("ÆØÅ.* end")),
                    "only the latest query can publish matches",
                );
                check(b.get_reader_selected() == 0, "Enter while searching selects the first result");
                true
            }),
        ),
        (
            "jump and invalidate",
            Box::new(move |app, window, elapsed| {
                let b = window.global::<ArtifactPanelBridge>();
                if elapsed < Duration::from_millis(450) {
                    return false;
                }
                check(
                    b.get_reader_target() > 200,
                    "the selected result maps to the final code block",
                );
                check(
                    b.get_report_offset() < -300.0,
                    "the rendered report scrolled to the selected block",
                );
                shot(&out, "reader-result");
                b.invoke_toggle_edit();
                check(!b.get_reader_active(), "entering Edit retires the visible query");
                b.set_edit_text("Only the draft".into());
                b.invoke_edit_changed("Only the draft".into());
                check(b.get_export_text() == "Only the draft", "both copy controls choose the edited text");
                b.set_edit_text("".into());
                b.invoke_edit_changed("".into());
                check(b.get_export_text().is_empty(), "an empty edit never copies the older source");
                b.invoke_toggle_edit();
                b.set_tab("preview".into());
                b.invoke_tab_changed("preview".into());
                b.invoke_reader_toggle();
                b.invoke_reader_search("Measured".into());
                show(app, window, "# New document\n\nOnly this page");
                true
            }),
        ),
        (
            "retired results stay retired",
            Box::new(|_, window, elapsed| {
                let b = window.global::<ArtifactPanelBridge>();
                if elapsed < Duration::from_millis(300) {
                    return false;
                }
                check(
                    !b.get_reader_active() && b.get_reader_results().row_count() == 0,
                    "the retired visit cannot replace the new document's outline",
                );
                b.invoke_reader_toggle();
                true
            }),
        ),
        (
            "escape from search",
            Box::new(|_, window, elapsed| {
                if elapsed < Duration::from_millis(300) {
                    return false;
                }
                let b = window.global::<ArtifactPanelBridge>();
                check(
                    b.get_reader_results().row_count() == 1,
                    "new page has its own outline",
                );
                headless::press(slint::platform::Key::Escape);
                true
            }),
        ),
        (
            "viewer remains open",
            Box::new(|app, window, _| {
                let b = window.global::<ArtifactPanelBridge>();
                check(
                    b.get_open() && !b.get_reader_active(),
                    "closing Find retains the report",
                );
                artifact_panel::close(app, window);
                true
            }),
        ),
    ];
    run_stages(stages);
}
