//! A second cut while the first comparison is still visible. The pane
//! model is in creation order, the split tree is in layout order.
use clarp_core::chat_key::ChatKey;
use clarp_core::chat_key::Session;
use super::{SESSION, Stage, check, control, frame, has, posts, press, run_stages, shot, view};
use serde_json::json;
use slint::Model;
use std::time::Duration;

fn rendered_matches_layout(app: &crate::App) -> bool {
    let mut layout = app.pane_drafts();
    let mut rendered: Vec<_> = app
        .panes
        .iter()
        .map(|p| (p.id.to_string(), p.session.to_string(), p.draft.to_string()))
        .collect();
    layout.sort();
    rendered.sort();
    layout.len() == 3 && rendered == layout
}

fn points_at(session: &str, cut: &str) -> bool {
    let v = view();
    v.branch_links
        .row_data(v.branch_index as usize)
        .is_some_and(|link| {
            link.value == session
                && link.cut == cut
                && link.label.contains(session)
                && link.compact == session
        })
}

pub fn sibling_check(out: String) {
    let stages: Vec<Stage> = vec![
        (
            "enable branches",
            Box::new(|app, _, _| {
                if !has("r4") {
                    return false;
                }
                check(
                    control("/__control/chat-view", &json!({"on":true,"branches":true})).is_ok(),
                    "enable forks for the source",
                );
                app.engine.borrow_mut().reconnect();
                true
            }),
        ),
        (
            "first cut",
            Box::new(|app, window, _| {
                if !app.engine.borrow().branch_ready(SESSION) {
                    return false;
                }
                check(super::branches::fork_from_mark(app, window, "r1"), "fork the first question");
                true
            }),
        ),
        (
            "draft in the first fork",
            Box::new(|app, _, _| {
                if view().session != "fork-2" || !has("fork-2-0") {
                    return false;
                }
                app.set_draft_at(&app.active_id(), "Hourly", 6);
                check(
                    press(&format!("branch-jump:{}", app.active_id())),
                    "return from the first fork",
                );
                true
            }),
        ),
        (
            "second cut",
            Box::new(|app, window, _| {
                if view().session != SESSION
                    || !app.engine.borrow().branch_ready(SESSION)
                {
                    return false;
                }
                check(
                    super::branches::fork_from_mark(app, window, "r3"),
                    "fork at the later decision without closing the first pane",
                );
                true
            }),
        ),
        (
            "second fork visible",
            Box::new(|app, window, elapsed| {
                if view().session != "fork-3"
                    || !has("fork-3-2")
                    || elapsed < Duration::from_millis(300)
                {
                    return false;
                }
                app.set_draft_at(&app.active_id(), "Nightly", 7);
                check(
                    rendered_matches_layout(app),
                    "three distinct panes keep their own chats and drafts",
                );
                let source = window.get_chats().iter().find(|row| row.session == SESSION).unwrap();
                check(
                    source.fork_count == 2 && source.fold_count == 0,
                    "the source still owns two forks without adding a helper",
                );
                for session in [SESSION, "fork-2", "fork-3"] {
                    let row = window.get_chats().iter().find(|row| row.session == session).unwrap();
                    crate::e2e::navigation_checks::check_sidebar_text(window, session, &row.preview, true);
                    let description = super::element(&format!("sidebar-row:{session}"))
                        .and_then(|e| e.accessible_description()).unwrap_or_default();
                    let origin = if session == SESSION {
                        description.contains("Forks") && description.contains('2')
                    } else {
                        row.fork_tag == session && row.fork_origin.contains("Rachel")
                            && description.matches(session).count() == 1 && description.contains("Rachel")
                    };
                    check(
                        origin && !row.preview.is_empty() && row.depth == 0,
                        &format!("the independent chat {session} keeps its preview and spoken origin: {description}"),
                    );
                    check(
                        frame(&format!("row-lineage:{session}")).is_none(),
                        &format!("{session}: no visible fork subtitle"),
                    );
                }
                check(
                    frame("branch-cut:r3").is_some() && frame("branch-cut:r1").is_none(),
                    "the source marks the second cut on creation",
                );
                check(
                    press(&format!("branch-jump:{}", app.active_id())),
                    "jump from the second fork",
                );
                true
            }),
        ),
        (
            "source remembers the child",
            Box::new(move |app, _, elapsed| {
                // Returning to a pane can trigger a log read. Its marker and
                // focus notifications settle independently of selection.
                if view().session != SESSION
                    || elapsed < Duration::from_millis(250)
                    || app.engine.borrow().log_waiting(SESSION)
                    || app.marked_row() != "r3"
                    || !app.active_report().composer_focused
                {
                    return false;
                }
                check(
                    app.panes
                        .iter()
                        .filter(|p| p.active)
                        .map(|p| p.session.to_string())
                        .eq([SESSION])
                        && app.engine.borrow().selected_session() == SESSION,
                    "the exact returned source owns both selection and keyboard focus",
                );
                check(
                    rendered_matches_layout(app),
                    "the immediate return keeps the other fork",
                );
                check(
                    points_at("fork-3", "r3") && app.marked_row() == "r3",
                    "the source distinguishes same-named forks and points back to the second",
                );
                check(
                    ["fork-2", "fork-3"].iter().all(|session| {
                        app.panes
                            .iter()
                            .any(|pane| pane.session == *session && pane.branch_tag == *session)
                    }),
                    "the same short session distinguishes each pane and its source link",
                );
                shot(&out, "01-two-forks");
                check(
                    press(&format!("branch-next:{}", app.active_id())),
                    "choose the first fork",
                );
                true
            }),
        ),
        (
            "cycle the marker",
            Box::new(|app, _, _| {
                if !points_at("fork-2", "r1") || frame("branch-cut:r1").is_none() {
                    return false;
                }
                check(
                    frame("branch-cut:r3").is_none() && app.marked_row().is_empty(),
                    "both the old marker and search highlight retired",
                );
                check(
                    press(&format!("branch-compare:{}", app.active_id())),
                    "compare the first fork",
                );
                true
            }),
        ),
        (
            "recover the first draft",
            Box::new(|app, _, elapsed| {
                if view().session != "fork-2" || elapsed < Duration::from_millis(300) {
                    return false;
                }
                check(
                    rendered_matches_layout(app)
                        && app.active_draft() == "Hourly"
                        && app.engine.borrow().draft(&ChatKey::Agent(Session::new("fork-3"))) == "Nightly",
                    "compare reuses the pane and both drafts",
                );
                let created = posts("/agents/rachel/branch");
                check(
                    created.len() == 2
                        && created[0]["body"]["message_id"] == "r1"
                        && created[1]["body"]["message_id"] == "r3"
                        && posts("/send").is_empty(),
                    "only the two explicit cuts created agents and neither sent work",
                );
                true
            }),
        ),
    ];
    run_stages(stages);
}
