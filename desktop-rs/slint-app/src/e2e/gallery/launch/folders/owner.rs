//! A retained profile can outlive the Host behind its address. Exercise
//! Relaunch before the replacement roster arrives, even if both Hosts
//! use the same session name and agent ID.
use clarp_core::chat_key::Session;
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

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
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
            if t < Duration::from_millis(350)
                || !showing(app, "/current-owner")
                || !app.engine.borrow().relaunch_roster_ready()
            {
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
    let out = out.to_owned();
    stages.push((
        "the replacement can use its own workspace",
        Box::new(move |_, w, t| {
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
            shot(&out, "folder-verified-profile");
            start.invoke_cancel();
            true
        }),
    ));
    after_forget(stages);
}

// Let a different roster actually arrive before server-info. Retain the
// same URL, session and agent ID throughout the handoff.
fn after_forget(stages: &mut Vec<Stage>) {
    stages.push((
        "forget the connected Host and race identity with a roster",
        Box::new(|app, _, _| {
            let address = app.engine.borrow().base_url().to_owned();
            app.engine.borrow_mut().forget_saved_host(&address);
            check(
                app.engine
                    .borrow()
                    .saved_hosts()
                    .iter()
                    .all(|h| h.url != address),
                "the current Host no longer has a saved identity",
            );
            check(
                control(
                    "/__control/chat-read-feature",
                    &json!({"enabled": false, "hold": true}),
                )
                .is_ok(),
                "hold identity after Forget",
            );
            workspace("/before-identification", false);
            app.engine.borrow_mut().reconnect();
            crate::pump();
            true
        }),
    ));
    stages.push((
        "the previous Host supplied the early roster",
        Box::new(|app, _, _| {
            if !showing(app, "/before-identification") {
                return false;
            }
            check(
                app.engine.borrow().confirmed_server_id().is_none(),
                "the early roster arrived before the identity reply",
            );
            hold_roster(true);
            workspace("/verified", false);
            check(
                control("/__control/server-id", &json!({"server_id":"fifth"})).is_ok()
                    && control("/__control/chat-read-feature", &json!({"enabled":false})).is_ok(),
                "confirm a replacement with its own roster still held",
            );
            true
        }),
    ));
    let mut probe = None;
    stages.push((
        "the early roster cannot follow the new identity",
        Box::new(move |app, w, t| {
            if app.engine.borrow().confirmed_server_id() != Some("fifth")
                || !app.engine.borrow().model_catalog_loaded()
            {
                return false;
            }
            if let Some((when, dirs, favorites)) = probe {
                if t - when < Duration::from_millis(400) {
                    return false;
                }
                check(
                    requests("GET", "/dirs").len() == dirs
                        && requests("GET", "/favorite-paths").len() == favorites
                        && posts("/agents").len() == 2,
                    "no directory, favorite or launch request leaks from the early profile",
                );
                hold_roster(false);
                return true;
            }
            check(
                showing(app, "/before-identification")
                    && !app.engine.borrow().relaunch_roster_ready(),
                "the early profile stays unverified after Forget",
            );
            probe = Some((
                t,
                requests("GET", "/dirs").len(),
                requests("GET", "/favorite-paths").len(),
            ));
            launch_view::open_start_agent(&app_now(), w, "rachel", "Rachel");
            if w.get_overlay() == launch_view::START {
                let start = w.global::<StartAgent>();
                check(
                    !start.get_can_start(),
                    "Relaunch waits for the verified profile",
                );
                start.invoke_start();
            }
            false
        }),
    ));
    stages.push((
        "open Relaunch from the verified profile",
        Box::new(|app, w, _| {
            if !showing(app, "/verified") || !app.engine.borrow().relaunch_roster_ready() {
                return false;
            }
            check(
                w.get_overlay() != launch_view::START
                    && !requests("GET", "/dirs")
                        .iter()
                        .any(|r| r["query"]["path"] == "/before-identification"),
                "a verified roster does not inherit the provisional draft",
            );
            crate::profile_view::open(&app_now(), w, "rachel");
            check(
                crate::profile_view::session() == "rachel" && w.get_overlay() == "profile",
                "the replacement Host's profile is open",
            );
            // The active pane can change under an open profile.
            app.engine.borrow_mut().select(&Session::new("mike"));
            check(
                app.engine.borrow().selected_session() == "mike"
                    && crate::profile_view::session() == "rachel",
                "a different active chat cannot change the owner of a profile action",
            );
            w.global::<crate::ProfileBridge>().invoke_relaunch();
            true
        }),
    ));
    stages.push((
        "submit the replacement Host's profile",
        Box::new(|_, w, t| {
            let start = w.global::<StartAgent>();
            if t < Duration::from_millis(350) || start.get_suggestions().row_count() != 2 {
                return false;
            }
            check(
                w.get_overlay() == launch_view::START
                    && start.get_workspace() == "/verified"
                    && start.get_can_start()
                    && posts("/agents").len() == 2,
                "only the verified profile can submit after Forget",
            );
            start.invoke_start();
            true
        }),
    ));
    stages.push((
        "inspect the replacement request",
        Box::new(|_, w, _| {
            let sent = posts("/agents");
            if sent.len() < 3 || !w.get_overlay().is_empty() {
                return false;
            }
            let body = &sent[2]["body"];
            check(
                sent.len() == 3
                    && body["replace_sid"] == "rachel"
                    && body["cwd"] == "/verified"
                    && body["name"] == "Rachel"
                    && body["backend"] == "claude",
                &format!("the replacement receives exactly one verified Relaunch {body}"),
            );
            true
        }),
    ));
    stages.push((
        "open a draft before the session name is reused",
        Box::new(|_, w, _| {
            launch_view::open_start_agent(&app_now(), w, "rachel", "Rachel");
            check(
                w.get_overlay() == launch_view::START && w.global::<StartAgent>().get_can_start(),
                "a draft is ready for the original agent",
            );
            check(
                control(
                    "/__control/agent",
                    &json!({"session":"rachel","set":{"agent_id":"replacement-id"}}),
                )
                .is_ok(),
                "reuse the session for another agent on this Host",
            );
            true
        }),
    ));
    stages.push((
        "the new agent cannot inherit the open draft",
        Box::new(|app, w, _| {
            if !app
                .engine
                .borrow()
                .relaunch_agent("rachel")
                .is_some_and(|a| a.agent_id == "replacement-id")
            {
                return false;
            }
            check(
                w.get_overlay() != launch_view::START && posts("/agents").len() == 3,
                "changing the agent ID closes the old draft without a launch",
            );
            true
        }),
    ));
}
