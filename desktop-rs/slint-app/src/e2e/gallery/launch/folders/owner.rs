//! A retained profile can outlive the Host behind its address. Exercise
//! Relaunch before the replacement roster arrives, even if both Hosts
//! use the same session name and agent ID.
use super::*;

fn hold_roster(hold: bool) {
    check(
        control("/__control/hold-roster", &json!({"hold":hold})).is_ok(),
        "control the next roster response",
    );
}

fn workspace(path: &str, announce: bool) {
    check(
        control(
            "/__control/agent",
            &json!({"session":"rachel","set":{"cwd":path},"announce":announce}),
        )
        .is_ok(),
        "seed the profile workspace",
    );
}

fn showing(app: &crate::App, path: &str) -> bool {
    app.engine
        .borrow()
        .roster()
        .find("rachel")
        .is_some_and(|a| a.working_directory == path)
}

pub(super) fn stages(stages: &mut Vec<Stage>) {
    stages.push((
        "seed the previous profile",
        Box::new(|_, _, _| {
            workspace("/prior-owner", true);
            true
        }),
    ));
    stages.push((
        "replace the Host but hold its roster",
        Box::new(|app, _, _| {
            if !showing(app, "/prior-owner") {
                return false;
            }
            hold_roster(true);
            workspace("/current-owner", false);
            check(
                control("/__control/server-id", &json!({"server_id":"fourth"})).is_ok(),
                "replace the Host before the next roster",
            );
            app.engine.borrow_mut().reconnect();
            crate::pump();
            true
        }),
    ));
    let mut before = None;
    stages.push((
        "try the retained profile on the new Host",
        Box::new(move |app, w, t| {
            if t < Duration::from_millis(300)
                || app.engine.borrow().confirmed_server_id() != Some("fourth")
                || !app.engine.borrow().model_catalog_loaded()
            {
                return false;
            }
            if let Some((count, when)) = before {
                if t - when < Duration::from_millis(400) {
                    return false;
                }
                let reads = requests("GET", "/dirs");
                check(
                    reads.len() == count
                        && !reads.iter().any(|r| r["query"]["path"] == "/prior-owner"),
                    "the replacement Host receives no folder lookup from the previous profile",
                );
                check(
                    posts("/agents").len() == 2,
                    "a retained profile cannot submit to the new Host",
                );
                hold_roster(false);
                return true;
            }
            check(
                showing(app, "/prior-owner"),
                "the previous roster is still displayed",
            );
            before = Some((requests("GET", "/dirs").len(), t));
            launch_view::open_start_agent(&app_now(), w, "rachel", "Rachel");
            if w.get_overlay() == launch_view::START {
                let start = w.global::<StartAgent>();
                check(
                    !start.get_can_start(),
                    "the previous workspace cannot enable Relaunch",
                );
                start.invoke_start();
            }
            false
        }),
    ));
    stages.push((
        "open the verified replacement profile",
        Box::new(|app, w, t| {
            if t < Duration::from_millis(350) || !showing(app, "/current-owner") {
                return false;
            }
            check(
                w.get_overlay() != launch_view::START
                    && !requests("GET", "/dirs")
                        .iter()
                        .any(|r| r["query"]["path"] == "/prior-owner"),
                "the new roster cannot adopt the previous draft",
            );
            launch_view::open_start_agent(&app_now(), w, "rachel", "Rachel");
            true
        }),
    ));
    stages.push((
        "the replacement can use its own workspace",
        Box::new(|_, w, t| {
            let start = w.global::<StartAgent>();
            if t < Duration::from_millis(350) || start.get_suggestions().row_count() != 2 {
                return false;
            }
            check(
                start.get_workspace() == "/current-owner"
                    && start.get_can_start()
                    && start
                        .get_suggestions()
                        .row_data(1)
                        .is_some_and(|r| r.path == "/current-owner/two")
                    && posts("/agents").len() == 2,
                "Relaunch recovers on the replacement's own profile",
            );
            start.invoke_cancel();
            true
        }),
    ));
}
