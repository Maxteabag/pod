//! A followable reply is nearly as tall as the viewport. The next send
//! must never pull it back to the top when the outgoing rows arrive.
use slint::Model;

use super::*;

fn reply(id: &str, lines: usize) -> String {
    // Adjacent bullets grow by one rendered line. A full paragraph gap
    // can skip the entire interval from 94% to 100% of a short viewport.
    let text = (0..lines).map(|n| format!("• Line {n} of the reply.")).collect::<Vec<_>>().join("\n\n");
    upsert("rachel", json!([{"id": id, "role": "assistant", "text": text}]));
    text
}

fn watch_send(reading: bool, batch: bool) -> impl FnMut(&crate::App, &crate::AppWindow, Duration) -> bool {
    let frames = Rc::new(RefCell::new(Vec::new()));
    let mut journal = None;
    let mut projected = None;
    move |app, _, elapsed| {
        if journal.is_none() {
            let anchor = reading.then(anchor_now).flatten();
            let pane = app.active_id();
            let capture = frames.clone();
            headless::after_draw(Some(Box::new(move || {
                let frame = report();
                let gap = crate::scroll_journal::last_view(&pane)
                    .map(|(offset, content, viewport)| offset - (viewport - content).min(0.0));
                let moved = anchor.as_ref().map(|a| anchor_moved(a).0);
                if (reading && (frame.follows || moved != Some(true)))
                    || (!reading && (!frame.follows || !frame.at_end || gap.is_none_or(|g| g.abs() > 1.0)))
                {
                    capture.borrow_mut().push((headless::frames_drawn(), frame.offset, frame.follows, frame.at_end, gap, moved));
                }
            })));
            journal = Some(crate::scroll_journal::logged().len());
            if batch {
                // Replay a Host update as one publication of the pane's
                // row model. The Running row already follows the prompt,
                // so the tail never contains a standalone user row.
                let model = app.active_messages().expect("the transcript is mounted");
                let mut user = model.iter().find(|row| row.author == "user").expect("history has user rows");
                user.id = "scroll-send-pending".into();
                user.pending = true;
                projected = Some((model.row_count(), user.clone()));
                model.push(user);
                model.push(crate::MessageRow {
                    id: "scroll-send-running".into(),
                    author: "live".into(),
                    live: crate::LiveRow { kind: "fold".into(), title: "Running".into(), ..Default::default() },
                    ..Default::default()
                });
            } else {
                headless::press(slint::platform::Key::Return);
            }
            return false;
        }
        if elapsed >= Duration::from_millis(700) && let Some((index, mut user)) = projected.take() {
            user.id = "scroll-send-durable".into();
            user.pending = false;
            app.active_messages().expect("the transcript is mounted").set_row_data(index, user);
        }
        if elapsed < Duration::from_millis(2200) { return false; }
        headless::after_draw(None);
        let log = crate::scroll_journal::logged();
        let moves = &log[journal.unwrap()..];
        let bad = frames.borrow();
        if batch {
            check(has_row("scroll-send-durable") && has_row("scroll-send-running"), "the durable prompt replaced the optimistic row under Running");
        } else {
            check(app.active_draft().is_empty(), "Return sent the composer draft");
        }
        check(bad.is_empty(), &format!("every send frame holds its scroll position ({} bad, first {:?})", bad.len(), bad.first()));
        check(!moves.iter().any(|c| matches!(c.as_str(), "follow-stop" | "reply-position" | "unexplained")), &format!("no old reply pulls the scroll position during send: {moves:?}"));
        true
    }
}

pub(in crate::e2e) fn scroll_send_check() {
    let mut stages: Vec<Stage> = vec![
        ("history", Box::new(|app, _, _| {
            if app.engine.borrow().conversation("rachel").is_none() { return false; }
            check(control("/__control/rich", &json!({"session": "rachel", "count": 120, "stamp_step": 60})).is_ok(), "the Host fills the chat with varied rows");
            true
        })),
        ("history loaded", Box::new(|app, window, elapsed| {
            if rows(window).len() < 120 || elapsed < Duration::from_millis(700) { return false; }
            app.to_latest();
            true
        })),
    ];
    for (index, (draft, scroll_on_send, reading, batch)) in [
        ("A short follow-up", false, false, false),
        ("A multiline follow-up\nwith a second line\nand a third line\nand a fourth", true, false, false),
        ("A follow-up while reading\nwith a second line\nand a third line\nand a fourth", false, true, false),
        ("", false, false, true),
    ].into_iter().enumerate() {
        let id = format!("scroll-send-old-{index}");
        let old = id.clone();
        stages.push(("draft and short reply", Box::new(move |app, window, _| {
            if clarp_core::prefs::flag(app.engine.borrow().settings(), "scrollonsend") != scroll_on_send {
                crate::settings_view::change(&app_now(), window, "scrollonsend", 1);
            }
            app.to_latest();
            app.focus_composer();
            app.set_draft_at(&app.active_id(), draft, draft.len());
            reply(&old, 1);
            true
        })));
        let mut lines = 1;
        let mut pending = None::<String>;
        let mut previous_height = 0.0;
        stages.push(("reply almost fills viewport", Box::new(move |app, _, elapsed| {
            if elapsed < Duration::from_millis(500) || pending.as_ref().is_some_and(|text| !holds(&id, text)) {
                return false;
            }
            let geo = geometry();
            let Some((top, bottom)) = geo.find(&id) else { return false };
            let height = bottom - top;
            let viewport = geo.bottom - geo.top;
            // Wait for the latest Host update to reach layout before
            // requesting more text, even on a slow software frame.
            if height <= previous_height || viewport <= 0.0 { return false; }
            if height < viewport * 0.94 && report().follows {
                lines += if height < viewport * 0.75 { 3 } else { 1 };
                previous_height = height;
                pending = Some(reply(&id, lines));
                return false;
            }
            check(report().follows && report().at_end && height >= viewport * 0.94 && height < viewport, &format!("old reply {id} is armed and followed ({height:.1}px in {viewport:.1}px)"));
            if reading { app.scroll_by(-500.0); }
            true
        })));
        let mut watch = watch_send(reading, batch);
        stages.push(("send without moving up", Box::new(move |app, window, elapsed| {
            if elapsed < Duration::from_millis(300) { return false; }
            watch(app, window, elapsed)
        })));
    }
    run_stages(stages);
}
