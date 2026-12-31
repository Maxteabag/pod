//! Plain search jumps have no Find field to handle Escape. Exercise the
//! shortcut from both sides of the chat without calling the handler directly.
use clarp_core::chat_key::Session;
use super::*;

pub(in crate::e2e::gallery) fn stages(stages: &mut Vec<Stage>, out: &str) {
    for (id, name) in [("r2", "reply"), ("r1", "question")] {
        let before = Rc::new(Cell::new(None));
        let initial = before.clone();
        stages.push((
            "jump without opening Find",
            Box::new(move |app, w, t| {
                if t < Duration::from_millis(300) {
                    return false;
                }
                let Some(item) = element(&format!("row:{id}")) else {
                    return false;
                };
                initial.set(Some(rect(&item)));
                check(
                    !w.global::<FindBridge>().get_open()
                        && if id == "r2" {
                            report().composer_focused
                        } else {
                            report().transcript_focused
                        },
                    &format!("plain jump to {name} starts in the expected focus context"),
                );
                crate::search_view::reveal(&app_now(), &app.active_session(), id);
                true
            }),
        ));
        let shots = out.to_owned();
        let placed = before.clone();
        stages.push((
            "dismiss the painted mark",
            Box::new(move |app, w, t| {
                if t < Duration::from_millis(400) || app.marked_row() != id {
                    return false;
                }
                let bounds = element(&format!("row:{id}")).as_ref().map(rect);
                check(
                    bounds == placed.get(),
                    "the mark preserves line breaks and placement",
                );
                findbar::mark(w, bounds, id == "r1", true);
                shot(&shots, &format!("mark-{name}"));
                headless::press(Key::Escape);
                check(
                    app.marked_row().is_empty(),
                    &format!("Escape immediately clears {name} without Find"),
                );
                true
            }),
        ));
        let shots = out.to_owned();
        stages.push((
            "the dismissed message stays put",
            Box::new(move |app, w, t| {
                if t < Duration::from_millis(300) {
                    return false;
                }
                let bounds = element(&format!("row:{id}")).as_ref().map(rect);
                findbar::mark(w, bounds, id == "r1", false);
                check(
                    report().transcript_focused
                        && app.marked_row().is_empty()
                        && bounds == before.get(),
                    &format!("{name} remains clear with unchanged bounds and transcript focus"),
                );
                shot(&shots, &format!("escape-{name}"));
                true
            }),
        ));
    }

    keyboard_owners(stages);
    stages.push((
        "mark before a sidebar press",
        Box::new(|_, _, _| {
            crate::search_view::reveal(&app_now(), "rachel", "r2");
            true
        }),
    ));
    stages.push((
        "press the current sidebar row",
        Box::new(|app, _, t| {
            if t < Duration::from_millis(300) || app.marked_row() != "r2" {
                return false;
            }
            let Some(row) = element("sidebar-row:rachel") else {
                return false;
            };
            let (x, y, width, h) = rect(&row);
            let (x, y) = (x + width / 2., y + h / 2.);
            headless::pointer_move(x, y);
            crate::platform::desktop::pane_press(slint::LogicalPosition::new(x, y), true);
            scrollbar_checks::pointer("press", x, y);
            check(
                app.active_session() == "rachel" && app.marked_row().is_empty(),
                "the sidebar clears the mark on press before any chat change",
            );
            scrollbar_checks::pointer("release", x, y);
            true
        }),
    ));
    stages.push((
        "switch chats with a visible mark",
        Box::new(|app, _, t| {
            if t < Duration::from_millis(400) || app.active_session() != "rachel" {
                return false;
            }
            crate::search_view::reveal(&app_now(), "rachel", "r1");
            check(
                app.marked_row() == "r1",
                "a fresh mark is live before switching chats",
            );
            app.engine.borrow_mut().select(&Session::new("mike"));
            crate::pump();
            true
        }),
    ));
    stages.push((
        "return without a pointer event",
        Box::new(|app, _, t| {
            if t < Duration::from_millis(300) || app.active_session() != "mike" {
                return false;
            }
            check(
                app.marked_rows().is_empty(),
                "switching chats clears the mark",
            );
            app.engine.borrow_mut().select(&Session::new("rachel"));
            crate::pump();
            true
        }),
    ));
    stages.push((
        "no stale mark on return",
        Box::new(|app, _, t| {
            if t < Duration::from_millis(300) || app.active_session() != "rachel" {
                return false;
            }
            check(
                t < Duration::from_secs(2) && app.marked_row().is_empty(),
                "returning before expiry does not revive the mark",
            );
            true
        }),
    ));
}

// Competing dismissals keep their existing priority. A message jump should
// survive closing an error banner, then leave on the next plain Escape.
fn keyboard_owners(stages: &mut Vec<Stage>) {
    stages.push((
        "show a chat error over a jump",
        Box::new(|app, _, _| {
            crate::search_view::reveal(&app_now(), "rachel", "r2");
            app.engine
                .borrow_mut()
                .report_error("Temporary test banner");
            crate::pump();
            true
        }),
    ));
    stages.push((
        "dismiss only the banner",
        Box::new(|app, w, t| {
            if t < Duration::from_millis(300) || !w.get_error().contains("Temporary test banner") {
                return false;
            }
            check(
                app.marked_row() == "r2",
                "both a banner and a mark are showing",
            );
            headless::press(Key::Escape);
            true
        }),
    ));
    stages.push((
        "give the chat the next Escape",
        Box::new(|app, w, t| {
            if !w.get_error().is_empty() || t < Duration::from_millis(250) {
                return false;
            }
            check(
                app.marked_row() == "r2",
                "the banner took the first Escape without losing the jump",
            );
            headless::press(Key::Escape);
            check(
                app.marked_row().is_empty(),
                "the next Escape clears the jump",
            );
            headless::press_with(&[Key::Control, Key::Shift], Key::F11);
            true
        }),
    ));
    stages.push((
        "jump in Reading mode",
        Box::new(|_, w, t| {
            if !w.get_zen_active() || !report().transcript_focused || t < Duration::from_millis(300)
            {
                return false;
            }
            crate::search_view::reveal(&app_now(), "rachel", "r1");
            true
        }),
    ));
    stages.push((
        "leave Zen with a marked question",
        Box::new(|app, _, t| {
            if t < Duration::from_millis(350) || app.marked_row() != "r1" {
                return false;
            }
            headless::press(Key::Escape);
            check(
                app.marked_row().is_empty(),
                "Escape clears the mark when leaving Zen",
            );
            true
        }),
    ));
    stages.push((
        "Zen restores normal chat navigation",
        Box::new(|app, w, t| {
            if t < Duration::from_millis(400) {
                return false;
            }
            check(
                !w.get_zen_active() && report().transcript_focused && app.marked_row().is_empty(),
                "Zen closed with transcript focus and no stale jump",
            );
            true
        }),
    ));
}
