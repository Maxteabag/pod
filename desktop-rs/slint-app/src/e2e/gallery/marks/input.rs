//! The Host cannot answer until the reader has returned to the search field.
//! A later press on the other match must reach its own read-only text input.
use super::*;
use i_slint_core::{
    item_tree::ItemRc,
    items::{StyledTextItem, TextInput},
    window::WindowInner,
};

fn hold(held: bool) {
    let config = json!({"on":true,"positions":true,"hold_positions":held});
    check(
        control("/__control/message-search", &config).is_ok(),
        "control Find responses",
    );
}

fn prompt(w: &AppWindow) -> Option<ItemRc> {
    let root = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    chrome_layout_checks::descendant(&root, "row:r1")
}

fn text(w: &AppWindow) -> Option<Rect> {
    let mut bounds = None;
    row_overlap_checks::visit(&prompt(w)?, &mut |item| {
        if item.is_visible()
            && (item.downcast::<StyledTextItem>().is_some()
                || item.downcast::<TextInput>().is_some())
        {
            bounds = Some(row_overlap_checks::rect(item));
        }
        bounds.is_some()
    });
    bounds
}

pub(in crate::e2e::gallery) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push((
        "enable Host Find",
        Box::new(|app, _, _| {
            hold(true);
            app.engine.borrow_mut().reconnect();
            true
        }),
    ));
    stages.push((
        "start a Host search",
        Box::new(|app, _, t| {
            if !app.engine.borrow().host_search_offered() || t < Duration::from_millis(400) {
                return false;
            }
            headless::press_with(&[Key::Control], "f");
            true
        }),
    ));
    stages.push((
        "leave before typing settles",
        Box::new(|_, w, _| {
            if !crate::find_view::focused(w) || element("find-field").is_none() {
                return false;
            }
            headless::type_text("hel");
            check(click("composer-editor"), "leave the pending query");
            true
        }),
    ));
    stages.push((
        "refocus after the request",
        Box::new(|_, w, _| {
            let sent = requests("GET", "/search")
                .iter()
                .any(|req| req["query"]["positions"] == "1" && req["query"]["q"] == "hel");
            if !sent || w.global::<FindBridge>().get_phase() != "asking" {
                return false;
            }
            check(click("find-field"), "return to the in-flight lookup");
            true
        }),
    ));
    stages.push((
        "Enter before response",
        Box::new(|_, w, _| {
            if !crate::find_view::focused(w) {
                return false;
            }
            headless::press(Key::Return);
            hold(false);
            true
        }),
    ));
    let coords = Rc::new(Cell::new((0f32, 0f32)));
    let start = coords.clone();
    stages.push((
        "check the in-flight answer",
        Box::new(|app, w, t| {
            if w.global::<FindBridge>().get_total() != 2 || t < Duration::from_millis(650) {
                return false;
            }
            check(
                app.marked_row() == "r2",
                "the first Enter while waiting selects the answered match",
            );
            // Still exercise a separate drag when the preceding expectation fails.
            if app.marked_row() != "r2" {
                headless::press(Key::Return);
            }
            true
        }),
    ));
    stages.push((
        "press the other matching text",
        Box::new(move |app, w, t| {
            if t < Duration::from_millis(500) {
                return false;
            }
            let Some((x, y, width, h)) = text(w) else {
                return false;
            };
            let y = y + h / 2.;
            let x = x + 1.;
            check(
                app.marked_row() == "r2",
                "begin the gesture on a different matching row",
            );
            start.set((x + (width - 3.).min(39.), y));
            headless::pointer_move(x, y);
            crate::platform::desktop::pane_press(slint::LogicalPosition::new(x, y), true);
            scrollbar_checks::pointer("press", x, y);
            true
        }),
    ));
    stages.push((
        "drag across the prompt",
        Box::new(move |app, _, t| {
            if t < Duration::from_millis(280) {
                return false;
            }
            check(
                app.marked_row().is_empty(),
                "pointer down immediately dismissed the jump",
            );
            let (x, y) = coords.get();
            headless::pointer_move(x, y);
            scrollbar_checks::pointer("release", x, y);
            true
        }),
    ));
    let shots = out.to_owned();
    stages.push((
        "read the selection",
        Box::new(move |_, w, t| {
            if t < Duration::from_millis(350) {
                return false;
            }
            let mut span = None;
            if let Some(row) = prompt(w) {
                row_overlap_checks::visit(&row, &mut |item| {
                    if item.is_visible()
                        && let Some(input) = item.downcast::<TextInput>()
                        && input.as_pin_ref().text() == "Hello"
                    {
                        span = Some(input.as_pin_ref().selection_anchor_and_cursor());
                    }
                    span.is_some()
                });
            }
            check(
                span.is_some_and(|(a, b)| a.abs_diff(b) >= 2),
                &format!("the first drag selected plain text {span:?}"),
            );
            shot(&shots, "jump-05-selection");
            true
        }),
    ));
    pending_drag(stages, out);
}

const NOTE: &str = "Shelter by the lake.";
const MIDDLE: &str = "Select these words.";
const FULL: &str = "I packed a map.\n\nSelect these words.\n\nReady for the walk.";

// A whole-row measurement misses a paragraph rebuilt into a larger TextInput.
fn prose(w: &AppWindow, row: &str, expected: &str) -> Option<ItemRc> {
    let tree = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let row = chrome_layout_checks::descendant(&tree, row)?;
    let mut found = None;
    row_overlap_checks::visit(&row, &mut |item| {
        if item.is_visible()
            && (item.downcast::<StyledTextItem>().is_some_and(|t| {
                i_slint_core::styled_text::get_raw_text(&t.as_pin_ref().text()) == expected
            }) || item
                .downcast::<TextInput>()
                .is_some_and(|t| t.as_pin_ref().text() == expected))
        {
            found = Some(item.clone());
        }
        found.is_some()
    });
    found
}

// Change the query, then start a drag before the debounce. Keep the mouse down
// through the lookup so the old match has to keep its original text target.
fn pending_drag(stages: &mut Vec<Stage>, out: &str) {
    stages.push((
        "load a reply with three paragraphs",
        Box::new(|_, w, _| {
            check(click("find-close"), "close the first search");
            check(
                control(
                    "/__control/turns",
                    &json!({"session":"mike","turns":[
                        {"id":"map","role":"assistant","text":FULL},
                        {"id":"list","role":"user","text":"Check the packing list."},
                        {"id":"note","role":"assistant","text":NOTE}
                    ]}),
                )
                .is_ok(),
                "seed two prefix matches",
            );
            w.invoke_chat_chosen("mike".into());
            true
        }),
    ));
    stages.push((
        "open Find for the new chat",
        Box::new(|app, _, _| {
            if app.active_session() != "mike" || element("row:list").is_none() {
                return false;
            }
            headless::press_with(&[Key::Control], "f");
            true
        }),
    ));
    stages.push((
        "find both rows",
        Box::new(|_, w, _| {
            if !crate::find_view::focused(w) {
                return false;
            }
            headless::type_text("pack");
            true
        }),
    ));
    let origin = Rc::new(Cell::new((0., 0.)));
    let start = origin.clone();
    let shots = out.to_owned();
    stages.push((
        "edit and press the older reply",
        Box::new(move |app, w, elapsed| {
            if elapsed < Duration::from_millis(650)
                || w.global::<FindBridge>().get_total() != 2
                || app.marked_row() != "list"
            {
                return false;
            }
            let Some(line) = prose(w, "row:map", MIDDLE) else {
                return false;
            };
            let (x, y, _, height) = row_overlap_checks::rect(&line);
            let (x, y) = (x + 1., y + height / 2.);
            start.set((x, y));
            shot(&shots, "jump-06-before-edit");
            hold(true);
            check(click("find-field"), "focus the old query");
            headless::press(Key::End);
            headless::type_text("ing");
            check(
                w.global::<FindBridge>().get_text() == "packing",
                "narrow the query before pressing",
            );
            headless::pointer_move(x, y);
            crate::platform::desktop::pane_press(slint::LogicalPosition::new(x, y), true);
            scrollbar_checks::pointer("press", x, y);
            true
        }),
    ));
    let held = origin.clone();
    stages.push((
        "hold the selection through debounce",
        Box::new(move |app, w, _| {
            if w.global::<FindBridge>().get_phase() != "asking"
                || !requests("GET", "/search")
                    .iter()
                    .any(|r| r["query"]["positions"] == "1" && r["query"]["q"] == "packing")
            {
                return false;
            }
            let bounds = prose(w, "row:map", MIDDLE).map(|line| row_overlap_checks::rect(&line));
            let (x, y) = held.get();
            check(
                app.marked_row().is_empty()
                    && bounds.is_some_and(|b| {
                        (b.0 + 1. - x).abs() <= 1. && (b.1 + b.3 / 2. - y).abs() <= 1.
                    }),
                &format!("middle paragraph stays under the held press {bounds:?} at {x},{y}"),
            );
            hold(false);
            true
        }),
    ));
    stages.push((
        "drag after the replacement answer",
        Box::new(move |app, w, _| {
            let bar = w.global::<FindBridge>();
            if bar.get_phase() != "answered" || bar.get_total() != 1 {
                return false;
            }
            check(
                app.marked_row().is_empty(),
                "the new answer only updates the count",
            );
            let (x, y) = origin.get();
            headless::pointer_move(x + 54., y);
            scrollbar_checks::pointer("release", x + 54., y);
            true
        }),
    ));
    let shots = out.to_owned();
    stages.push((
        "verify selection before resuming",
        Box::new(move |_, w, t| {
            if t < Duration::from_millis(300) {
                return false;
            }
            let span = prose(w, "row:map", MIDDLE).and_then(|line| {
                line.downcast::<TextInput>()
                    .map(|input| input.as_pin_ref().selection_anchor_and_cursor())
            });
            check(
                span.is_some_and(|(a, b)| a.min(b) == 0 && a.abs_diff(b) >= 2),
                &format!("drag across the lookup selects the middle paragraph {span:?}"),
            );
            shot(&shots, "jump-07-held-selection");
            let Some(note) = prose(w, "row:note", NOTE) else {
                check(false, "the unrelated reply is visible");
                return true;
            };
            let (x, y, _, h) = row_overlap_checks::rect(&note);
            let (x, y) = (x + 1., y + h / 2.);
            headless::pointer_move(x, y);
            crate::platform::desktop::pane_press(slint::LogicalPosition::new(x, y), true);
            scrollbar_checks::pointer("press", x, y);
            headless::pointer_move(x + 54., y);
            scrollbar_checks::pointer("release", x + 54., y);
            true
        }),
    ));
    stages.push((
        "move the selection to an unrelated row",
        Box::new(|_, w, t| {
            if t < Duration::from_millis(300) {
                return false;
            }
            let copied = crate::platform::keyboard::focused_selected_text(w.window());
            check(
                copied
                    .as_deref()
                    .is_some_and(|text| text.starts_with("Sh") && NOTE.starts_with(text))
                    && merged(w).is_some(),
                &format!("the unrelated selection survives restoring the older reply {copied:?}"),
            );
            check(click("find-field"), "return to the changed query");
            headless::press(Key::Return);
            true
        }),
    ));
    stages.push((
        "resume with the newest words",
        Box::new(|app, w, t| {
            if t < Duration::from_millis(400) {
                return false;
            }
            let current = crate::find_view::highlight(&app.active_id(), "mike");
            check(
                current.is_some_and(|h| h.visible && h.terms == ["packing"])
                    && app.marked_row() == "list"
                    && w.global::<FindBridge>().get_total() == 1
                    && merged(w).is_some(),
                "Enter uses only the new term and releases the older layout",
            );
            check(click("find-field"), "edit the query again");
            headless::press_with(&[Key::Control], "a");
            headless::type_text("pack");
            true
        }),
    ));
    cross_paragraph(stages, out);
}

fn merged(w: &AppWindow) -> Option<ItemRc> {
    prose(w, "row:map", FULL).filter(|item| {
        item.downcast::<TextInput>()
            .is_some_and(|input| input.as_pin_ref().read_only())
    })
}

// An ordinary click in the composer must release the obsolete layout. The
// next drag needs one read-only input that spans the paragraph break.
fn cross_paragraph(stages: &mut Vec<Stage>, out: &str) {
    stages.push((
        "clear the query and leave Find",
        Box::new(|app, w, t| {
            if t < Duration::from_millis(650)
                || w.global::<FindBridge>().get_total() != 2
                || app.marked_row() != "list"
            {
                return false;
            }
            check(
                prose(w, "row:map", MIDDLE).is_some(),
                "the old match occupies separate blocks again",
            );
            headless::press_with(&[Key::Control], "a");
            headless::press(Key::Backspace);
            check(
                click("composer-editor"),
                "leave an empty query before debounce",
            );
            true
        }),
    ));
    stages.push((
        "select across the previously marked paragraphs",
        Box::new(|app, w, t| {
            if t < Duration::from_millis(550) {
                return false;
            }
            let bar = w.global::<FindBridge>();
            check(
                bar.get_open()
                    && bar.get_text().is_empty()
                    && bar.get_phase().is_empty()
                    && crate::find_view::highlight(&app.active_id(), "mike").is_none(),
                "cleared query releases its old layout without closing Find",
            );
            let Some(input) = merged(w) else {
                check(
                    false,
                    "the original three paragraphs share a visible text input",
                );
                return true;
            };
            let (x, y, _, h) = row_overlap_checks::rect(&input);
            let (start, first, middle) = (x + 1., y + h / 10., y + h / 2.);
            headless::pointer_move(start, first);
            crate::platform::desktop::pane_press(slint::LogicalPosition::new(start, first), true);
            scrollbar_checks::pointer("press", start, first);
            headless::pointer_move(x + 65., middle);
            scrollbar_checks::pointer("release", x + 65., middle);
            true
        }),
    ));
    let shots = out.to_owned();
    stages.push((
        "read the selection across paragraphs",
        Box::new(move |_, w, t| {
            if t < Duration::from_millis(300) {
                return false;
            }
            let copied = crate::platform::keyboard::focused_selected_text(w.window());
            check(
                copied
                    .as_deref()
                    .is_some_and(|text| text.starts_with("I packed a map.\n\nSe")),
                &format!("selection crosses the paragraph break {copied:?}"),
            );
            shot(&shots, "jump-08-cross-paragraph");
            check(click("find-close"), "close empty Find");
            true
        }),
    ));
}
