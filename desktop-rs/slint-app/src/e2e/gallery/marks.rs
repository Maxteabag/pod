//! A jump is a temporary reading cue. It must not rewrap the message,
//! steal a pointer event, or leave the keyboard targeting a hidden mark.
pub(super) mod dismiss;
pub(super) mod input;
pub(super) mod navigation;

use super::*;
use crate::{AppWindow, FindBridge};
use native_ui_checks::{click, element};
use serde_json::json;
use slint::platform::Key;

const QUESTION: &str = "What do we need for the route?";
const ARTICLE: &str = "Jan checked the packing list.\n\n1. Maps\n2. Boots\n3. A stove\n4. Water\n\nSafety and access are covered in the route notes.";

fn row() -> Option<Rect> {
    element("row:packing").as_ref().map(rect)
}

fn question_mark() -> Option<bool> {
    let question = app_now()
        .active_messages()?
        .iter()
        .find(|row| row.id == "question")?;
    let block = question.blocks.row_data(0)?;
    let original =
        crate::view::message_block(clarp_engine::blocks::blocks(QUESTION).first()?, true);
    Some(block.styled != original.styled)
}

fn jump() {
    crate::search_view::reveal(&app_now(), "mike", "packing");
}

// Sample the actual accent on a flush reply. A tint behind the first
// letter cannot supply the solid rail outside it, nor can a word underline.
fn rail(window: &AppWindow, (x, y, width, h): Rect, shown: bool) {
    let design = window.global::<crate::Design>();
    let text_scale = window.global::<crate::Palette>().get_body_size()
        * window.global::<crate::Look>().get_zoom()
        / 15.;
    if (design.get_bubbles() || design.get_tactile())
        && !design.get_borderless()
        && width >= 150.
        && design.get_message_x().min(design.get_message_y()) * text_scale >= 6.
    {
        return;
    }
    let paint = headless::frame_rgb();
    let scale = window.window().scale_factor();
    let accent = window.global::<crate::Palette>().get_accent();
    let ink = [accent.red(), accent.green(), accent.blue()];
    let px = |v: f32| (v * scale).round() as u32;
    let right = design.get_log();
    let edge = if right { x + width } else { x };
    let mut columns = (px(edge - 14.)..px(edge + 14.)).filter(|&col| {
        let count = (px(y)..px(y + h))
            .filter(|&line| {
                paint
                    .get_pixel_checked(col, line)
                    .is_some_and(|p| p.0 == ink)
            })
            .count();
        count > px(h) as usize / 2
    });
    let gap = if right {
        columns.next().map(|c| c as f32 / scale - edge)
    } else {
        columns.next_back().map(|c| edge - (c + 1) as f32 / scale)
    };
    check(
        if shown {
            gap.is_some_and(|g| g >= 7.5)
        } else {
            gap.is_none()
        },
        &format!("jump rail shown={shown}, air between rail and flush text {gap:?} at {scale}x"),
    );
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push((
        "seed a plain numbered reply",
        Box::new(|_, window, _| {
            check(
                control(
                    "/__control/turns",
                    &json!({"session":"mike","turns":[
                      {"id":"question","role":"user","text":QUESTION},
                      {"id":"packing","role":"assistant","text":ARTICLE},
                      {"id":"other","role":"user","text":"Thank you."}
                    ]}),
                )
                .is_ok(),
                "the Host has two route matches",
            );
            window.invoke_chat_chosen("mike".into());
            true
        }),
    ));
    let original = Rc::new(Cell::new(None));
    let before = original.clone();
    let shots = out.to_owned();
    stages.push((
        "jump to the reply",
        Box::new(move |app, _, elapsed| {
            if app.active_session() != "mike"
                || row().is_none()
                || elapsed < Duration::from_millis(600)
            {
                return false;
            }
            before.set(row());
            shot(&shots, "jump-00-plain");
            jump();
            true
        }),
    ));
    let shots = out.to_owned();
    let before = original.clone();
    stages.push((
        "read the jump",
        Box::new(move |app, w, elapsed| {
            let Some(bounds) = row() else { return false };
            if elapsed < Duration::from_millis(500) {
                return false;
            }
            check(
                app.marked_row() == "packing" && Some(bounds) == before.get(),
                &format!("no row displacement on reveal {bounds:?}"),
            );
            rail(w, bounds, true);
            shot(&shots, "jump-01-marked");
            headless::click(bounds.0 + 32., bounds.1 + 12.);
            true
        }),
    ));
    stages.push((
        "renew the same hit",
        Box::new(|app, _, elapsed| {
            if elapsed < Duration::from_millis(1400) {
                return false;
            }
            check(
                app.marked_row() == "packing",
                "pressing inside the marked reply keeps it",
            );
            headless::pointer_exit();
            jump();
            true
        }),
    ));
    let mut observed = false;
    stages.push((
        "only the new deadline applies",
        Box::new(move |app, _, elapsed| {
            if !observed && elapsed >= Duration::from_millis(2500) {
                check(
                    app.marked_row() == "packing",
                    "the older timeout cannot erase a repeated jump",
                );
                observed = true;
            }
            if !app.marked_row().is_empty() && elapsed < Duration::from_millis(4500) {
                return false;
            }
            check(
                observed
                    && app.marked_row().is_empty()
                    && (3.0..4.5).contains(&elapsed.as_secs_f32()),
                &format!("the mark clears automatically after a few seconds ({elapsed:?})"),
            );
            true
        }),
    ));
    let shots = out.to_owned();
    stages.push((
        "same layout after expiry",
        Box::new(move |_, w, elapsed| {
            if elapsed < Duration::from_millis(300) {
                return false;
            }
            check(
                row() == original.get(),
                "expiry preserves message placement",
            );
            if let Some(bounds) = row() {
                rail(w, bounds, false);
            }
            shot(&shots, "jump-02-cleared");
            jump();
            true
        }),
    ));
    for target in ["row:other", "gutter", "composer-editor"] {
        stages.push((
            "click off the marked reply",
            Box::new(move |app, _, elapsed| {
                if elapsed < Duration::from_millis(400) {
                    return false;
                }
                check(app.marked_row() == "packing", "a new jump is visible");
                if target == "gutter" {
                    let Some((x, y, _, h)) = row() else {
                        return false;
                    };
                    headless::click(x - 15., y + h / 2.);
                } else {
                    check(click(target), &format!("{target} is available"));
                }
                true
            }),
        ));
        stages.push((
            "first click clears",
            Box::new(move |app, _, elapsed| {
                check(
                    app.marked_row().is_empty() && elapsed < Duration::from_secs(1),
                    &format!("one click on {target} clears before timeout ({elapsed:?})"),
                );
                if target == "composer-editor" {
                    check(
                        report().composer_focused,
                        "dismissal passes the first press to the editor",
                    );
                    headless::type_text("ready");
                } else {
                    jump();
                }
                true
            }),
        ));
    }
    stages.push((
        "find inside the chat",
        Box::new(|app, _, _| {
            check(
                app.engine.borrow().draft("mike") == "ready",
                "the click also positioned the caret",
            );
            headless::press_with(&[Key::Control], "f");
            true
        }),
    ));
    stages.push((
        "search the two rows",
        Box::new(|_, w, _| {
            if !crate::find_view::focused(w) {
                return false;
            }
            headless::type_text("route");
            true
        }),
    ));
    let shots = out.to_owned();
    stages.push((
        "navigate with Find",
        Box::new(move |app, w, elapsed| {
            if w.global::<FindBridge>().get_total() != 2
                || app.marked_row() != "packing"
                || elapsed < Duration::from_millis(800)
            {
                return false;
            }
            shot(&shots, "jump-03-find");
            check(
                question_mark() == Some(true),
                "the matching prompt has a word mark",
            );
            check(click("find-field"), "click the search field itself");
            true
        }),
    ));
    stages.push((
        "the field keeps the current result",
        Box::new(|app, _, _| {
            check(
                app.marked_row() == "packing",
                "clicking inside Find is not a dismissal",
            );
            check(click("find-older"), "click Older");
            true
        }),
    ));
    let in_find = Rc::new(Cell::new(None));
    let pressed = in_find.clone();
    stages.push((
        "clear inside Find",
        Box::new(move |app, w, elapsed| {
            if elapsed < Duration::from_millis(400) {
                return false;
            }
            check(
                app.marked_row() == "question" && w.global::<FindBridge>().get_number() == 1,
                "Older moves the highlight",
            );
            pressed.set(row());
            let Some((x, y, width, h)) = element("row:other").as_ref().map(rect) else {
                return false;
            };
            headless::pointer_move(x + width / 2., y + h / 2.);
            true
        }),
    ));
    stages.push((
        "copy another message in one press",
        Box::new(|_, _, elapsed| {
            if elapsed < Duration::from_millis(250) {
                return false;
            }
            check(
                click("msg-copy:other"),
                "press Copy on the row below the numbered reply",
            );
            true
        }),
    ));
    let shots = out.to_owned();
    stages.push((
        "return to the same search",
        Box::new(move |app, w, elapsed| {
            if elapsed < Duration::from_millis(350) {
                return false;
            }
            check(
                row().is_some() && row() == in_find.get(),
                &format!(
                    "no reflow under the pointer when Find goes quiet {:?} to {:?}",
                    in_find.get(),
                    row()
                ),
            );
            shot(&shots, "jump-04-away");
            let clipboard = std::env::var_os("CLARP_TEST_CLIPBOARD")
                .and_then(|p| std::fs::read_to_string(p).ok());
            check(
                clipboard.as_deref() == Some("Thank you."),
                "the original Copy target receives the first click",
            );
            check(
                app.marked_row().is_empty() && question_mark() == Some(false),
                "leaving Find removes both kinds of mark",
            );
            check(
                w.global::<FindBridge>().get_text() == "route" && click("find-newer"),
                "the query remains available for the next step",
            );
            true
        }),
    ));
    stages.push((
        "dismiss Find",
        Box::new(|app, _, elapsed| {
            if elapsed < Duration::from_millis(400) {
                return false;
            }
            check(
                app.marked_row() == "packing" && question_mark() == Some(true),
                "stepping after a click renews the row and word highlights",
            );
            check(click("find-close"), "close the search");
            true
        }),
    ));
    stages.push((
        "search closed",
        Box::new(|app, w, _| {
            check(
                !w.global::<FindBridge>().get_open()
                    && app.marked_row().is_empty()
                    && question_mark() == Some(false),
                "closing Find removes the mark",
            );
            true
        }),
    ));

    stages.push((
        "edit before leaving Find",
        Box::new(|_, _, _| {
            headless::press_with(&[Key::Control], "f");
            true
        }),
    ));
    stages.push((
        "leave before debounce",
        Box::new(|_, w, _| {
            if !crate::find_view::focused(w) {
                return false;
            }
            headless::type_text("route");
            check(click("composer-editor"), "leave before the lookup is due");
            true
        }),
    ));
    stages.push((
        "late results stay quiet",
        Box::new(|app, w, elapsed| {
            if elapsed < Duration::from_millis(800) || w.global::<FindBridge>().get_total() != 2 {
                return false;
            }
            check(
                report().composer_focused
                    && app.marked_row().is_empty()
                    && question_mark() == Some(false),
                "a late result updates the count without scrolling or highlighting",
            );
            check(click("find-close"), "close the quiet search");
            true
        }),
    ));
}
