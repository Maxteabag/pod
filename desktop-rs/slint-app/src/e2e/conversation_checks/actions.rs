//! Exercise the action pill through real pointer motion and painted frames.
use super::{
    SESSION, Stage, app_now, check, control, layout_proofs, row, run_stages, shot, tagged_rows,
    view,
};
use crate::e2e::chrome_layout_checks::message_tooltip;
use crate::{AppWindow, headless};
use beauty_compiler::geometry::Box2;
use i_slint_backend_testing::{ElementHandle, ElementQuery};
use serde_json::json;
use slint::{ComponentHandle, Model, platform::Key};
use std::time::Duration;

fn item(w: &AppWindow, pane: &str, id: &str) -> Option<ElementHandle> {
    let chat_id = format!("chat:{pane}");
    let chat = ElementQuery::from_root(w)
        .match_predicate(move |e| e.accessible_id().as_deref() == Some(chat_id.as_str()))
        .find_first()?;
    let id = id.to_owned();
    chat.query_descendants()
        .match_predicate(move |e| e.accessible_id().as_deref() == Some(id.as_str()))
        .find_first()
}

fn bounds(e: &ElementHandle) -> Box2 {
    let (p, s) = (e.absolute_position(), e.size());
    Box2(p.x, p.y, s.width, s.height)
}

fn point_at(b: Box2) {
    headless::pointer_move(b.0 + b.2 / 2., b.1 + b.3 / 2.);
}

fn visible(w: &AppWindow, pane: &str, id: &str) -> bool {
    item(w, pane, id).is_some_and(|e| e.computed_opacity() > 0.)
}

fn reveal(id: &'static str) -> Stage {
    (
        "hover message bubble",
        Box::new(move |app, w, elapsed| {
            let Some(bubble) = item(w, &app.active_id(), &format!("row:{id}")) else {
                return false;
            };
            if elapsed < Duration::from_millis(250) {
                return false;
            }
            point_at(bounds(&bubble));
            true
        }),
    )
}

fn tooltip(
    id: &'static str,
    label: &'static str,
    capture: Option<(String, &'static str, &'static str)>,
) -> Stage {
    let mut pointed = false;
    (
        "verify message tooltip",
        Box::new(move |app, w, elapsed| {
            if !pointed {
                let pane = app.active_id();
                let Some(button) = item(w, &pane, id) else {
                    check(false, &format!("missing {id} on hover"));
                    return true;
                };
                point_at(bounds(&button));
                pointed = true;
                return false;
            }
            if elapsed < Duration::from_millis(350) {
                return false;
            }
            check(
                visible(w, &app.active_id(), id),
                &format!("{id} stays visible"),
            );
            message_tooltip(w, label, id.starts_with("work:"));
            if let Some((out, name, theme)) = &capture {
                crate::e2e::gallery::verify_theme(name, theme);
                shot(out, name);
            }
            true
        }),
    )
}

fn pill(id: &'static str, outside: bool, bridge: bool) -> Stage {
    (
        "check message action placement",
        Box::new(move |app, w, _| {
            let pane = app.active_id();
            let Some((bubble, bar)) = item(w, &pane, &format!("row:{id}"))
                .map(|e| bounds(&e))
                .zip(layout_proofs::reply_pill(w, &pane, id))
            else {
                check(false, &format!("missing bubble or hover pill for {id}"));
                return true;
            };
            let copy = format!("msg-copy:{id}");
            if outside {
                check(
                    bar.0 > bubble.right() && bar.1 >= bubble.1 && bar.bottom() <= bubble.bottom(),
                    &format!("{id} pill {bar:?} fits along the outer edge of {bubble:?}"),
                );
            } else {
                check(
                    bubble.shows(Some(bar), 1.) && bar.2 > bar.3,
                    &format!("{id} horizontal fallback {bar:?} fits inside {bubble:?}"),
                );
            }
            if bridge {
                check(
                    bar.3 > bar.2,
                    &format!("{id} multi-action pill is vertical"),
                );
                let y = bar.1 + 1.;
                for (area, x, y) in [
                    ("edge of bubble", bubble.right() - 1., y),
                    ("gutter gap", (bubble.right() + bar.0) / 2., y),
                    ("pill padding", bar.0 + 1., y),
                ] {
                    headless::pointer_move(x, y);
                    check(
                        visible(w, &pane, &copy),
                        &format!("{id} stays active across {area}"),
                    );
                }
                let first = item(w, &pane, &copy).map(|e| bounds(&e));
                let second = item(w, &pane, &format!("msg-panel:{id}")).map(|e| bounds(&e));
                if let Some((first, second)) = first.zip(second) {
                    headless::pointer_move(
                        first.0 + first.2 / 2.,
                        (first.bottom() + second.1) / 2.,
                    );
                    check(
                        first.bottom() < second.1 && visible(w, &pane, &copy),
                        &format!("{id} stays active between the action buttons"),
                    );
                } else {
                    check(
                        false,
                        &format!("{id} is missing the first two action buttons"),
                    );
                }
            }
            if id == "r2" || id == "f-0" {
                check(
                    bubble.3 < 70.,
                    &format!("{id} retains its short bubble height ({})", bubble.3),
                );
            }
            true
        }),
    )
}

pub fn message_actions(out: String) {
    let mut stages: Vec<Stage> = vec![
        (
            "load themed message fixture",
            Box::new(|app, w, _| {
                if app.engine.borrow().connection_state() != "live"
                    || app.engine.borrow().roster().find(SESSION).is_none()
                {
                    return false;
                }
                let mut turns = tagged_rows();
                for turn in turns.as_array_mut().expect("turn fixture") {
                    if turn["id"] == "f-1" {
                        turn["text"] = json!(
                            "**The build is green.**\n\nThe release build and the smoke tests passed on Linux and macOS.\n\nI also checked the startup logs and found no errors.\n\nThe package is ready to review."
                        );
                    }
                }
                control(
                    "/__control/turns",
                    &json!({"session": SESSION, "turns": turns}),
                )
                .expect("message fixture");
                control(
                    "/__control/agent",
                    &json!({"session": SESSION, "set": {"chat_view": "conversation"}}),
                )
                .expect("set conversation view");
                control("/__control/chat-view", &json!({"on": true}))
                    .expect("offer conversation view");
                w.invoke_chat_chosen(SESSION.into());
                let app = app_now();
                crate::look::set_pref(&app, w, "navrail", "off");
                crate::look::set_pref(&app, w, "reducedmotion", "on");
                app.engine.borrow_mut().set_reading_theme("lemon-pop");
                app.engine.borrow_mut().reconnect();
                true
            }),
        ),
        (
            "wait for the finished turn",
            Box::new(|app, _, _| {
                let ready = row("f-1").is_some_and(|r| r.can_open_panel && !r.work_key.is_empty());
                if ready {
                    app.focus_transcript();
                }
                ready
            }),
        ),
        reveal("f-1"),
        pill("f-1", true, true),
        tooltip("msg-copy:f-1", "Copy message", None),
        tooltip(
            "msg-panel:f-1",
            "Open in side panel",
            Some((out.clone(), "lemon-pop-hover-tooltip", "lemon-pop")),
        ),
        tooltip("msg-save-artifact:f-1", "Save as artifact", None),
        tooltip("work:f-1", "Show work", None),
        (
            "set dark theme",
            Box::new(|app, _, _| {
                headless::pointer_exit();
                app.engine
                    .borrow_mut()
                    .set_reading_theme("obsidian-frost-dark");
                crate::pump();
                true
            }),
        ),
        reveal("f-1"),
        pill("f-1", true, true),
        tooltip(
            "work:f-1",
            "Show work",
            Some((
                out.clone(),
                "obsidian-frost-hover-tooltip",
                "obsidian-frost-dark",
            )),
        ),
        reveal("r2"),
        pill("r2", true, false),
        tooltip("msg-copy:r2", "Copy message", None),
        reveal("f-0"),
        pill("f-0", false, false),
        tooltip("work:f-0", "Show work", None),
        reveal("u-1"),
        tooltip("msg-copy:u-1", "Copy message", None),
        (
            "show work and copy on the same outgoing bubble",
            Box::new(|app, _, _| {
                headless::pointer_exit();
                let messages = app.active_messages().expect("active messages");
                let (index, mut prompt) = messages
                    .iter()
                    .enumerate()
                    .find(|(_, r)| r.id == "u-1")
                    .expect("user prompt");
                prompt.work_key = "live:work:t-1".into();
                messages.set_row_data(index, prompt);
                true
            }),
        ),
        reveal("u-1"),
        (
            "check outgoing action separation",
            Box::new(|app, w, _| {
                let pane = app.active_id();
                let copy = item(w, &pane, "msg-copy:u-1").map(|e| bounds(&e));
                let work = item(w, &pane, "work:u-1").map(|e| bounds(&e));
                check(
                    work.zip(copy).is_some_and(|(work, copy)| {
                        work.bottom() < copy.1 && (work.0 - copy.0).abs() < 0.5
                    }),
                    &format!("outgoing work {work:?} and copy {copy:?} stack without overlap"),
                );
                true
            }),
        ),
        tooltip("work:u-1", "Show work", None),
        (
            "open a narrow split pane",
            Box::new(|app, _, _| {
                headless::pointer_exit();
                app.engine.borrow_mut().set_reading_theme("lemon-pop");
                crate::pump();
                headless::press_with(&[Key::Control, Key::Alt], "v");
                true
            }),
        ),
        (
            "set split ratio",
            Box::new(|_, w, _| {
                let Some(split) = w.get_splits().row_data(0) else {
                    return false;
                };
                w.invoke_resize_split(split.id, 0.34);
                true
            }),
        ),
        (
            "focus the narrow pane",
            Box::new(|app, _, _| {
                if view().x > 0. {
                    headless::press_with(&[Key::Control, Key::Alt], Key::LeftArrow);
                    return false;
                }
                app.focus_transcript();
                (view().width - 0.34).abs() < 0.01
            }),
        ),
        reveal("f-1"),
        pill("f-1", false, false),
        (
            "check full reading width below the action strip",
            Box::new(|app, w, _| {
                layout_proofs::long_reply_clearance(w, &app.active_id(), "f-1");
                true
            }),
        ),
        tooltip(
            "msg-panel:f-1",
            "Open in side panel",
            Some((out, "narrow-pane-fallback", "lemon-pop")),
        ),
        tooltip("msg-save-artifact:f-1", "Save as artifact", None),
        (
            "leave gutter space partly occupied by the scrollbar track",
            Box::new(|_, w, _| {
                let Some(split) = w.get_splits().row_data(0) else {
                    return false;
                };
                headless::pointer_exit();
                w.invoke_resize_split(split.id, 0.73);
                true
            }),
        ),
        reveal("f-1"),
        pill("f-1", false, false),
        (
            "make the split just wide enough for two controls",
            Box::new(|_, w, _| {
                let Some(split) = w.get_splits().row_data(0) else {
                    return false;
                };
                headless::pointer_exit();
                w.window().set_size(slint::LogicalSize::new(1040., 1250.));
                w.invoke_resize_split(split.id, 0.15);
                true
            }),
        ),
        reveal("f-1"),
        (
            "check the two-by-two action wrap",
            Box::new(|app, w, _| {
                let pane = app.active_id();
                let buttons: Option<Vec<_>> =
                    ["msg-copy", "work", "msg-panel", "msg-save-artifact"]
                        .into_iter()
                        .map(|id| item(w, &pane, &format!("{id}:f-1")).map(|e| bounds(&e)))
                        .collect();
                let Some(buttons) = buttons else {
                    check(false, "missing controls in the two-by-two action wrap");
                    return true;
                };
                let [copy, work, panel, save] = buttons.as_slice() else {
                    unreachable!()
                };
                check(
                    (copy.1 - work.1).abs() < 0.5
                        && (panel.1 - save.1).abs() < 0.5
                        && (copy.0 - panel.0).abs() < 0.5
                        && (work.0 - save.0).abs() < 0.5
                        && copy.right() < work.0
                        && copy.bottom() < panel.1,
                    &format!(
                        "the reply action grid has Copy and Work above Panel and Save: {buttons:?}"
                    ),
                );
                true
            }),
        ),
        tooltip("msg-panel:f-1", "Open in side panel", None),
    ];
    // The pointer must also dismiss a painted hint when leaving the row.
    stages.push((
        "leave the action pill",
        Box::new(|_, w, _| {
            headless::pointer_exit();
            check(
                ElementQuery::from_root(w)
                    .match_predicate(|e| e.accessible_id().as_deref() == Some("tooltip-overlay"))
                    .find_first()
                    .is_none(),
                "leaving the row clears its tooltip",
            );
            true
        }),
    ));
    run_stages(stages);
}
