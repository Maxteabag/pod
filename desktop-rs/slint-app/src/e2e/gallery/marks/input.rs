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
}
