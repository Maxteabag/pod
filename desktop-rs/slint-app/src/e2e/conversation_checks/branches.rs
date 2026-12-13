//! Message forks, saved conversations and the front desk in a busy fleet.
use super::{SESSION, Stage, check, control, frame, has, posts, press, run_stages, shot, view};
use serde_json::json;
use slint::Model;
use std::time::Duration;

/// A fork's first read can fail after creation has succeeded. Recover the
/// same chat with the ordinary Retry button without writing a second fork.
pub fn branch_loading_check(out: String) {
    let (loading, failed) = (out.clone(), out);
    let stages: Vec<Stage> = vec![
        (
            "enable chat forks",
            Box::new(|app, _, _| {
                if !has("r4") {
                    return false;
                }
                check(
                    control(
                        "/__control/chat-view",
                        &json!({
                            "on":true, "branches":true, "hold_fork_log":true
                        }),
                    )
                    .is_ok(),
                    "hold only the new fork's first page",
                );
                app.engine.borrow_mut().reconnect();
                true
            }),
        ),
        (
            "fork from chat",
            Box::new(|app, _, _| {
                let button = format!("fork-chat:{}", app.active_id());
                if !app.engine.borrow().branch_ready(SESSION)
                    || !has("r4")
                    || frame(&button).is_none()
                {
                    return false;
                }
                check(
                    press(&button),
                    "fork the latest assistant reply from the chat strip",
                );
                true
            }),
        ),
        (
            "fork loading",
            Box::new(move |_, _, _| {
                if view().session != "fork-2"
                    || !super::requests("GET", "/log")
                        .iter()
                        .any(|r| r["query"]["session"] == "fork-2")
                {
                    return false;
                }
                check(
                    view().loading_messages && !view().messages_failed,
                    "the fork reports loading before its first page",
                );
                check(
                    view().messages.row_count() == 0 && frame("empty-chat-retry").is_none(),
                    "no unrelated rows or premature Retry",
                );
                shot(&loading, "01-loading");
                check(
                    control("/__control/chat-view", &json!({"hold_fork_log":false})).is_ok(),
                    "release the first read with a refusal",
                );
                true
            }),
        ),
        (
            "retry the transcript",
            Box::new(move |_, _, _| {
                if frame("empty-chat-retry").is_none() {
                    return false;
                }
                check(
                    view().session == "fork-2"
                        && view().messages_failed
                        && !view().loading_messages,
                    "the refusal offers Retry on the fork",
                );
                shot(&failed, "02-retry");
                check(press("empty-chat-retry"), "retry the read");
                true
            }),
        ),
        (
            "the same fork loaded",
            Box::new(|app, window, _| {
                if !has("fork-2-3") || app.engine.borrow().log_waiting("fork-2") {
                    return false;
                }
                check(
                    !view().loading_messages
                        && !view().messages_failed
                        && frame("empty-chat-retry").is_none(),
                    "loading and Retry clear after a successful read",
                );
                check(
                    window.get_error().is_empty() && app.engine.borrow().error().is_empty(),
                    "retry also clears the matching banner",
                );
                let reads = super::requests("GET", "/log")
                    .into_iter()
                    .filter(|read| {
                        read["query"]["session"] == "fork-2"
                            && read["query"]["before"].is_null()
                            && read["query"]["after_revision"].is_null()
                    })
                    .count();
                check(reads >= 2, "Retry fetched the fork's tail again");
                check(
                    view().session == "fork-2"
                        && view().messages.row_count() == 4
                        && app.engine.borrow().panes().pane_count() == 2,
                    "the original fork contains exactly the four committed messages",
                );
                let created = posts("/agents/rachel/branch");
                check(
                    created.len() == 1
                        && created[0]["body"]["message_id"] == "r4"
                        && created[0]["body"]["message_revision"] == 4
                        && posts("/send").is_empty(),
                    "one creation at the latest reply, no work submitted",
                );
                true
            }),
        ),
    ];
    run_stages(stages);
}

/// Headless desktop with a fixture Host. Exercise the actual accessible
/// message control and the split, then jump back to the stored source row.
pub fn branch_check(out: String) {
    const ALTERNATIVE: &str = "What about an hourly run instead?";
    let (before, controls, after, fleet) = (out.clone(), out.clone(), out.clone(), out.clone());
    let (saved, confirm) = (out.clone(), out);
    let stages: Vec<Stage> = vec![
        (
            "chat before branches",
            Box::new(move |app, _, elapsed| {
                if !has("r1")
                    || !has("r4")
                    || frame("row:r4").is_none()
                    || elapsed < Duration::from_millis(300)
                {
                    return false;
                }
                check(
                    frame("msg-fork:r1").is_none(),
                    "older Host hides the branch action",
                );
                shot(&before, "01-older-host");
                check(
                    control("/__control/chat-view", &json!({"on":true,"branches":true})).is_ok(),
                    "enable branches in the fixture",
                );
                app.engine.borrow_mut().reconnect();
                true
            }),
        ),
        (
            "message action",
            Box::new(move |app, _, elapsed| {
                if !app.engine.borrow().branches_offered(SESSION)
                    || frame("msg-fork:r1").is_none()
                    || !app.engine.borrow().branch_ready(SESSION)
                    || app.engine.borrow().log_waiting(SESSION)
                    || elapsed < Duration::from_millis(300)
                {
                    return false;
                }
                check(
                    super::row("r1").is_some_and(|row| row.branch_revision == "1"),
                    "the clicked row holds the first Host revision",
                );
                check(
                    frame(&format!("fork-chat:{}", app.active_id())).is_some(),
                    "the full-width chat strip also offers a fork",
                );
                let hit = frame("msg-fork:r1").unwrap();
                let bubble = frame("row:r1").unwrap();
                let copy = frame("msg-copy:r1");
                check(
                    hit.2 >= 16.0
                        && hit.3 >= 16.0
                        && hit.0 >= 0.0
                        && hit.0 + hit.2 <= bubble.0 + 0.5
                        && copy.is_none_or(|other| hit.0 + hit.2 <= other.0 + 0.5),
                    &format!(
                        "the fork control fits outside the text and copy control {hit:?} {copy:?} {bubble:?}"
                    ),
                );
                shot(&controls, "01-controls");
                check(press("msg-fork:r1"), "Fork from here on the first message");
                let engine = app.engine.borrow();
                check(
                    engine.branch_pending(SESSION) || !posts("/agents/rachel/branch").is_empty(),
                    &format!("the click dispatched a branch (error {:?})", engine.error()),
                );
                true
            }),
        ),
        (
            "jump at the first available frame",
            Box::new(|app, _, _| {
                let jump = format!("branch-jump:{}", app.active_id());
                if app.engine.borrow().panes().pane_count() != 2
                    || view().session == SESSION
                    || frame(&jump).is_none()
                {
                    return false;
                }
                check(press(&jump), "a new fork can jump before its log settles");
                true
            }),
        ),
        (
            "the old editor cannot reclaim focus",
            Box::new(|app, _, elapsed| {
                if elapsed < Duration::from_millis(350) {
                    return false;
                }
                check(
                    view().session == SESSION,
                    "the source kept the immediate jump",
                );
                check(
                    posts("/select")
                        .iter()
                        .filter(|p| p["body"]["session"] == "fork-2")
                        .count()
                        <= 1,
                    "the old editor sent no later selection to the Host",
                );
                check(
                    press(&format!("branch-compare:{}", app.active_id())),
                    "focus the existing fork again",
                );
                true
            }),
        ),
        (
            "compare",
            Box::new(move |app, _, elapsed| {
                if app.engine.borrow().panes().pane_count() != 2
                    || view().branch_links.row_count() != 1
                    || view().session == SESSION
                    || app.engine.borrow().log_waiting(&view().session)
                    || frame("row:fork-2-0").is_none()
                    || elapsed < Duration::from_millis(500)
                {
                    return false;
                }
                let requests = posts("/agents/rachel/branch");
                check(
                    requests.len() == 1
                        && requests[0]["body"]["message_id"] == "r1"
                        && requests[0]["body"]["message_revision"] == 1,
                    "exactly one branch at r1, with the displayed revision",
                );
                check(posts("/send").is_empty(), "no task sent");
                check(
                    view().session != "rachel" && view().messages.row_count() == 1,
                    "only the selected prefix is in the fork",
                );
                check(
                    frame("branch-cut:r1").is_some() && frame("branch-cut:r2").is_none(),
                    "only the chosen source message has a persistent fork marker",
                );
                app.set_draft_at(&app.active_id(), ALTERNATIVE, ALTERNATIVE.len());
                true
            }),
        ),
        (
            "independent draft",
            Box::new(move |app, _, elapsed| {
                if elapsed < Duration::from_millis(300) || app.active_draft() != ALTERNATIVE {
                    return false;
                }
                check(
                    app.engine.borrow().draft(SESSION).is_empty(),
                    "drafting in the fork did not touch the source composer",
                );
                shot(&after, "02-compare");
                check(
                    press(&format!("branch-jump:{}", app.active_id())),
                    "jump back to source",
                );
                true
            }),
        ),
        (
            "jump",
            Box::new(|app, _, elapsed| {
                if view().session != SESSION || elapsed < Duration::from_millis(300) {
                    return false;
                }
                check(app.marked_row() == "r1", "cut is marked in source");
                check(
                    press(&format!("chat-detail:{}", app.active_id())),
                    "toggle detail on this chat",
                );
                let helper = json!({
                    "session": "mike",
                    "set": {
                        "role": "helper", "parent_agent_id": "a1", "helper_state": "running",
                        "busy": true, "latest_state": "working", "backend_quota": {"state": "near"}
                    }
                });
                check(
                    control("/__control/agent", &helper).is_ok(),
                    "helper has low quota",
                );
                true
            }),
        ),
        (
            "fleet",
            Box::new(move |app, window, elapsed| {
                if !app.engine.borrow().chat_view_conversation(SESSION)
                    || window.get_brief_watch() != 1
                    || elapsed < Duration::from_millis(400)
                {
                    return false;
                }
                check(press("front-desk-watch"), "inspect folded workers");
                check(
                    window
                        .get_chats()
                        .iter()
                        .any(|a| a.session == "mike" && !a.watch.is_empty()),
                    "watch reveals the helper itself",
                );
                shot(&fleet, "03-watch");
                check(
                    press(&format!("saved-chats:{}", app.active_id())),
                    "open saved chats from the chat strip",
                );
                true
            }),
        ),
        (
            "saved chats",
            Box::new(move |_, _, elapsed| {
                if frame("history-row:hist-first").is_none() || elapsed < Duration::from_millis(350)
                {
                    return false;
                }
                shot(&saved, "04-saved-chats");
                check(
                    press("history-row:hist-first"),
                    "choose an archived conversation",
                );
                true
            }),
        ),
        (
            "hide the armed confirmation",
            Box::new(|app, window, elapsed| {
                use slint::ComponentHandle;
                if frame("history-confirm").is_none() || elapsed < Duration::from_millis(200) {
                    return false;
                }
                check(
                    window.get_history_visible(),
                    "the confirmation owns the keyboard",
                );
                // A surface change must disarm a choice even if the old
                // element delivers its last callback before being removed.
                window.set_surface("updates".into());
                check(
                    !window.get_history_visible(),
                    "Updates releases history key capture",
                );
                window
                    .global::<crate::ChatMenu>()
                    .invoke_switch_history(app.active_id(), "hist-first".into());
                crate::headless::press(slint::platform::Key::Return);
                true
            }),
        ),
        (
            "reopen history from a different surface",
            Box::new(|_, window, elapsed| {
                if elapsed < Duration::from_millis(250) {
                    return false;
                }
                check(
                    frame("history-confirm").is_none()
                        && posts("/agents/rachel/sessions/hist-first/restore").is_empty()
                        && posts("/agents/rachel/sessions/new").is_empty(),
                    "a stale confirmation cannot switch the chat",
                );
                window.set_surface("settings".into());
                check(
                    crate::commands::run(&super::app_now(), window, "saved-chats")
                        && window.get_surface() == "chats",
                    "Saved chats returns from Settings to the source",
                );
                true
            }),
        ),
        (
            "reopened picker has no armed choice",
            Box::new(|_, window, _| {
                if !window.get_history_visible() || frame("history-row:hist-first").is_none() {
                    return false;
                }
                check(
                    frame("history-confirm").is_none() && press("history-row:hist-first"),
                    "only a fresh choice reopens confirmation",
                );
                true
            }),
        ),
        (
            "confirm saved chat",
            Box::new(move |_, _, elapsed| {
                if frame("history-confirm").is_none() || elapsed < Duration::from_millis(300) {
                    return false;
                }
                check(
                    posts("/agents/rachel/sessions/hist-first/restore").is_empty(),
                    "choosing a chat only opens confirmation",
                );
                shot(&confirm, "05-switch");
                check(
                    press("history-confirm"),
                    "confirm the selected conversation",
                );
                true
            }),
        ),
        (
            "new conversation on the same contact",
            Box::new(|app, _, elapsed| {
                let engine = app.engine.borrow();
                if !engine
                    .saved_chats(SESSION)
                    .is_some_and(|p| p.status == "Conversation switched.")
                    || !engine
                        .conversation(SESSION)
                        .is_some_and(|c| c.conversation_id() == "switched-c-rachel")
                    || elapsed < Duration::from_millis(300)
                {
                    return false;
                }
                let switches = posts("/agents/rachel/sessions/hist-first/restore");
                check(
                    switches.len() == 1
                        && switches[0]["body"]["expected_conversation_id"] == "c-rachel",
                    "the confirmation pinned the displayed conversation",
                );
                check(
                    engine.selected_session() == SESSION && engine.panes().pane_count() == 2,
                    "switch preserves the session and both panes",
                );
                check(
                    engine.roster().branch_links(SESSION).is_empty(),
                    "a new conversation cannot claim the previous chat's forks",
                );
                check(
                    app.marked_row().is_empty() && frame("branch-cut:r1").is_none(),
                    "switching clears both the jump highlight and the persistent marker",
                );
                check(
                    app.pane_drafts()
                        .iter()
                        .any(|(_, session, draft)| session == "fork-2" && draft == ALTERNATIVE),
                    "the independent draft survived the source switch",
                );
                check(posts("/send").is_empty(), "switching did not start work");
                true
            }),
        ),
    ];
    run_stages(stages);
}

/// Large roster fixture. Routine output remains readable even when a
/// decision and a stall belong to otherwise folded helpers.
pub fn fleet_check(out: String) {
    let (first, second) = (out.clone(), out);
    let mut stable_rows = None;
    let mut step = 0;
    let mut observations = 0;
    let stages: Vec<Stage> = vec![
        (
            "load fleet",
            Box::new(|app, _, _| {
                if app.engine.borrow().roster().len() != 1500 {
                    return false;
                }
                check(
                    control("/__control/activity", &json!({"working":50,"jobs":12})).is_ok(),
                    "set 50 working agents",
                );
                let ask = json!({"items": [{
                    "decision_id": "ask", "session": "agent-4", "title": "Choose a duration",
                    "question": "One day or one week?", "status": "pending"
                }]});
                check(
                    control("/__control/attention", &ask).is_ok(),
                    "one decision card",
                );
                check(
                    control(
                        "/__control/agent",
                        &json!({"session":"agent-8","set":{"backend_quota":{"state":"near"}}}),
                    )
                    .is_ok(),
                    "one low quota",
                );
                let stall = json!({"session": "agent-2", "set": {"stalled_since": 10, "stalled_action": "stop"}});
                check(
                    control("/__control/agent", &stall).is_ok(),
                    "one stalled worker",
                );
                true
            }),
        ),
        (
            "live brief",
            Box::new(move |app, window, elapsed| {
                if window.get_brief_decisions() != 1
                    || window.get_brief_watch() != 2
                    || elapsed < Duration::from_millis(600)
                {
                    return false;
                }
                check(
                    app.engine
                        .borrow()
                        .roster()
                        .agents()
                        .iter()
                        .filter(|a| a.busy)
                        .count()
                        == 50,
                    "50 active in 1,500",
                );
                check(
                    press("front-desk-focus") && window.get_brief_quiet(),
                    "enable decision popups only",
                );
                shot(&first, "fleet-overview");
                check(press("front-desk-watch"), "open operational issues");
                true
            }),
        ),
        (
            "worker identity",
            Box::new(move |_, window, elapsed| {
                if window.get_chats().row_count() != 2 || elapsed < Duration::from_millis(400) {
                    return false;
                }
                let sessions: Vec<_> = window
                    .get_chats()
                    .iter()
                    .map(|a| a.session.to_string())
                    .collect();
                check(
                    sessions.iter().any(|s| s == "agent-8")
                        && sessions.iter().any(|s| s == "agent-2"),
                    "watch includes the finished helper with low quota",
                );
                shot(&second, "fleet-watch");
                check(press("front-desk-copy"), "copy status without sending");
                true
            }),
        ),
        (
            "copied",
            Box::new(|_, _, _| {
                let Some(text) = std::env::var_os("CLARP_TEST_CLIPBOARD")
                    .and_then(|p| std::fs::read_to_string(p).ok())
                else {
                    return false;
                };
                check(
                    text.contains("agent-4")
                        && text.contains("agent-8")
                        && text.contains("agent-2"),
                    "brief names decision owner and both workers",
                );
                check(posts("/send").is_empty(), "no prompts to check status");
                true
            }),
        ),
        (
            "watch during 50 to 10 to 50 working agents",
            Box::new(move |app, window, _| {
                let sessions: Vec<_> = window
                    .get_chats()
                    .iter()
                    .map(|a| a.session.to_string())
                    .collect();
                let badges = ["fleet-issue:agent-2", "fleet-issue:agent-8"]
                    .map(|id| frame(id).map(|f| f.1.round() as i32));
                let observed = (sessions, badges);
                if let Some(previous) = &stable_rows {
                    if previous != &observed {
                        check(
                            false,
                            &format!(
                                "Watch moved or lost a worker during activity: {previous:?} to {observed:?}"
                            ),
                        );
                        return true;
                    }
                } else {
                    check(
                        badges.iter().all(Option::is_some),
                        "both issue labels are drawn",
                    );
                    stable_rows = Some(observed);
                }
                observations += 1;
                let working = app
                    .engine
                    .borrow()
                    .roster()
                    .agents()
                    .iter()
                    .filter(|a| a.busy)
                    .count();
                let next = match (step, working) {
                    (0, 50) => 10,
                    (1, 10) => 50,
                    (2, 50) => {
                        check(
                            window.get_brief_watch() == 2 && window.get_brief_decisions() == 1,
                            "routine activity did not create decisions or hide an issue",
                        );
                        check(
                            true,
                            &format!(
                                "two Watch rows stayed in place across {observations} samples"
                            ),
                        );
                        return true;
                    }
                    _ => return false,
                };
                check(
                    control("/__control/activity", &json!({"working":next,"jobs":12})).is_ok(),
                    "update routine activity",
                );
                step += 1;
                false
            }),
        ),
    ];
    run_stages(stages);
}
