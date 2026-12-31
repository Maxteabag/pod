//! `--check codeblocks --out DIR`: a code block has a header row over its
//! code with its language's name and Copy and Expand icons; the copy puts
//! the code on the clipboard and the icon says Copied, then Copy code
//! again. Expand opens a viewer alongside the chat. Wrap, copy, close,
//! Escape and large table expansion work there. With hints hidden, the
//! keyboard can return to chat and open the folded editor beside the code.
//! Use CLARP_CHECK_THEME to override Paper. Needs the fake Host.

mod focus;

use clarp_core::chat_key::Session;
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use serde_json::json;
use slint::ComponentHandle;

use super::{Stage, check, control, run_stages, shot};
use crate::headless;

const CODE: &str = "def summarize(rows):\n    totals = {row[\"team\"]: sum(r[\"hours\"] for r in rows if r[\"team\"] == row[\"team\"]) for row in rows}\n    return sorted(totals.items(), key=lambda item: item[1], reverse=True)\n\nprint(summarize(load(\"hours.csv\")))";

fn element(id: &str) -> Option<i_slint_backend_testing::ElementHandle> {
    use i_slint_backend_testing::ElementQuery;
    let window = crate::window()?;
    let id = id.to_owned();
    ElementQuery::from_root(&window)
        .match_predicate(move |e| e.accessible_id().is_some_and(|a| a == id.as_str()) && e.size().width > 0.0 && e.size().height > 0.0)
        .find_first()
}

fn press(id: &str) -> bool {
    element(id).map(|e| e.invoke_accessible_default_action()).is_some()
}

fn label(id: &str) -> String {
    element(id).and_then(|e| e.accessible_label()).map(|l| l.to_string()).unwrap_or_default()
}

fn clipboard() -> String {
    std::env::var_os("CLARP_TEST_CLIPBOARD").and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default()
}

fn scroll_source(x: f32, y: f32, delta: f32) {
    use slint::platform::Key;
    headless::hold(Key::Shift);
    headless::wheel(x + 24., y + 12., delta);
    headless::release(Key::Shift);
}

fn code_bounds(window: &crate::AppWindow, scene: &str, id: &str) {
    let Some(input) = element(id) else {
        check(false, "missing code input");
        return;
    };
    let (x, y, width, height) = super::rect(&input);
    let frame = if id == "code-input" { "code-block" } else { "reader-source-viewport" };
    let Some(view) = element(frame) else {
        check(false, "missing source viewport");
        return;
    };
    let (left, top, w, h) = super::rect(&view);
    let scale = window.window().scale_factor();
    let bounds = [x.max(left), y.max(top), (x + width).min(left + w), (y + height).min(top + h)]
        .map(|v| (v * scale).round() as i32);
    check(bounds[0] < bounds[2] && bounds[1] < bounds[3],
        &format!("visible code {scene} {bounds:?} at {scale}x"));
}

pub(super) fn codeblocks_check(out: String) {
    let theme = std::env::var("CLARP_CHECK_THEME").unwrap_or_else(|_| "paper".to_owned());
    let header = (0..9).map(|i| format!("Column {i}")).collect::<Vec<_>>();
    let mut table = format!("| {} |\n|{}\n", header.join(" | "), "---|".repeat(9));
    for row in 0..4 {
        let cells: Vec<String> = (0..9).map(|c| format!("value {row}.{c} here")).collect();
        table.push_str(&format!("| {} |\n", cells.join(" | ")));
    }
    let turns = json!({"session": "rachel", "turns": [
        {"id": "q1", "role": "user", "text": "Which team logged the most hours?"},
        {"id": "a1", "role": "assistant", "text": format!("This sums the hours per team:\n\n```python\n{CODE}\n```\n\nRun it next to the export.")},
        {"id": "q2", "role": "user", "text": "And the whole sheet?"},
        {"id": "a2", "role": "assistant", "text": format!("Here it is:\n\n{table}")},
    ]});
    let since: Rc<Cell<Option<Instant>>> = Rc::new(Cell::new(None));
    let settled = move |since: &Cell<Option<Instant>>, wait: u64| {
        let at = *since.get().get_or_insert_with(Instant::now);
        since.set(Some(at));
        if at.elapsed() < Duration::from_millis(wait) {
            return false;
        }
        since.set(None);
        true
    };
    let (o1, o2, o3, o4, o5) = (out.clone(), out.clone(), out.clone(), out.clone(), out.clone());
    let (s1, s2, s3, s4, s5, s6) = (since.clone(), since.clone(), since.clone(), since.clone(), since.clone(), since);
    let expected_theme = theme.clone();
    let copied_paint = Rc::new(Cell::new(false));
    let painted = copied_paint.clone();
    let selected = out.clone();
    let scrolled = out.clone();
    let origin = Rc::new(Cell::new(None));
    let start = origin.clone();
    let moved = origin.clone();
    let mut stages: Vec<Stage> = vec![
        ("live", Box::new(move |app, _, _| {
            // Replacing the history before the initial request returns can
            // race the original snapshot against the new set of turns.
            let ready = app.engine.borrow().conversation("rachel")
                .is_some_and(|c| !c.loading() && !c.rows().is_empty());
            if !ready || app.engine.borrow().connection_state() != "live" {
                return false;
            }
            app.engine.borrow_mut().set_reading_theme(&theme);
            check(control("/__control/turns", &turns).is_ok(), "the Host takes the chat with code and a wide table");
            app.engine.borrow_mut().select(&Session::new("rachel"));
            crate::pump();
            true
        })),
        ("drawn", Box::new(move |app, window, _| {
            let loaded = app.engine.borrow().conversation("rachel").is_some_and(|c| !c.loading() && c.rows().iter().any(|r| r.id.as_str() == "a2"));
            if !loaded || element("code-copy").is_none() || !settled(&s1, 800) {
                return false;
            }
            check(label("code-block") == "Python", &format!("the code's line names its language: {:?}", label("code-block")));
            check(element("code-expand").is_some(), "the code's header has an Expand icon");
            check(element("table-expand").is_some(), "the table wider than the chat has an expand icon");
            super::gallery::verify_theme("code header", &expected_theme);
            if let Ok(requested) = std::env::var("CLARP_LANGUAGE")
                && clarp_core::i18n::LANGUAGES.iter().any(|language| language.tag == requested)
            {
                let active = clarp_core::i18n::current();
                check(active == requested, &format!("code locale {requested} active {active}"));
            }
            code_bounds(window, "codeblocks-01-header", "code-input");
            let Some(copy) = element("code-copy") else { return false };
            let area = super::rect(&copy);
            let scale = window.window().scale_factor();
            let [x, y, w, h] = [area.0, area.1, area.2, area.3].map(|v| (v * scale).round() as i32);
            println!("copy target {x} {y} {w} {h}");
            let before = headless::frame_ink(area, scale);
            shot(&o1, "codeblocks-01-header");
            check(press("code-copy"), "the code's copy icon is pressed");
            check(clipboard() == CODE, &format!("its copy puts the code on the clipboard: {:?}", clipboard()));
            check(label("code-copy") == clarp_core::i18n::translate("", "Copied", "", None, &[]), &format!("the icon says Copied: {:?}", label("code-copy")));
            // The label changes synchronously. The checkmark first becomes
            // visible on a later paint, before the confirmation timer expires.
            let output = o1.clone();
            let done = painted.clone();
            headless::after_draw(Some(Box::new(move || {
                if done.get() || label("code-copy") != clarp_core::i18n::translate("", "Copied", "", None, &[]) {
                    return;
                }
                let ink = headless::frame_ink(area, scale);
                if ink != before && ink.iter().any(|&v| v > 32) {
                    shot(&output, "codeblocks-01-copied");
                    done.set(true);
                }
            })));
            true
        })),
        ("copy again", Box::new(move |_, _, _| {
            if !settled(&s2, 1800) {
                return false;
            }
            headless::after_draw(None);
            check(copied_paint.get(), "the copy icon visibly changes while the confirmation is active");
            check(label("code-copy") == clarp_core::i18n::translate("", "Copy code", "", None, &[]), &format!("after a moment it says Copy code again: {:?}", label("code-copy")));
            let Some(input) = element("code-input") else { return false };
            let Some(frame) = element("code-block") else { return false };
            let (x, y, width, _) = super::rect(&input);
            if width > frame.size().width {
                start.set(Some((x, y)));
                scroll_source(x, y, -120.);
            }
            true
        })),
        ("pan the long source line", Box::new(move |_, window, elapsed| {
            let Some((x, y)) = moved.get() else { return true };
            if elapsed < Duration::from_millis(350) { return false; }
            let Some(input) = element("code-input") else { return false };
            let (left, top, _, _) = super::rect(&input);
            check(left < x - 1. && (top - y).abs() < 1.,
                &format!("Shift+wheel moves only the code horizontally from {x},{y} to {left},{top}"));
            code_bounds(window, "codeblocks-01-panned", "code-input");
            shot(&scrolled, "codeblocks-01-panned");
            scroll_source(x, y, 120.);
            headless::pointer_exit();
            true
        })),
        ("return to the first code column", Box::new(move |_, _, elapsed| {
            if let Some((x, y)) = origin.get() {
                if elapsed < Duration::from_millis(350) { return false; }
                let Some(input) = element("code-input") else { return false };
                let (left, top, _, _) = super::rect(&input);
                check((left - x).abs() < 1. && (top - y).abs() < 1.,
                    "reverse Shift+wheel restores the original code position");
            }
            check(press("code-expand"), "the code's Expand icon is pressed");
            true
        })),
        ("code viewer", Box::new(move |_, window, _| {
            if window.get_overlay() != crate::block_view::OVERLAY || !settled(&s3, 400) {
                return false;
            }
            check(element("block-view-code").is_some(), "Expand opened the code over the window");
            check(element("block-view-wrap").and_then(|e| e.accessible_checked()) == Some(true), "it is wrapped");
            code_bounds(window, "codeblocks-02-viewer-wrapped", "block-view-code");
            shot(&o2, "codeblocks-02-viewer-wrapped");
            check(press("block-view-wrap"), "the wrap icon is pressed");
            true
        })),
        ("unwrapped", Box::new(move |_, window, _| {
            if !settled(&s4, 300) {
                return false;
            }
            check(element("block-view-wrap").and_then(|e| e.accessible_checked()) == Some(false), "the wrap icon turns wrapping off");
            code_bounds(window, "codeblocks-02-viewer-unwrapped", "block-view-code");
            shot(&o3, "codeblocks-02-viewer-unwrapped");
            headless::press(slint::platform::Key::Escape);
            true
        })),
        ("closed", Box::new(|_, window, _| {
            if !window.get_overlay().is_empty() {
                return false;
            }
            check(true, "Escape closes the viewer");
            let Some(input) = element("code-input") else { return false };
            check(input.size().width > 0. && input.size().height > 0., "the code block renders a directly selectable TextInput");
            // Exercise the native selection path independently of the header's
            // Copy action, which puts the whole block on the clipboard.
            let (x, y, _, _) = super::rect(&input);
            headless::click(x + 3., y + 6.);
            use slint::platform::Key;
            headless::press_with(&[Key::Control], Key::Home);
            for _ in "def summarize".chars() {
                headless::press_with(&[Key::Shift], Key::RightArrow);
            }
            headless::press_with(&[Key::Control], "c");
            true
        })),
        ("copy selected code", Box::new(move |_, window, elapsed| {
            if elapsed < Duration::from_millis(300) { return false; }
            check(crate::platform::keyboard::focused_selected_text(window.window()).as_deref() == Some("def summarize"),
                "the source input holds the selected prefix");
            check(crate::platform::clipboard::text().as_deref() == Some("def summarize"),
                "Ctrl+C copies only the selected code prefix");
            code_bounds(window, "codeblocks-02-selection", "code-input");
            shot(&selected, "codeblocks-02-selection");
            headless::press(slint::platform::Key::RightArrow);
            check(press("table-expand"), "the table's expand icon is pressed");
            true
        })),
        ("table viewer", Box::new(move |_, window, _| {
            if window.get_overlay() != crate::block_view::OVERLAY || !settled(&s5, 400) {
                return false;
            }
            shot(&o4, "codeblocks-03-table-viewer");
            check(press("block-view-copy"), "the viewer's copy is pressed");
            let copied = clipboard();
            check(copied.starts_with("| Column 0 | Column 1 |") && copied.contains("\n|---|---|") && copied.ends_with("| value 3.8 here |"),
                &format!("it copies the table's Markdown: {copied:?}"));
            check(press("block-view-close"), "the close icon is pressed");
            true
        })),
        ("table closed", Box::new(move |_, window, _| {
            if !window.get_overlay().is_empty() || !settled(&s6, 300) {
                return false;
            }
            check(true, "close closes the table");
            shot(&o5, "codeblocks-03-table-chat");
            true
        })),
    ];
    stages.extend(focus::stages(out));
    run_stages(stages);
}
