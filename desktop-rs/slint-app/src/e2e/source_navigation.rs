//! --check source-navigation. Measure a single input through the first
//! painted frame containing the selected bytes in the actual source or diff.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use i_slint_backend_testing::{ElementHandle, ElementQuery};
use i_slint_core::accessibility::AccessibleStringProperty;
use i_slint_core::item_tree::{ItemRc, ParentItemTraversalMode};
use i_slint_core::items::{Clip, TextCursorAffinity, TextInput};
use i_slint_core::window::WindowInner;
use serde_json::json;
use slint::platform::Key;
use slint::{ComponentHandle, Model, ModelRc, VecModel};

use super::{Rect, Stage, check, rect, run_stages, shot, within};
use crate::{App, AppWindow, ArtifactPanelBridge, MessageBlock, artifact_panel, headless, perf};

const QUERY: &str = "kål";
const MATCH: &str = "KÅL";

fn revision(tag: &str) -> String {
    // The common prefix is omitted from this large diff. Both sides include
    // a line much taller than a viewport, with the hit near its far end.
    let mut body = "omitted header\r\n\r\n".to_owned();
    for n in 0..520 {
        let count = match n {
            65 => 12,
            463 if tag == "code" => 290,
            463 => 720,
            _ => n % 6,
        };
        body.push_str(&format!("{tag} {n} {} ", "π 🌒 e\u{301} ".repeat(count)));
        if matches!(n, 65 | 463) {
            body.push_str(&format!("{MATCH} {tag} {n}"));
        }
        body.push_str("\r\n");
    }
    body
}

fn element(window: &AppWindow, id: &str) -> Option<ElementHandle> {
    let id = id.to_owned();
    ElementQuery::from_root(window)
        .match_predicate(move |e| {
            e.accessible_id().as_deref() == Some(id.as_str())
                && e.size().width > 0.0
                && e.size().height > 0.0
        })
        .find_first()
}

fn activate(window: &AppWindow, id: &str) {
    element(window, id)
        .unwrap_or_else(|| panic!("missing {id}"))
        .invoke_accessible_default_action();
}

fn input(window: &AppWindow, id: &str) -> Option<ItemRc> {
    fn find(item: ItemRc, id: &str) -> Option<ItemRc> {
        if item
            .accessible_string_property(AccessibleStringProperty::Id)
            .as_deref()
            == Some(id)
            && item.is_visible()
        {
            return Some(item);
        }
        let mut child = item.first_child();
        while let Some(current) = child {
            child = current.next_sibling();
            if let Some(found) = find(current, id) {
                return Some(found);
            }
        }
        None
    }
    find(
        ItemRc::new_root(WindowInner::from_pub(window.window()).component()),
        id,
    )
}

#[derive(Clone, Copy, Debug)]
struct Destination {
    diff: bool,
    row: i32,
    at: usize,
}

impl Destination {
    // Derive the expected range independently from the displayed fixture.
    fn nth(b: &ArtifactPanelBridge<'_>, index: usize) -> Self {
        if b.get_tab() == "diff" {
            let (row, at) = b
                .get_version_diff_lines()
                .iter()
                .enumerate()
                .filter_map(|(row, line)| Some((row, line.text.find(MATCH)?)))
                .nth(index)
                .expect("fixture diff hit");
            Self {
                diff: true,
                row: row as i32,
                at,
            }
        } else {
            let text = b.get_edit_text();
            let (at, _) = text
                .match_indices(MATCH)
                .nth(index)
                .expect("fixture source hit");
            let row = text.as_str()[..at]
                .bytes()
                .filter(|&ch| ch == b'\n')
                .count();
            Self {
                diff: false,
                row: row as i32,
                at,
            }
        }
    }

    fn position(self, window: &AppWindow, selected: bool) -> Option<Rect> {
        let (viewport, id) = if self.diff {
            (
                "reader-diff-viewport",
                format!("reader-diff-row:{}", self.row),
            )
        } else {
            ("reader-source-viewport", "block-view-code".to_owned())
        };
        let item = input(window, &id)?;
        let text = item.downcast::<TextInput>()?;
        let text = text.as_pin_ref();
        let end = self.at + MATCH.len();
        if text.text().get(self.at..end)? != MATCH
            || (selected && text.selection_anchor_and_cursor() != (self.at, end))
        {
            return None;
        }
        let adapter = item.window_adapter()?;
        let caret = |at, affinity| {
            adapter
                .renderer()
                .text_input_cursor_rect_for_byte_offset(text, &item, at, affinity)
        };
        let first = caret(self.at, TextCursorAffinity::NextCharacter);
        let last = caret(end, TextCursorAffinity::PreviousCharacter);
        let pos = item.map_to_window(item.geometry().origin);
        let (x, y) = (pos.x + first.origin.x, pos.y + first.origin.y);
        let (w, h) = (last.origin.x - first.origin.x, first.size.height);
        let word = (x, y, w, h);
        if w <= 0. || h <= 0. || !within(&word, &rect(&element(window, viewport)?)) {
            return None;
        }
        let mut ancestor = item.parent_item(ParentItemTraversalMode::StopAtPopups);
        while let Some(parent) = ancestor {
            if parent
                .downcast::<Clip>()
                .is_some_and(|clip| clip.as_pin_ref().clip())
            {
                let g = parent.geometry();
                let p = parent.map_to_window(g.origin);
                if !within(&word, &(p.x, p.y, g.size.width, g.size.height)) {
                    return None;
                }
            }
            ancestor = parent.parent_item(ParentItemTraversalMode::StopAtPopups);
        }
        // Compensate for has_text_contrast's viewport padding to check only
        // this word's pixels. A painted toolbar or an adjacent row won't do.
        (!selected
            || headless::has_text_contrast(
                (x - 16., y - 8., w + 40., h + 16.),
                window.window().scale_factor(),
            ))
        .then_some(word)
    }
}

fn query(text: &str) {
    headless::press_with(&[Key::Control], "a");
    headless::type_text(text);
}

#[derive(Clone, Copy)]
enum Action {
    Click,
    Return,
    ShiftReturn,
    Previous,
    Next,
    PendingLast,
    PendingFirst,
}

fn jump(case: &'static str, index: usize, count: usize, action: Action) -> Stage {
    let mut destination: Option<Destination> = None;
    let frame = Rc::new(Cell::<Option<(Duration, Rect)>>::new(None));
    (
        case,
        Box::new(move |_, window, elapsed| {
            let b = window.global::<ArtifactPanelBridge>();
            if let Some(want) = destination {
                if frame.get().is_none() && elapsed < Duration::from_secs(9) {
                    return false;
                }
                headless::after_draw(None);
                let Some((time, bounds)) = frame.get() else {
                    check(
                        false,
                        &format!(
                            "{case} missed {want:?}, selected={} target={} bytes={}..{} busy={} typing={}",
                            b.get_reader_selected(),
                            b.get_reader_target(),
                            b.get_reader_start(),
                            b.get_reader_end(),
                            b.get_reader_busy(),
                            b.get_reader_typing()
                        ),
                    );
                    return true;
                };
                let rows = b.get_reader_results();
                let target = if want.diff { want.row } else { 0 };
                check(
                    b.get_reader_typing()
                        && !b.get_reader_busy()
                        && b.get_reader_enter() == 0
                        && b.get_reader_selected() == index as i32
                        && b.get_reader_line() == want.row
                        && b.get_reader_target() == target
                        && b.get_reader_start() == want.at as i32
                        && b.get_reader_end() == (want.at + MATCH.len()) as i32
                        && rows.row_count() == count
                        && rows
                            .row_data(index)
                            .is_some_and(|label| label.contains(MATCH))
                        && want.position(window, true).is_some(),
                    &format!(
                        "{case} holds the exact UTF-8 selection in view with focus still in Find"
                    ),
                );
                let sample = json!({
                    "case": case, "ms": perf::ms(time), "bounds": bounds,
                    "row": want.row, "index": index, "results": count, "zoom": b.get_zoom(),
                });
                println!("perf source_navigation {sample}");
                return true;
            }
            if !b.get_reader_typing() {
                return false;
            }
            let click = if matches!(action, Action::Click) {
                let Some(choice) = element(window, &format!("artifact-reader-choice:{index}"))
                else {
                    return false;
                };
                Some(rect(&choice))
            } else {
                None
            };
            let want = Destination::nth(&b, index);
            check(
                want.position(window, false).is_none(),
                &format!("{case} starts offscreen"),
            );
            let start = Instant::now();
            match action {
                Action::Click => {
                    let (x, y, w, h) = click.unwrap();
                    headless::click(x + w / 2., y + h / 2.);
                }
                Action::Return => headless::press(Key::Return),
                Action::ShiftReturn => headless::press_with(&[Key::Shift], Key::Return),
                Action::Previous => activate(window, "artifact-reader-previous"),
                Action::Next => activate(window, "artifact-reader-next"),
                Action::PendingLast | Action::PendingFirst => {
                    query(QUERY);
                    headless::press(Key::Return);
                    headless::press_with(&[Key::Shift], Key::Return);
                    let first = matches!(action, Action::PendingFirst);
                    if first {
                        activate(window, "artifact-reader-next");
                    }
                    check(
                        b.get_reader_busy() && b.get_reader_enter() == if first { 1 } else { -1 },
                        "the latest direction wins while scanning",
                    );
                }
            }
            destination = Some(want);
            let seen = frame.clone();
            headless::after_draw(Some(Box::new(move || {
                // Timestamp the draw before probing the tree, outside the stage poll.
                let at = start.elapsed();
                if seen.get().is_some() {
                    return;
                }
                let Some(window) = crate::window() else {
                    return;
                };
                let b = window.global::<ArtifactPanelBridge>();
                if !b.get_reader_busy()
                    && b.get_reader_selected() == index as i32
                    && let Some(bounds) = want.position(&window, true)
                {
                    seen.set(Some((at, bounds)));
                }
            })));
            false
        }),
    )
}

fn step(
    name: &'static str,
    action: impl Fn(&App, &AppWindow, &ArtifactPanelBridge<'_>) -> bool + 'static,
) -> Stage {
    (
        name,
        Box::new(move |app, window, _| {
            action(app, window, &window.global::<ArtifactPanelBridge>())
        }),
    )
}

fn retired(b: &ArtifactPanelBridge<'_>) -> bool {
    !b.get_reader_active()
        && !b.get_reader_typing()
        && !b.get_reader_busy()
        && !b.get_reader_unavailable()
        && b.get_reader_enter() == 0
        && b.get_reader_text().is_empty()
        && b.get_reader_results().row_count() == 0
        && b.get_reader_selected() == -1
        && b.get_reader_target() == -1
        && b.get_reader_line() == -1
        && b.get_reader_lines() == 0
        && b.get_reader_start() == -1
        && b.get_reader_end() == -1
}

fn open(window: &AppWindow, b: &ArtifactPanelBridge<'_>) {
    window.invoke_focus_artifact_panel();
    headless::press_with(&[Key::Control], "f");
    check(
        b.get_reader_active()
            && b.get_reader_plain()
            && !b.get_reader_busy()
            && b.get_reader_results().row_count() == 0
            && !window.get_switcher_open(),
        "Ctrl+F opens Find with no eager results",
    );
}

fn write(b: &ArtifactPanelBridge<'_>, tag: &str) {
    b.invoke_toggle_edit();
    b.set_edit_text(revision(tag).into());
    b.invoke_edit_changed(b.get_edit_text());
    b.invoke_toggle_edit();
}

fn pending(b: &ArtifactPanelBridge<'_>) {
    query(QUERY);
    headless::press(Key::Return);
    check(
        b.get_reader_busy() && b.get_reader_enter() == 1,
        "Return is queued before replacement",
    );
}

pub(super) fn run(out: String) {
    let source_out = out.clone();
    run_stages(vec![
        step("open code", |app, window, b| {
            if app.engine.borrow().connection_state() != "live" {
                return false;
            }
            let block = MessageBlock {
                kind: "code".into(),
                text: revision("code").into(),
                ..Default::default()
            };
            artifact_panel::show_block(app, window, block, Default::default(), ModelRc::default());
            check(retired(b) && b.get_wrap(), "opening code starts no search");
            true
        }),
        step("keyboard Find", |_, window, b| {
            if element(window, "block-view-code").is_none() {
                return false;
            }
            open(window, b);
            true
        }),
        step("type and correct query", |_, _, b| {
            if !b.get_reader_typing() {
                return false;
            }
            headless::type_text("kålb1");
            headless::press(Key::Backspace);
            headless::press(Key::Backspace);
            check(
                b.get_reader_text() == QUERY,
                "typed letters, digits and Backspace stay in Find",
            );
            true
        }),
        jump("code-click-wrapped", 1, 2, Action::Click),
        step("zoom code", move |_, _, b| {
            shot(&source_out, "source-wrapped");
            b.invoke_zoom_in();
            true
        }),
        step("unwrap code", |_, window, b| {
            if Destination::nth(b, 1).position(window, true).is_none() {
                return false;
            }
            check(b.get_zoom() > 1., "zoom reflows around the same selection");
            activate(window, "block-view-wrap");
            true
        }),
        step("horizontal reveal", |_, window, b| {
            if Destination::nth(b, 1).position(window, true).is_none() {
                return false;
            }
            let view = rect(&element(window, "reader-source-viewport").unwrap());
            let body = rect(&element(window, "block-view-code").unwrap());
            check(
                !b.get_wrap() && body.0 < view.0 - view.2,
                "the match survived a multi-screen horizontal scroll",
            );
            true
        }),
        jump("code-return-wrap", 0, 2, Action::Return),
        jump("code-previous", 1, 2, Action::Previous),
        jump("code-next", 0, 2, Action::Next),
        jump("code-queued-back", 1, 2, Action::PendingLast),
        step("close only Find", |_, _, b| {
            headless::press(Key::Escape);
            check(
                retired(b)
                    && b.get_open()
                    && b.get_cursor_offset() == 0
                    && !b.get_wrap()
                    && b.get_zoom() > 1.
                    && b.get_edit_text().as_str() == revision("code"),
                "Escape preserves the zoomed source",
            );
            true
        }),
        step("reopen with header", |_, window, b| {
            check(
                input(window, "block-view-code")
                    .and_then(|item| item.downcast::<TextInput>())
                    .is_some_and(|field| !field.as_pin_ref().has_selection()),
                "Escape also clears the native Find selection",
            );
            activate(window, "artifact-reader-open");
            check(b.get_reader_active(), "one accessible action reopens Find");
            true
        }),
        step("clear while busy", |_, _, b| {
            if !b.get_reader_typing() {
                return false;
            }
            pending(b);
            headless::press_with(&[Key::Control], "a");
            headless::press(Key::Backspace);
            check(
                b.get_reader_active()
                    && b.get_reader_text().is_empty()
                    && !b.get_reader_busy()
                    && b.get_reader_enter() == 0,
                "clearing the field immediately cancels a queued jump",
            );
            true
        }),
        step("replace during scan", |app, window, b| {
            if !b.get_reader_typing() {
                return false;
            }
            check(
                b.get_reader_selected() == -1 && b.get_reader_results().row_count() == 0,
                "the cleared field stays empty",
            );
            pending(b);
            let block = MessageBlock {
                kind: "heading".into(),
                level: 1,
                text: "Preview".into(),
                ..Default::default()
            };
            artifact_panel::show_report(
                app,
                window,
                "",
                "Revisions",
                "",
                "document",
                false,
                false,
                0,
                ModelRc::new(VecModel::from(vec![block])),
                &revision("old"),
            );
            b.set_toolbar_expanded(true);
            b.set_wrap(true);
            true
        }),
        step("open raw source", |_, window, b| {
            check(
                retired(b) && b.get_tab() == "preview",
                "no queued result reached the replacement report",
            );
            activate(window, "artifact-tab-source");
            true
        }),
        step("Find from selectable text", |_, window, b| {
            let Some(view) = element(window, "reader-source-viewport") else {
                return false;
            };
            let (x, y, _, _) = rect(&view);
            headless::click(x + 35., y + 24.);
            headless::press_with(&[Key::Control], "f");
            check(
                b.get_reader_active()
                    && b.get_reader_kind() == "source"
                    && !window.get_switcher_open()
                    && !crate::find_view::focused(window),
                "Ctrl+F in the read-only input goes to Source",
            );
            true
        }),
        step("query raw source", |_, _, b| {
            if !b.get_reader_typing() {
                return false;
            }
            query(QUERY);
            true
        }),
        jump("source-click", 0, 2, Action::Click),
        step("enter Edit", |_, window, b| {
            activate(window, "artifact-panel-edit-toggle");
            check(
                retired(b) && b.get_editing(),
                "editing retires the source search",
            );
            true
        }),
        step("edit without taking Ctrl+F", |_, window, b| {
            let item = input(window, "block-view-code").unwrap();
            let field = item.downcast::<TextInput>().unwrap();
            check(
                !field.as_pin_ref().has_selection(),
                "entering Edit removes the Find selection",
            );
            let (x, y, _, _) = rect(&element(window, "reader-source-viewport").unwrap());
            headless::click(x + 35., y + 35.);
            headless::press_with(&[Key::Control], "f");
            check(
                field.as_pin_ref().has_focus()
                    && retired(b)
                    && !window.get_switcher_open()
                    && !crate::find_view::focused(window)
                    && element(window, "artifact-reader-open").is_none(),
                "the focused editor keeps Ctrl+F",
            );
            headless::type_text("x");
            check(
                b.get_dirty() && b.get_edit_text().len() == b.get_source_text().len() + 1,
                "typing in Edit inserts one byte without overwriting the earlier match",
            );
            b.set_edit_text(revision("draft").into());
            b.invoke_edit_changed(b.get_edit_text());
            b.invoke_toggle_edit();
            open(window, b);
            true
        }),
        jump("unsaved-source", 1, 2, Action::PendingLast),
        step("switch to version diff", |_, window, b| {
            check(
                b.get_reader_results()
                    .row_data(1)
                    .is_some_and(|label| label.contains("draft 463")),
                "Find searches the exact unsaved buffer",
            );
            pending(b);
            activate(window, "artifact-tab-diff");
            check(
                retired(b)
                    && b.get_dirty()
                    && b.get_edit_text().as_str() == revision("draft")
                    && b.get_source_text().as_str() == revision("old"),
                "switching views leaves both revisions intact",
            );
            open(window, b);
            true
        }),
        step("search omitted context", |_, _, b| {
            if !b.get_reader_typing() {
                return false;
            }
            query("omitted");
            headless::press(Key::Return);
            true
        }),
        step("search the displayed diff", |_, _, b| {
            if b.get_reader_busy() {
                return false;
            }
            check(
                b.get_reader_enter() == 0
                    && b.get_reader_results().row_count() == 0
                    && b.get_reader_selected() == -1,
                "the missing context is not a match",
            );
            query(QUERY);
            true
        }),
        jump("diff-click-added", 3, 4, Action::Click),
        step("zoom diff", move |_, window, b| {
            let row = format!("reader-diff-row:{}", b.get_reader_target());
            let Some(line) = element(window, &row).as_ref().map(rect) else {
                return false;
            };
            let Some(view) = element(window, "reader-diff-viewport").as_ref().map(rect) else {
                return false;
            };
            check(
                line.3 > view.3
                    && line.1 < view.1
                    && b.get_reader_results()
                        .row_data(3)
                        .is_some_and(|label| label.contains(": + …")),
                "the added line starts above the viewport and keeps its sign in the excerpt",
            );
            shot(&out, "source-diff-added");
            b.invoke_zoom_in();
            true
        }),
        step("diff still in view", |_, window, b| {
            Destination::nth(b, 3).position(window, true).is_some()
        }),
        jump("diff-shift-return", 2, 4, Action::ShiftReturn),
        jump("diff-queued-next", 0, 4, Action::PendingFirst),
        jump("diff-removed", 1, 4, Action::Return),
        step("keep a draft of a block", |_, window, b| {
            check(
                b.get_dirty() && b.get_export_text().as_str() == revision("draft"),
                "searching a removal does not change the exported draft",
            );
            b.invoke_step_version(-1);
            check(
                b.get_dirty()
                    && b.get_edit_text().as_str() == revision("draft")
                    && b.get_source_text().as_str() == revision("old"),
                "nobody keeps versions of a block, and what is written there stays",
            );
            window.invoke_focus_artifact_panel();
            headless::press_with(&[Key::Control], "f");
            true
        }),
        step("another draft during scan", |_, window, b| {
            if !b.get_reader_typing() {
                return false;
            }
            // A different draft gives exactly as many rows. The search of
            // the one before must still end.
            let count = b.get_version_diff_lines().row_count();
            pending(b);
            write(b, "other");
            activate(window, "artifact-tab-diff");
            check(
                retired(b) && count > 0 && b.get_version_diff_lines().row_count() == count,
                "a new draft retires a pending search even at the same row count",
            );
            open(window, b);
            true
        }),
        jump("diff-other-draft", 3, 4, Action::PendingLast),
        step("revert during scan", |_, _, b| {
            if !b.get_reader_typing() {
                return false;
            }
            check(
                b.get_reader_results()
                    .row_data(3)
                    .is_some_and(|label| label.contains("other 463")),
                "the new comparison owns its own text and results",
            );
            pending(b);
            b.invoke_revert_edit();
            check(
                retired(b)
                    && !b.get_dirty()
                    && b.get_edit_text().as_str() == revision("old")
                    && b.get_tab() != "diff"
                    && b.get_version_diff_lines().row_count() == 0,
                "without a draft there is nothing to compare",
            );
            true
        }),
        step("no empty diff", |_, window, b| {
            check(
                element(window, "artifact-tab-diff").is_none(),
                "the text that nobody changed offers no differences",
            );
            write(b, "draft");
            true
        }),
        step("save a block", |_, window, b| {
            if element(window, "artifact-panel-save-edit").is_none() {
                return false;
            }
            b.invoke_save_edit();
            check(
                !b.get_dirty()
                    && !b.get_editing()
                    && b.get_source_text().as_str() == revision("draft")
                    && b.get_code_block().text == b.get_source_text()
                    && b.get_export_text() == b.get_source_text(),
                "what was written in it is the block now",
            );
            check(
                element(window, "artifact-tab-diff").is_none(),
                "and there is nothing to compare it with",
            );
            write(b, "other");
            true
        }),
        step("compare again", |_, window, b| {
            if element(window, "artifact-tab-diff").is_none() {
                return false;
            }
            activate(window, "artifact-tab-diff");
            open(window, b);
            true
        }),
        step("leave canvas during scan", |_, _, b| {
            if !b.get_reader_typing() {
                return false;
            }
            pending(b);
            b.set_aux_tab("diffs".into());
            b.invoke_aux_tab_changed("diffs".into());
            check(
                retired(b) && b.get_aux_tab() == "diffs",
                "workspace diffs have no version search",
            );
            true
        }),
        step("restore diff", |_, window, b| {
            activate(window, "aux-tab-canvas");
            open(window, b);
            true
        }),
        step("close during scan", |app, window, b| {
            if !b.get_reader_typing() {
                return false;
            }
            pending(b);
            artifact_panel::close(app, window);
            true
        }),
        step("closed", |_, window, b| {
            check(
                !b.get_open() && retired(b) && element(window, "artifact-reader-query").is_none(),
                "closing while busy drops the search and its selection",
            );
            true
        }),
    ]);
}
