//! --check pdf-navigation uses the same 41-page PDF as media-timings.
//! Time input to the first frame with the requested page actually in view.
use clarp_core::chat_key::Session;
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use i_slint_backend_testing::{ElementHandle, ElementQuery};
use serde_json::json;
use slint::platform::Key;
use slint::{ComponentHandle, Model};

use super::{Stage, check, control, rect, requests, run_stages, shot, within};
use crate::{App, AppWindow, ArtifactPanelBridge, artifact_panel, headless, perf};

const ID: &str = "notes-pdf";
const PATH: &str = "/media/reader.pdf";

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

fn position(window: &AppWindow, page: i32) -> Option<f32> {
    let viewport = rect(&element(window, "reader-pdf-viewport")?);
    let (x, y, w, h) = rect(&element(window, &format!("reader-pdf:{page}"))?);
    let top = y - viewport.1;
    // The last page may be clamped to the bottom in a tall window. Check
    // for the white FIELD NOTES lettering inside the colored page, excluding
    // its white border, the page caption and the navigator itself.
    let title = (x + w * 0.10, y + h * 0.12, w * 0.68, h * 0.2);
    let aligned =
        (top - 16.0).abs() <= 2.0 || (page == 40 && top > 16.0 && top + h <= viewport.3 + 1.0);
    (aligned
        && within(&title, &viewport)
        && headless::has_text_contrast(title, window.window().scale_factor()))
    .then_some(top)
}

// Register the observer in the same UI turn as the input. Sample the clock
// before inspecting geometry, independently of the stage runner's 100 ms poll.
fn jump(
    case: &'static str,
    page: i32,
    count: usize,
    input: impl Fn(&AppWindow) -> Option<Instant> + 'static,
) -> Stage {
    let index = if count == 1 { 0 } else { page - 1 };
    let mut started = false;
    let frame = Rc::new(Cell::new(None));
    (
        case,
        Box::new(move |_, window, elapsed| {
            let b = window.global::<ArtifactPanelBridge>();
            if !started {
                if !b.get_reader_typing() {
                    return false;
                }
                check(
                    position(window, page).is_none(),
                    "destination starts away from the requested position",
                );
                let Some(start) = input(window) else {
                    return false;
                };
                let seen = frame.clone();
                headless::after_draw(Some(Box::new(move || {
                    let at = start.elapsed();
                    if seen.get().is_some() {
                        return;
                    }
                    let Some(window) = crate::window() else {
                        return;
                    };
                    let b = window.global::<ArtifactPanelBridge>();
                    if !b.get_reader_busy()
                        && b.get_reader_selected() == index
                        && let Some(top) = position(&window, page)
                    {
                        seen.set(Some((at, top)));
                    }
                })));
                started = true;
                return false;
            }
            if frame.get().is_none()
                && !b.get_reader_unavailable()
                && elapsed < Duration::from_secs(10)
            {
                return false;
            }
            headless::after_draw(None);
            let Some((time, top)) = frame.get() else {
                let image = element(window, &format!("reader-pdf:{page}"))
                    .as_ref()
                    .map(rect);
                check(
                    false,
                    &format!(
                        "{case} missed page {page}, image={image:?}, unavailable={}, target={}",
                        b.get_reader_unavailable(),
                        b.get_reader_target()
                    ),
                );
                return true;
            };
            check(
                b.get_reader_target() == page - 1
                    && b.get_reader_results().row_count() == count
                    && b.get_reader_selected() == index
                    && position(window, page).is_some(),
                &format!("{case} holds page {page} in view"),
            );
            if b.get_reader_text() == "field notes" {
                check(
                    b.get_reader_results()
                        .row_data(index as usize)
                        .is_some_and(|s| s.contains("FIELD NOTES")),
                    "a case-insensitive search shows the original page text",
                );
            }
            let sample = json!({
                "case": case, "ms": perf::ms(time), "page": page, "top": top,
                "zoom": b.get_zoom(), "results": count,
            });
            println!("perf pdf_navigation {sample}");
            true
        }),
    )
}

fn search(_: &AppWindow) -> Option<Instant> {
    let start = Instant::now();
    headless::type_text("37");
    headless::press(Key::Return);
    Some(start)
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

pub(super) fn run(out: String) {
    run_stages(vec![
        step("install numbered PDF", |app, _, _| {
            if app.engine.borrow().connection_state() != "live" {
                return false;
            }
            app.engine.borrow_mut().select(&Session::new("rachel"));
            crate::pump();
            let row = json!({
                "type":"file", "session":"rachel", "agent_id":"rachel", "agent_name":"Rachel",
                "artifact_id":ID, "url":PATH, "title":"Field notes", "status":"ready",
                "file_name":"Field notes.pdf", "mime_type":"application/pdf",
                "created_at":1728000000000_i64, "updated_at":1728000000000_i64,
            });
            let library = control(
                "/__control/artifacts",
                &json!({"session":"rachel", "artifacts":[row]}),
            );
            check(library.is_ok(), "the library accepted the generated PDF");
            app.engine.borrow_mut().load_artifacts_library();
            true
        }),
        step("open numbered PDF", |app, window, _| {
            if app.engine.borrow().artifact_by_id(ID).is_none() {
                return false;
            }
            artifact_panel::open_artifact(app, window, ID);
            true
        }),
        step("open PDF contents", |_, window, b| {
            if b.get_pdf_pages().row_count() != 40 || position(window, 1).is_none() {
                return false;
            }
            check(
                b.get_pdf_page_count() == 41 && b.get_pdf_truncated() && b.get_can_open_external(),
                "only 40 pages are mounted and the full PDF can still be opened externally",
            );
            window.invoke_focus_artifact_panel();
            headless::press_with(&[Key::Control], "f");
            check(
                b.get_reader_active()
                    && !window.get_switcher_open()
                    && !b.get_reader_busy()
                    && b.get_reader_results().row_count() == 40,
                "Ctrl+F synchronously lists only the displayed pages",
            );
            true
        }),
        step("PDF contents layout", |_, window, _| {
            let (Some(field), Some(scope), Some(first)) = (
                element(window, "artifact-reader-query"),
                element(window, "artifact-reader-scope"),
                element(window, "artifact-reader-choice:0"),
            ) else {
                return false;
            };
            let (field, scope, first) = (rect(&field), rect(&scope), rect(&first));
            check(
                field.1 + field.3 <= scope.1 && scope.1 + scope.3 <= first.1,
                &format!(
                    "Find {field:?}, preview scope {scope:?} and first page {first:?} are separate"
                ),
            );
            true
        }),
        jump("cold-search", 37, 1, search),
        step("clear for jump", |_, _, b| {
            headless::press_with(&[Key::Control], "a");
            headless::press(Key::Backspace);
            check(
                b.get_reader_text().is_empty()
                    && !b.get_reader_busy()
                    && b.get_reader_results().row_count() == 40,
                "clearing the query immediately restores all page choices",
            );
            true
        }),
        jump("page-jump", 4, 40, |window| {
            let (x, y, w, h) = rect(&element(window, "artifact-reader-choice:3")?);
            let start = Instant::now();
            headless::click(x + w / 2., y + h / 2.);
            Some(start)
        }),
        jump("repeat-search", 37, 1, search),
        step("zoom the mounted pages", move |_, _, b| {
            shot(&out, "pdf-result");
            b.invoke_zoom_in();
            check(b.get_zoom() > 1., "zoom works with Find open");
            true
        }),
        jump("shift-return", 40, 40, |_| {
            headless::press_with(&[Key::Control], "a");
            let start = Instant::now();
            headless::type_text("field notes");
            headless::press_with(&[Key::Shift], Key::Return);
            Some(start)
        }),
        jump("return-wrap", 1, 40, |_| {
            let start = Instant::now();
            headless::press(Key::Return);
            Some(start)
        }),
        step("search beyond preview", |_, _, _| {
            headless::press_with(&[Key::Control], "a");
            headless::type_text("41");
            true
        }),
        step("escape and reopen", |_, window, b| {
            if b.get_reader_busy() {
                return false;
            }
            check(
                b.get_reader_text() == "41"
                    && !b.get_reader_unavailable()
                    && b.get_reader_results().row_count() == 0,
                "the omitted page cannot match",
            );
            headless::press(Key::Escape);
            check(
                b.get_open() && !b.get_reader_active() && b.get_zoom() > 1.,
                "Escape leaves the zoomed PDF open",
            );
            let button = element(window, "artifact-reader-open").expect("PDF header Find button");
            button.invoke_accessible_default_action();
            check(
                b.get_reader_active() && b.get_reader_results().row_count() == 40,
                "the accessible header action reopens contents in one step",
            );
            true
        }),
        step("close during search", |app, window, b| {
            if !b.get_reader_typing() {
                return false;
            }
            headless::type_text("notes");
            headless::press(Key::Return);
            check(
                b.get_reader_busy() && b.get_reader_text() == "notes",
                "a new query is pending at close",
            );
            artifact_panel::close(app, window);
            true
        }),
        step("check closed reader", |_, _, b| {
            check(
                !b.get_open() && !b.get_reader_active() && b.get_reader_results().row_count() == 0,
                "closing retires pending results",
            );
            check(
                requests("GET", PATH).len() == 1,
                "navigation never fetches another copy",
            );
            true
        }),
    ]);
}
