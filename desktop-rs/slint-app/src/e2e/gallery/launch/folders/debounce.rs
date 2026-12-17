//! A delayed workspace lookup must not shorten a newer edit's debounce.
use super::*;

pub(super) fn reads(path: &str) -> (usize, usize) {
    let count = |route: &str, field: &str| {
        requests("GET", route)
            .iter()
            .filter(|r| r["query"][field] == path)
            .count()
    };
    (count("/dirs", "path"), count("/past-sessions", "cwd"))
}

fn edit(path: &str) {
    headless::press_with(&[Key::Control], "a");
    headless::type_text(path);
}

pub(super) fn stages(stages: &mut Vec<Stage>) {
    stages.push((
        "hold the live Host through successive edits",
        Box::new(|_, _, _| {
            check(
                control(
                    "/__control/chat-read-feature",
                    &json!({"enabled":false,"hold":true}),
                )
                .is_ok()
                    && control(
                        "/__control/event",
                        &json!({"type":"server-version","version":"9.9.11"}),
                    )
                    .is_ok(),
                "hold a second live identity reply",
            );
            true
        }),
    ));
    stages.push((
        "queue a workspace lookup behind the live check",
        Box::new(|app, w, _| {
            if app.engine.borrow().confirmed_server_id().is_some() {
                return false;
            }
            edit("/waiting");
            let start = w.global::<StartAgent>();
            check(
                start.get_editing_workspace() && start.get_workspace() == "/waiting",
                "the first edit starts its timer",
            );
            true
        }),
    ));
    stages.push((
        "confirm the Host during a newer edit",
        Box::new(|app, w, _| {
            let start = w.global::<StartAgent>();
            if start.get_editing_workspace() {
                return false;
            }
            check(
                app.engine.borrow().confirmed_server_id().is_none() && reads("/waiting") == (0, 0),
                "the expired edit could not query the unconfirmed Host",
            );
            edit("/typing");
            // Keep this interval open past the stage timeout so rendering
            // load cannot decide the order. The next key starts a normal timer.
            launch_view::SUGGESTION_TIMER.with(|timer| {
                check(timer.running(), "a newer workspace edit is active");
                timer.set_interval(Duration::from_secs(30));
            });
            check(
                control("/__control/chat-read-feature", &json!({"enabled":false})).is_ok(),
                "release identity inside the newer edit",
            );
            true
        }),
    ));
    stages.push((
        "do not show transient folder or history rows",
        Box::new(|app, w, t| {
            if t < Duration::from_millis(350) || app.engine.borrow().confirmed_server_id().is_none()
            {
                return false;
            }
            let start = w.global::<StartAgent>();
            check(
                start.get_workspace() == "/typing"
                    && start.get_editing_workspace()
                    && start.get_suggestions().row_count() == 0
                    && start.get_past_sessions().row_count() == 0
                    && reads("/typing") == (0, 0)
                    && !start.get_can_start(),
                "identity confirmation leaves the newer edit and its timer intact",
            );
            check(
                requests("GET", "/favorite-paths").len() == 3,
                "a live confirmation does not refresh favorites",
            );
            app.engine.borrow_mut().reconnect();
            crate::pump();
            true
        }),
    ));
    stages.push((
        "a full reconnect reloads favorites independently of an edit",
        Box::new(|app, w, _| {
            let start = w.global::<StartAgent>();
            if app.engine.borrow().confirmed_server_id().is_none()
                || !app.engine.borrow().model_catalog_loaded()
                || start.get_favorites().row_count() != FAVORITES.len()
            {
                return false;
            }
            check(
                start.get_editing_workspace()
                    && requests("GET", "/favorite-paths").len() == 4
                    && reads("/typing") == (0, 0),
                "the endpoint reset refreshes favorites without interrupting typing",
            );
            headless::type_text("x");
            true
        }),
    ));
    stages.push((
        "only the settled path supplies choices",
        Box::new(|_, w, _| {
            let start = w.global::<StartAgent>();
            if start.get_editing_workspace()
                || start.get_suggestions().row_count() != 2
                || start.get_past_sessions().row_count() != 1
            {
                return false;
            }
            check(
                start.get_workspace() == "/typingx"
                    && start
                        .get_suggestions()
                        .row_data(1)
                        .is_some_and(|r| r.path == "/typingx/two")
                    && start
                        .get_past_sessions()
                        .row_data(0)
                        .is_some_and(|r| r.cwd == "/typingx")
                    && reads("/waiting") == (0, 0)
                    && reads("/typing") == (0, 0)
                    && reads("/typingx") == (1, 1)
                    && requests("GET", "/favorite-paths").len() == 4
                    && !start.get_can_start()
                    && posts("/agents").is_empty(),
                "one folder and history request for the last edit without reloading favorites",
            );
            true
        }),
    ));
}
