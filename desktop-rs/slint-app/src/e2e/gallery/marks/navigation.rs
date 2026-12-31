use super::*;

/// A delayed result belongs to the Find that issued it, even if a second
/// visible pane has the same session and message IDs.
pub(in crate::e2e::gallery) fn focus(stages: &mut Vec<Stage>) {
    stages.push((
        "start Find",
        Box::new(|_, _, _| {
            headless::press_with(&[Key::Control], "f");
            true
        }),
    ));
    stages.push((
        "immediate return before debounce",
        Box::new(|_, w, _| {
            if !crate::find_view::focused(w) || element("find-field").is_none() {
                return false;
            }
            headless::type_text("hel");
            check(
                click("composer-editor") && click("find-field"),
                "leave and immediately refocus Find",
            );
            headless::press(Key::Return);
            true
        }),
    ));
    stages.push((
        "Enter requests the pending hit",
        Box::new(|app, w, t| {
            if t < Duration::from_millis(600) {
                return false;
            }
            check(
                w.global::<FindBridge>().get_total() == 2 && app.marked_row() == "r2",
                "an explicit Enter after returning still navigates",
            );
            check(click("find-close"), "close before splitting");
            let left = app.active_id();
            app.engine.borrow_mut().with_panes(|p| {
                p.split_active("vertical", &clarp_core::chat_key::Session::new("rachel"));
                p.focus_pane(&left);
            });
            crate::pump();
            true
        }),
    ));
    stages.push((
        "open in the first copy",
        Box::new(|app, _, t| {
            if app
                .panes
                .iter()
                .filter(|p| p.shown && p.session == "rachel")
                .count()
                != 2
                || t < Duration::from_millis(350)
            {
                return false;
            }
            headless::press_with(&[Key::Control], "f");
            true
        }),
    ));
    stages.push((
        "switch before the first answer",
        Box::new(|app, w, _| {
            if !crate::find_view::focused(w) {
                return false;
            }
            headless::type_text("hel");
            let Some(peer) = app.panes.iter().find(|p| p.shown && !p.active) else {
                return false;
            };
            app.engine
                .borrow_mut()
                .with_panes(|p| p.focus_pane(&peer.id));
            crate::pump();
            true
        }),
    ));
    stages.push((
        "the other copy stays still",
        Box::new(|app, w, t| {
            let bar = w.global::<FindBridge>();
            if t < Duration::from_millis(700) || bar.get_total() != 2 {
                return false;
            }
            check(
                bar.get_pane() != app.active_id() && app.marked_row().is_empty(),
                "the late result cannot select an equal row in the other pane",
            );
            check(
                click("find-close"),
                "close the search in the original split",
            );
            true
        }),
    ));
    paging(stages);
}

fn paging(stages: &mut Vec<Stage>) {
    stages.push((
        "open a chat longer than a page",
        Box::new(|app, window, _| {
            let Some(other) = app.panes.iter().find(|p| !p.active && p.shown) else {
                return false;
            };
            app.engine
                .borrow_mut()
                .with_panes(|p| p.close_pane(&other.id));
            crate::pump();
            let turns: Vec<_> = (0..700)
                .map(|i| {
                    let role = if i % 2 == 0 { "user" } else { "assistant" };
                    json!({"id":format!("older-{i}"), "role":role, "text":format!("Note {i}")})
                })
                .collect();
            let history = json!({"session":"mike","turns":turns});
            check(
                control("/__control/turns", &history).is_ok(),
                "seed older messages",
            );
            window.invoke_chat_chosen("mike".into());
            true
        }),
    ));
    // Dismiss two different jumps, each before its own page is pumped.
    for by_key in [false, true] {
        cancel_page(stages, by_key);
    }
}

fn cancel_page(stages: &mut Vec<Stage>, by_key: bool) {
    let target = Rc::new(RefCell::new(String::new()));
    let start = target.clone();
    stages.push((
        "leave immediately after requesting older history",
        Box::new(move |app, _, elapsed| {
            if elapsed < Duration::from_millis(650)
                || app.active_session() != "mike"
                || app.engine.borrow().log_waiting("mike")
            {
                return false;
            }
            let before = app.engine.borrow().conversation("mike").and_then(|chat| {
                chat.rows()
                    .first()?
                    .id
                    .strip_prefix("older-")?
                    .parse::<usize>()
                    .ok()
            });
            let Some(at) = before.and_then(|n| n.checked_sub(1)) else {
                return false;
            };
            let id = format!("older-{at}");
            crate::search_view::reveal(&app_now(), "mike", &id);
            check(
                crate::search_view::seeking_message("mike"),
                "the jump is still waiting for its page",
            );
            *start.borrow_mut() = id;
            if by_key {
                headless::press(Key::Escape);
            } else {
                check(
                    click("composer-editor"),
                    "return to typing before the response is pumped",
                );
            }
            check(
                !crate::search_view::seeking_message("mike"),
                &format!("the outstanding page cannot take the viewport back (Escape={by_key})"),
            );
            true
        }),
    ));
    stages.push((
        "the page arrived after dismissal",
        Box::new(move |app, _, elapsed| {
            if elapsed < Duration::from_millis(600)
                || app
                    .engine
                    .borrow()
                    .conversation("mike")
                    .is_none_or(|c| c.index_of(target.borrow().as_str()).is_none())
            {
                return false;
            }
            check(
                app.marked_row().is_empty()
                    && report().at_end
                    && if by_key {
                        report().transcript_focused
                    } else {
                        report().composer_focused
                    },
                &format!("the message loaded without a surprise jump (Escape={by_key})"),
            );
            true
        }),
    ));
}
