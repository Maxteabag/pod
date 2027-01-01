//! What changed between two versions of a text, or since the person began to
//! write in it.

use std::cell::RefCell;
use std::sync::Arc;

use clarp_presenter::history::clash::{Beside, beside};
use clarp_presenter::history::{Compared, compared};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use super::history::{self, Against};
use super::{compute_unified_diff, reader};
use crate::{App, AppWindow, ArtifactPanelBridge, PanelDiffLine, PanelSideLine};

/// The differences are replaced as a whole. Find shares these rows, so that
/// opening it never walks a model on the window's thread.
pub(super) struct DiffRows(pub Arc<Vec<PanelDiffLine>>);

impl Model for DiffRows {
    type Data = PanelDiffLine;

    fn row_count(&self) -> usize {
        self.0.len()
    }

    fn row_data(&self, row: usize) -> Option<Self::Data> {
        self.0.get(row).cloned()
    }

    fn model_tracker(&self) -> &dyn slint::ModelTracker {
        &()
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// What is drawn already.
#[derive(PartialEq)]
struct Held {
    what: Compared,
    before: SharedString,
    after: SharedString,
    clash: bool,
}

thread_local! {
    static HELD: RefCell<Option<Held>> = const { RefCell::new(None) };
}

fn say(bridge: &ArtifactPanelBridge<'_>, about: &str, stats: &str) {
    bridge.set_version_diff_about(about.into());
    bridge.set_version_diff_stats(stats.into());
}

fn clear(bridge: &ArtifactPanelBridge<'_>) {
    HELD.take();
    if bridge.get_version_diff_lines().row_count() != 0 {
        bridge.set_version_diff_lines(ModelRc::default());
    }
    if bridge.get_version_sides().row_count() != 0 {
        bridge.set_version_sides(ModelRc::default());
    }
    say(bridge, "", "");
}

/// Draws them while they are on screen: nothing is compared for anybody who
/// reads something else.
pub(super) fn show(app: &App, window: &AppWindow) {
    let bridge = window.global::<ArtifactPanelBridge>();
    if !bridge.get_open() || !bridge.get_showing_diff() {
        return clear(&bridge);
    }
    let after = if bridge.get_dirty() { bridge.get_edit_text() } else { bridge.get_source_text() };
    match history::against(app, window) {
        Against::Says(text) => {
            clear(&bridge);
            say(&bridge, &text, "");
        }
        Against::Text(what, before) => {
            let held = Held { what, before, after, clash: history::is_clash() };
            if HELD.with_borrow(|last| last.as_ref() == Some(&held)) {
                return;
            }
            let (lines, added, removed) = lines(&held.before, &held.after);
            let (about, stats) = compared(what, added, removed);
            bridge.set_version_diff_lines(if lines.is_empty() { ModelRc::default() } else { ModelRc::new(DiffRows(Arc::new(lines))) });
            // Both stand beside each other while the person has to choose.
            let sides = if held.clash { sides(&held.after, &held.before) } else { Vec::new() };
            bridge.set_version_sides(if sides.is_empty() { ModelRc::default() } else { ModelRc::new(VecModel::from(sides)) });
            say(&bridge, &about, &stats);
            HELD.set(Some(held));
        }
    }
    reader::sync(&bridge);
}

fn lines(before: &str, after: &str) -> (Vec<PanelDiffLine>, usize, usize) {
    let (lines, added, removed) = compute_unified_diff(before, after);
    let line = |line: super::DiffLine| PanelDiffLine { kind: line.kind.into(), line_no: line.line_no.into(), text: line.text.into() };
    (lines.into_iter().map(line).collect(), added, removed)
}

fn sides(mine: &str, theirs: &str) -> Vec<PanelSideLine> {
    let line = |line: Beside| match line {
        Beside::Gap => PanelSideLine { gap: true, ..Default::default() },
        Beside::Same(text) => {
            let text = SharedString::from(text);
            PanelSideLine { mine: text.clone(), theirs: text, has_mine: true, has_theirs: true, ..Default::default() }
        }
        Beside::Apart { mine, theirs } => PanelSideLine {
            apart: true,
            has_mine: mine.is_some(),
            has_theirs: theirs.is_some(),
            mine: mine.unwrap_or_default().into(),
            theirs: theirs.unwrap_or_default().into(),
            ..Default::default()
        },
    };
    beside(mine, theirs).into_iter().map(line).collect()
}

/// Shows the differences, or the text again. False where there are none.
pub(super) fn toggle(window: &AppWindow) -> bool {
    let bridge = window.global::<ArtifactPanelBridge>();
    let code = bridge.get_mode() == "code";
    if bridge.get_mode() == "list" || !(code || bridge.get_has_source()) {
        return false;
    }
    let to = match bridge.get_tab().as_str() {
        "diff" if code => "source",
        "diff" => "preview",
        _ if bridge.get_dirty() || bridge.get_version_older() => "diff",
        _ => return false,
    };
    bridge.set_tab(to.into());
    bridge.invoke_tab_changed(to.into());
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_reads_the_rows_that_are_drawn() {
        let (rows, added, removed) = lines("Two herons\nOne boat\n", "Two herons\nThree boats\n");
        assert_eq!((added, removed), (1, 1));
        let model = ModelRc::new(DiffRows(Arc::new(rows)));
        let shared = model.as_any().downcast_ref::<DiffRows>().unwrap().0.clone();
        let drawn: Vec<_> = model.iter().collect();
        assert_eq!(drawn, *shared);
        let changed: Vec<_> = drawn.iter().filter(|row| row.kind != "ctx" && row.kind != "hunk").map(|row| (row.kind.as_str(), row.text.as_str())).collect();
        assert!(changed.iter().any(|(kind, text)| *kind == "add" && text.contains("Three boats")), "{changed:?}");
        assert!(changed.iter().any(|(kind, text)| *kind == "del" && text.contains("One boat")), "{changed:?}");
        assert!(lines("The same\n", "The same\n").0.is_empty());
    }
}
