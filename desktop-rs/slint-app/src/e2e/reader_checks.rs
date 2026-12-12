//! Navigation in the mounted report, including replacement while a search
//! is queued and a scroll across rows of different heights.

use slint::platform::Key;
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

fn tall_document() -> String {
    let mut source = String::from("# Results\n\n```text\n");
    for n in 0..220 {
        let tag = if matches!(n, 49 | 171) {
            "findme"
        } else {
            "ordinary"
        };
        source.push_str(&format!("{tag} code {n}\n"));
    }
    source.push_str("```\n\n| Key | Description |\n| --- | --- |\n");
    for n in 1..=220 {
        let tag = if matches!(n, 64 | 192) {
            "findme"
        } else {
            "ordinary"
        };
        let details = "wrap this cell ".repeat(n % 4 + 1);
        source.push_str(&format!("| {tag} row {n} | {details} |\n"));
    }
    source
}

fn bounds(window: &AppWindow, id: String) -> Option<(f32, f32)> {
    let e = i_slint_backend_testing::ElementQuery::from_root(window)
        .match_predicate(move |e| {
            e.accessible_id().as_deref() == Some(id.as_str()) && e.size().height > 0.0
        })
        .find_first()?;
    Some((e.absolute_position().y, e.size().height))
}

// Check the selected mark in the original code input or first table cell,
// independently of the ListView's estimated offset and the result list.
fn destination(out: &str, index: i32, line: usize, step: i32) -> Stage {
    let dir = out.to_owned();
    let code = index < 2;
    let kind = if code { "code" } else { "table" };
    let expected = format!("findme {} {line}", if code { "code" } else { "row" });
    let mut traced = false;
    (
        if code {
            "reveal code line"
        } else {
            "reveal table row"
        },
        Box::new(move |_, window, elapsed| {
            let b = window.global::<ArtifactPanelBridge>();
            if !traced && elapsed >= Duration::from_secs(1) {
                traced = true;
                println!(
                    "reader waiting for {kind} {line}: selected={} target={} line={} offset={} mark={:?} table={:?} view={:?}",
                    b.get_reader_selected(), b.get_reader_target(), b.get_reader_line(), b.get_report_offset(),
                    bounds(window, format!("reader-{kind}:{line}")), bounds(window, "table".into()),
                    bounds(window, "reader-viewport".into()),
                );
                shot(&dir, &format!("reader-waiting-{kind}-{line}"));
            }
            if b.get_reader_busy() || b.get_reader_selected() != index {
                return false;
            }
            let Some((view, height)) = bounds(window, "reader-viewport".into()) else {
                return false;
            };
            let Some((top, h)) = bounds(window, format!("reader-{kind}:{line}")) else {
                return false;
            };
            if top < view - 1.0 || top + h > view + height + 1.0 {
                return false;
            }
            let labels = b.get_reader_results();
            check(
                labels.row_count() == 4
                    && labels
                        .row_data(index as usize)
                        .is_some_and(|s| s.contains(expected.as_str())),
                "each destination has its own excerpt",
            );
            let block_index = if code { 1 } else { 2 };
            check(
                b.get_reader_typing()
                    && b.get_reader_target() == block_index
                    && b.get_reader_line() == line as i32,
                "navigation retains query focus and block identity",
            );
            let block = b.get_blocks().row_data(block_index as usize).unwrap();
            if code {
                check(
                    block.text.lines().nth(line) == Some(expected.as_str()),
                    "selected source line has the requested text",
                );
                check(
                    bounds(window, "code-input".into()).is_some_and(|(y, total)| {
                        let stride = total / 220.0;
                        (top - y - stride * line as f32).abs() < 1.0 && (h - stride).abs() < 1.0
                    }),
                    "the mark spans the expected line of the rendered code input",
                );
            } else {
                let cell = block
                    .rows
                    .row_data(line)
                    .unwrap()
                    .cells
                    .row_data(0)
                    .unwrap();
                check(
                    i_slint_core::styled_text::get_raw_text(&cell).contains(expected.as_str()),
                    "the marked row contains the requested cell",
                );
            }
            println!(
                "reader {expected} y={top} height={h} viewport={view}..{}",
                view + height
            );
            if step != 0 {
                shot(&dir, &format!("reader-{kind}-{line}"));
                if step < 0 {
                    headless::press_with(&[Key::Shift], Key::Return);
                } else {
                    headless::press(Key::Return);
                }
            }
            true
        }),
    )
}

pub(super) fn run(out: String) {
    let first = out.clone();
    let tall = out.clone();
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
            Box::new(|app, window, elapsed| {
                if elapsed < Duration::from_millis(600) {
                    return false;
                }
                window.invoke_focus_artifact_panel();
                headless::press_with(&[slint::platform::Key::Control], "f");
                let panel = window.global::<ArtifactPanelBridge>();
                check(
                    panel.get_reader_active() && !window.get_switcher_open(),
                    &format!(
                        "Find reaches the report (active canvas {}, panel focus {}, report mode {})",
                        app.engine.borrow().panes().active_is_artifact(),
                        window.get_artifact_panel_focused(),
                        panel.get_mode(),
                    ),
                );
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
                check(
                    b.get_reader_text() == "æøå.*",
                    "characters and deletion stay in the query",
                );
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
                check(
                    b.get_reader_selected() == 0,
                    "Enter while searching selects the first result",
                );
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
                check(
                    !b.get_reader_active(),
                    "entering Edit retires the visible query",
                );
                b.set_edit_text("Only the draft".into());
                b.invoke_edit_changed("Only the draft".into());
                check(
                    b.get_export_text() == "Only the draft",
                    "both copy controls choose the edited text",
                );
                b.set_edit_text("".into());
                b.invoke_edit_changed("".into());
                check(
                    b.get_export_text().is_empty(),
                    "an empty edit never copies the older source",
                );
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
                show(app, window, &tall_document());
                b.invoke_reader_toggle();
                true
            }),
        ),
        (
            "search two tall blocks",
            Box::new(|_, window, _| {
                if !window.global::<ArtifactPanelBridge>().get_reader_typing() {
                    return false;
                }
                headless::type_text("findme");
                headless::press(Key::Return);
                true
            }),
        ),
        destination(&tall, 0, 49, 1),
        destination(&tall, 1, 171, 1),
        destination(&tall, 2, 64, 1),
        destination(&tall, 3, 192, -1),
        destination(&tall, 2, 64, 0),
        (
            "copy and close",
            Box::new(|app, window, _| {
                let b = window.global::<ArtifactPanelBridge>();
                check(
                    b.get_copy_text() == tall_document().as_str(),
                    "location changes preserve the complete original Markdown",
                );
                artifact_panel::close(app, window);
                true
            }),
        ),
    ];
    run_stages(stages);
}
