//! Forking messages and switching saved conversations.
use super::{SESSION, Stage, check, control, frame, has, posts, press, run_stages, shot, view};
use serde_json::json;
use slint::{ComponentHandle, Model};
use std::time::Duration;

/// A fork's first read can fail after creation has succeeded. Recover the
/// same chat with the ordinary Retry button without writing a second fork.
pub fn branch_loading_check(out: String) {
    read_after_creation(out, false);
}

pub fn branch_reply_check(out: String) {
    read_after_creation(out, true);
}

/// A real pointer event also exercises the hit area around the message.
/// The sibling comparison separately invokes the accessible actions.
fn click(area: (f32, f32, f32, f32)) {
    crate::headless::click(area.0 + area.2 / 2.0, area.1 + area.3 / 2.0);
    crate::headless::pointer_exit();
}

pub(super) fn fork_from_mark(app: &crate::App, window: &crate::AppWindow, id: &str) -> bool {
    app.reveal_message(SESSION, id, None)
        && crate::commands::run(&super::app_now(), window, "fork-message")
}

fn read_after_creation(out: String, from_reply: bool) {
    let (trigger, loading, failed) = (out.clone(), out.clone(), out);
    let (cut, count) = if from_reply {
        ("r2", 2usize)
    } else {
        ("r4", 4usize)
    };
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
            "fork from a reply or chat",
            Box::new(move |app, window, elapsed| {
                if !app.engine.borrow().branch_ready(SESSION)
                    || !has("r4")
                    || elapsed < Duration::from_millis(300)
                {
                    return false;
                }
                if from_reply {
                    shot(&trigger, "00-target");
                    check(fork_from_mark(app, window, cut), "the keyboard command forks from the marked reply");
                } else {
                    let button = format!("fork-chat:{}", app.active_id());
                    let Some(hit) = frame(&button) else {
                        press(&format!("chat-menu:{}", app.active_id()));
                        return false;
                    };
                    let label = super::element(&button)
                        .and_then(|item| item.accessible_label())
                        .unwrap_or_default();
                    let language = clarp_core::i18n::current();
                    check(
                        // i18n: expected label of the chat menu’s fork button
                        label == clarp_core::tr!("Fork from here").as_str(),
                        &format!("fork button in {language} announces {label}"),
                    );
                    shot(&trigger, "00-target");
                    click(hit);
                }
                check(
                    app.engine.borrow().branch_pending(SESSION)
                        || !posts("/agents/rachel/branch").is_empty(),
                    "the selected action dispatched a branch",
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
            Box::new(move |app, window, _| {
                if !has(&format!("fork-2-{}", count - 1))
                    || app.engine.borrow().log_waiting("fork-2")
                {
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
                        && view().messages.row_count() == count
                        && app.engine.borrow().panes().pane_count() == 2,
                    &format!("the fork contains exactly {count} committed messages"),
                );
                let created = posts("/agents/rachel/branch");
                check(
                    created.len() == 1
                        && created[0]["body"]["message_id"] == cut
                        && created[0]["body"]["message_revision"] == count
                        && posts("/send").is_empty(),
                    &format!("one creation at reply {cut}, no work submitted"),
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
    let (saved, confirm, header, menu) = (out.clone(), out.clone(), out.clone(), out);
    let mut ready_frame = None;
    let stages: Vec<Stage> = vec![
        (
            "chat before branches",
            Box::new(move |app, _, elapsed| {
                if !has("r1")
                    || !has("r4")
                    || frame("row:r4").is_none()
                    || elapsed < Duration::from_millis(300)
                {
                    ready_frame = None;
                    return false;
                }
                // A loaded model and its accessibility geometry can both
                // precede the software renderer's first paint. Capture a
                // frame drawn after these rows were present.
                let drawn = crate::headless::frames_drawn();
                let Some(ready) = ready_frame else {
                    ready_frame = Some(drawn);
                    crate::headless::full_frame();
                    return false;
                };
                if drawn <= ready {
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
                check(control("/__control/agent", &json!({"session": SESSION, "set": {
                    "model": "gemini-4-neon", "context_tokens": 50_000, "context_window": 1_000_000
                }})).is_ok(), "seed the context readout");
                app.engine.borrow_mut().reconnect();
                true
            }),
        ),
        (
            "single header before forking",
            Box::new(move |app, window, elapsed| {
                let id = app.active_id();
                let pane = view();
                if !pane.view_switch || !pane.history_offered || !pane.branch_ready || pane.meter.is_empty()
                    || elapsed < Duration::from_millis(350)
                {
                    return false;
                }
                let Some(name) = frame(&format!("pane-name:{id}")) else { return false };
                let Some(model) = frame(&format!("composer-model:{id}")) else { return false };
                let Some(skills) = frame(&format!("pane-skills:{id}")) else { return false };
                let center = |r: super::super::Rect| r.1 + r.3 / 2.;
                check(
                    name.0 + name.2 <= model.0 && model.0 + model.2 <= skills.0
                        && (center(name) - center(model)).abs() <= 1.
                        && (center(model) - center(skills)).abs() <= 1.,
                    "the header aligns the name, model picker and Skills",
                );
                check(
                    ["pane-subtitle", "branch-jump", "branch-compare", "fork-chat",
                        "chat-detail", "saved-chats", "composer-meter"].iter()
                        .all(|role| frame(&format!("{role}:{id}")).is_none()),
                    "ordinary chat keeps healthy context, view, and history out of the header",
                );
                let look = window.global::<crate::Look>();
                let design = window.global::<crate::Design>();
                if design.get_glass() && (look.get_unit() - 1.).abs() < 0.01 {
                    let search = frame("sidebar-search-box").unwrap_or_default();
                    let plus = frame("sidebar-new-chat").unwrap_or_default();
                    let band = look.get_header_height();
                    check((40. ..=42.).contains(&band)
                        && (30. ..=32.).contains(&search.3)
                        && (30. ..=32.).contains(&plus.3)
                        && (center(search) - center(plus)).abs() < 0.5
                        && (center(plus) - center(name)).abs() < 0.5,
                        &format!("glass header {band}px aligns Search {search:?}, New chat {plus:?} and identity {name:?}"));
                }
                check(frame(&format!("pane-portrait:{id}")).is_none()
                    && frame(&format!("header-sidebar-toggle:{id}")).is_none(),
                    "the agent name is the only control on the left of the chat header");
                shot(&header, "quiet-header");
                check(press(&format!("chat-menu:{id}")), "open the chat menu");
                true
            }),
        ),
        (
            "chat menu before forking",
            Box::new(move |app, window, elapsed| {
                if elapsed < Duration::from_millis(150) {
                    return false;
                }
                let id = app.active_id();
                check(frame(&format!("chat-menu-context:{id}")).is_none(),
                    "the chat menu leaves context details in the agent profile");
                check(frame(&format!("saved-chats:{id}")).is_none(),
                    "Saved chats is available through the agent profile");
                let entries = ["chat-menu-search".to_owned(), "chat-menu-view".to_owned(),
                    format!("fork-chat:{id}"), "chat-menu-profile".to_owned()];
                let rows: Vec<_> = entries.iter().filter_map(|entry| frame(entry)).collect();
                check(rows.len() == entries.len() && rows.windows(2).all(|p|
                    p[0].1 + p[0].3 <= p[1].1),
                    &format!("the chat menu fits Search, Chat view, Fork and Agent profile: {rows:?}"));
                shot(&menu, "quiet-header-menu");
                crate::chat_menu::close(window);
                true
            }),
        ),
        (
            "hover and fork command",
            Box::new(move |app, window, elapsed| {
                if !app.engine.borrow().branch_ready(SESSION)
                    || app.engine.borrow().log_waiting(SESSION)
                    || elapsed < Duration::from_millis(300)
                {
                    return false;
                }
                for id in ["r2", "r1"] {
                    check(
                        super::hover_message(id)
                            && super::element(&format!("msg-copy:{id}"))
                                .is_some_and(|item| item.computed_opacity() > 0.)
                            && frame(&format!("msg-fork:{id}")).is_none(),
                        &format!("{id} exposes Copy on hover with no Fork button"),
                    );
                }
                shot(&controls, "01-controls");
                check(
                    super::row("r1").is_some_and(|row| row.branch_revision == "1")
                        && fork_from_mark(app, window, "r1"),
                    "the keyboard command forks the marked first revision",
                );
                let engine = app.engine.borrow();
                check(
                    engine.branch_pending(SESSION) || !posts("/agents/rachel/branch").is_empty(),
                    &format!("the command dispatched a branch (error {:?})", engine.error()),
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
                // Selection precedes the page read. The branch highlight
                // is only valid after that read confirms the displayed cut.
                if view().session != SESSION || elapsed < Duration::from_millis(300)
                    || app.engine.borrow().log_waiting(SESSION)
                    || app.marked_row() != "r1"
                    || !app.active_report().composer_focused
                {
                    return false;
                }
                check(
                    frame("branch-cut:r1").is_some() && app.marked_row() == "r1"
                        && app.engine.borrow().selected_session() == SESSION
                        && app.panes.iter().filter(|pane| pane.active)
                            .map(|pane| pane.session.to_string()).eq([SESSION]),
                    &format!("cut is marked in the focused source after {} ms", elapsed.as_millis()),
                );
                check(
                    press(&format!("chat-menu:{}", app.active_id()))
                        && press("chat-menu-view") && press("chat-menu-view:conversation"),
                    "choose Conversation from the chat menu",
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
                let source = app.active_id();
                let Some(fork) = window.get_panes().iter()
                    .find(|pane| pane.shown && pane.session == "fork-2") else { return false };
                app.engine.borrow_mut().with_panes(|tree| tree.focus_pane(&fork.id));
                crate::pump();
                check(app.active_id() == fork.id, "the fork is active before opening the source profile");
                check(
                    press(&format!("chat-menu:{source}")) && press("chat-menu-profile"),
                    "open the inactive source pane’s profile from its chat menu",
                );
                check(app.active_id() == source && app.session_of(&fork.id) == "fork-2",
                    "opening the source profile does not replace the fork’s chat");
                true
            }),
        ),
        (
            "profile offers saved chats",
            Box::new(|_, window, _| {
                if window.get_overlay() != "profile"
                    || window.global::<crate::ProfileBridge>().get_info().session != SESSION
                {
                    return false;
                }
                let Some(button) = frame("profile-saved-chats") else { return false };
                click(button);
                check(window.get_overlay().is_empty(), "Saved chats closes the profile");
                true
            }),
        ),
        (
            "saved chats",
            Box::new(move |app, window, elapsed| {
                if frame("history-row:hist-first").is_none() || elapsed < Duration::from_millis(350)
                {
                    return false;
                }
                let menu = window.global::<crate::ChatMenu>();
                check(window.get_history_visible() && menu.get_open() == app.active_id()
                    && menu.get_history_owner() == SESSION,
                    "the history drawer belongs to the source pane and agent");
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
            Box::new(|app, window, elapsed| {
                let engine = app.engine.borrow();
                if !engine
                    .saved_chats(SESSION)
                    // i18n: expected result of opening a saved conversation
                    .is_some_and(|p| p.status == clarp_core::tr!("Conversation switched."))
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
                    window.get_chats().iter().all(|row| row.fork_count == 0 && !row.fork_origin.contains("Rachel")),
                    "the roster stops naming the old source when the conversation changes",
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
