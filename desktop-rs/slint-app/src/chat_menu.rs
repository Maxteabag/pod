//! A chat's own choices (#653): its Tool activity (this device's, kept by
//! its Host's server id and its session; "Follow Settings" follows the
//! global choice) and its messages between agents (the Host's per-chat
//! choice, `POST /agent-coordination`), and on a Host that offers it its
//! Conversation or Session view (#702: this device's own choice, written to
//! the Host's agent setting too). All are in the chat's "⋯" menu on
//! its pane's frame, each a submenu showing its current value, and in its
//! profile. The menu also opens the agent's artifacts (its profile's
//! Artifacts).

use crate::control::bindings::*;
use clarp_engine::Engine;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::{App, AppWindow, ChatChoice, ChatMenu, people_view};
use clarp_core::tr;

// i18n-screen: chat menu

/// A chat's choice for messages between agents, and the words for each.
pub const COORDINATION: [(&str, &str); 3] = [("default", "Follow Settings"), ("show", "Show"), ("hide", "Hide")];

/// The chat's Tool activity choice: "follow" or the mode's index.
pub fn activity_value(engine: &Engine, session: &str) -> String {
    engine.chat_activity_choice(session).map_or_else(|| "follow".to_owned(), |mode| mode.to_string())
}

/// The words for the chat's Tool activity choice ("Follow Settings",
/// "Grouped", …).
pub fn activity_label(value: &str) -> String {
    clarp_core::presentation::chat_activity_label(value)
}

/// Sets the chat's Tool activity: "follow" or a mode's index.
pub fn set_activity(engine: &mut Engine, session: &str, value: &str) {
    engine.set_chat_activity(session, value.parse::<i32>().ok());
}

/// The words for the chat's messages-between-agents choice.
pub fn coordination_label(value: &str) -> String {
    match value {
        // i18n: chat menu, messages between agents: show them (imperative verb)
        "show" => tr!("verb" => "Show"),
        // i18n: chat menu, messages between agents: hide them (imperative verb)
        "hide" => tr!("verb" => "Hide"),
        // i18n: chat menu choice: this chat uses the choice made in Settings
        _ => tr!("Follow Settings"),
    }
}

/// The menu's rows for the chat on pane `pane_id`, its current values marked.
fn fill(app: &App, window: &AppWindow, session: &str) {
    let engine = app.engine.borrow();
    let menu = window.global::<ChatMenu>();
    let activity = activity_value(&engine, session);
    let coordination = engine.chat_coordination_choice(session);
    let choices = |list: Vec<(&str, String)>, now: &str| -> ModelRc<ChatChoice> {
        ModelRc::new(VecModel::from(
            list.into_iter().map(|(value, label)| ChatChoice { value: value.into(), label: label.into(), current: value == now }).collect::<Vec<_>>(),
        ))
    };
    let worded = |list: &[(&'static str, &str)], word: fn(&str) -> String| list.iter().map(|(value, _)| (*value, word(value))).collect::<Vec<_>>();
    menu.set_activity_choices(choices(worded(&clarp_core::presentation::CHAT_ACTIVITY_CHOICES, activity_label), &activity));
    menu.set_activity_label(SharedString::from(activity_label(&activity)));
    menu.set_coordination_choices(choices(worded(&COORDINATION, coordination_label), &coordination));
    menu.set_coordination_label(SharedString::from(coordination_label(&coordination)));
    menu.set_coordination_shown(engine.chat_hidden_coordination(session));
    // Conversation, Casual, or Session view (#702, contract 295): Follow
    // Settings shows what it follows ("Follow Settings: Conversation").
    let offered = engine.chat_view_offered(session);
    let own = engine.chat_view_menu_value(session);
    let casual = engine.casual_view_offered(session) || own == clarp_core::chat_view::CASUAL;
    menu.set_view_shown(offered);
    menu.set_view_choices(choices(worded(clarp_core::chat_view::menu_options(casual), clarp_core::chat_view::menu_label), own));
    menu.set_view_label(SharedString::from(view_label(&engine, session)));
    menu.set_activity_shown(!(offered && engine.chat_view_conversation(session)));
    // Snooze, kept on this device (triage.rs).
    let snooze = engine.roster().find(session).and_then(|agent| crate::triage::snooze_for_message(&engine, &agent.session, &agent.last_message));
    menu.set_snooze_label(snooze_words(snooze.as_ref().map(crate::triage::label).as_deref()).into());
    let presets = crate::triage::presets(snooze.is_some());
    let snooze_choices: Vec<(&str, String)> = presets.iter().map(|(v, l)| (v.as_str(), l.clone())).collect();
    menu.set_snooze_choices(choices(snooze_choices, ""));
    menu.set_managed_host(engine.is_managed_session(session));
    menu.set_skills_count(engine.loaded_skills_count_for_session(session) as i32);
    // Of a teammate's chat only.
    menu.set_mute_shown(false);
    menu.set_calls_shown(false);
    menu.set_agents_label(SharedString::new());
}

/// The words for until when a chat is snoozed.
pub(crate) fn snooze_words(until: Option<&str>) -> String {
    match until {
        // i18n: chat menu, Snooze row value: snoozed until a time or event; {} is "14:05" or "next message"
        Some(until) => tr!("Until {}", until),
        // i18n: chat menu, Snooze row value: the chat is not snoozed (adjective)
        None => tr!("snooze" => "Off"),
    }
}

/// The words for the chat's view: its own choice, or "Follow Settings:
/// Conversation" with what it follows.
pub fn view_label(engine: &Engine, session: &str) -> String {
    let own = engine.chat_view_menu_value(session);
    if own == "default" {
        // i18n: chat menu, view row value: follows Settings, then what that is; {} is "Conversation" or "Session"
        tr!("Follow Settings: {}", clarp_core::chat_view::label(engine.chat_view(session)))
    } else {
        clarp_core::chat_view::menu_label(own).to_owned()
    }
}

/// Opens (or closes again) the menu of pane `pane_id`.
pub fn open(app: &App, window: &AppWindow, pane_id: &str) {
    let menu = window.global::<ChatMenu>();
    if menu.get_open() == pane_id {
        close(window);
        return;
    }
    if let Some(teammate) = people_view::with(app, pane_id) {
        people_view::menu::fill(app, window, &teammate);
        menu.set_snooze_target(app.name_for(&teammate).into());
    } else {
        let session = app.session_of(pane_id);
        if session.is_empty() {
            return;
        }
        fill(app, window, &session);
        menu.set_snooze_target(crate::triage::menu_target(&app.engine.borrow(), &session).into());
    }
    menu.set_submenu(SharedString::new());
    menu.set_open(pane_id.into());
}

pub fn close(window: &AppWindow) {
    let menu = window.global::<ChatMenu>();
    menu.set_snooze_target(SharedString::new());
    menu.set_open(SharedString::new());
    menu.set_submenu(SharedString::new());
    menu.set_history_owner(SharedString::new());
    window.set_history_pane(Default::default());
}

/// A menu on a pane left behind in a different workspace must not capture
/// the next press. History additionally belongs to the original session.
pub(super) fn sync_owner(app: &App, window: &AppWindow) {
    let menu = window.global::<ChatMenu>();
    if menu.get_submenu() != "history" {
        let owner = menu.get_open();
        if !owner.is_empty() && !window.get_panes().iter().any(|p| {
            p.shown && p.id == owner && !p.is_artifact && !p.session.is_empty()
        }) {
            close(window);
        }
        return;
    }
    if let Some(active) = app.active_view()
        && active.shown && active.active && active.history_offered
        && menu.get_open() == active.id && menu.get_history_owner() == active.session
        && window.get_surface() == "chats" && window.get_overlay().is_empty()
        && !window.get_switcher_open() && !crate::launch_view::is_instant_open()
    {
        // Do not retain transcript rows, attachments and drafts in a menu.
        window.set_history_pane(crate::PaneView {
            id: active.id,
            session: active.session,
            name: active.name,
            active: true,
            shown: true,
            history_offered: true,
            history_current: active.history_current,
            history_status: active.history_status,
            history_ready: active.history_ready,
            history_choices: active.history_choices,
            ..Default::default()
        });
    } else {
        close(window);
    }
}

/// A choice in a submenu: the chat's Tool activity or its messages between
/// agents. The menu closes; the chat shows the choice at once (Tool
/// activity) or once its Host has it (messages between agents).
pub fn pick(app: &App, window: &AppWindow, submenu: &str, value: &str) {
    if let Some(teammate) = people_view::with(app, &window.global::<ChatMenu>().get_open()) {
        close(window);
        return people_view::menu::pick(app, &teammate, submenu, value);
    }
    let session = app.session_of(&window.global::<ChatMenu>().get_open());
    if submenu == "snooze" {
        let target = window.global::<ChatMenu>().get_snooze_target();
        close(window);
        crate::triage::pick_snooze(app, &session, value, &target);
        return;
    }
    if !session.is_empty() {
        match submenu {
            "activity" => set_activity(&mut app.engine.borrow_mut(), &session, value),
            "coordination" => app.engine.borrow_mut().set_chat_coordination(&session, value),
            "view" => app.engine.borrow_mut().set_chat_view(&session, value),
            _ => {}
        }
    }
    close(window);
}

/// The menu's Artifacts: the chat's profile, at its Artifacts (reports,
/// forms, files, decision cards, media), for the chat's agent on its own
/// Host.
pub fn artifacts(app: &std::rc::Rc<App>, window: &AppWindow) {
    if let Some(teammate) = people_view::with(app, &window.global::<ChatMenu>().get_open()) {
        close(window);
        return people_view::person::open(app, window, &teammate);
    }
    let session = app.session_of(&window.global::<ChatMenu>().get_open());
    close(window);
    if session.is_empty() {
        return;
    }
    crate::profile_view::open(app, window, &session);
    let bridge = window.global::<crate::ProfileBridge>();
    bridge.set_artifacts_request(bridge.get_artifacts_request() + 1);
}

pub fn wire(window: &AppWindow) {
    let menu = window.global::<ChatMenu>();
    menu.bind_fork_from(|pane, id, revision| {
        if let Some(app) = crate::app() {
            let session = app.session_of(&pane);
            let mut engine = app.engine.borrow_mut();
            if !engine.branch_pending(&session) {
                engine.with_panes(|tree| tree.focus_pane(&pane));
                let point = (!id.is_empty()).then(|| (id.as_str(), revision.parse::<i64>().unwrap_or(0)));
                if !engine.branch_from(&session, point) {
                    // i18n: fork on a pending, offline or unavailable message
                    engine.report_error(&tr!("Wait for a saved message in this chat before forking."));
                }
            }
            drop(engine);
            crate::pump_now(&app);
        }
    });
    menu.bind_next_branch(|pane| {
        if let Some(app) = crate::app() {
            let session = app.session_of(&pane);
            app.engine.borrow_mut().next_branch(&pane, &session);
            crate::pump_now(&app);
        }
    });
    menu.bind_follow_branch(|pane, target, compare| {
        if let Some(app) = crate::app() {
            let session = app.session_of(&pane);
            let mut engine = app.engine.borrow_mut();
            let cut = engine.roster().find(&session).and_then(|a| a.branch_from.as_ref())
                .filter(|s| engine.roster().find(&target).is_some_and(|a| s.refers_to(a)))
                .cloned();
            engine.with_panes(|tree| tree.focus_pane(&pane));
            let followed = engine.follow_branch(&session, &target, compare);
            drop(engine);
            crate::pump_now(&app);
            if followed && let Some(source) = cut {
                crate::search_view::reveal_branch(&app, &target, source);
            }
        }
    });
    menu.bind_clear_history(|| {
        if let Some(window) = crate::window() {
            if window.global::<ChatMenu>().get_submenu() == "history" {
                close(&window);
            } else {
                window.set_history_pane(Default::default());
            }
        }
    });
    menu.bind_open_history(|pane| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            if window.get_surface() != "chats" || !window.get_overlay().is_empty()
                || window.get_switcher_open() || crate::launch_view::is_instant_open() { return; }
            let session = app.session_of(&pane);
            if !app.engine.borrow().history_offered(&session) { return; }
            app.engine.borrow_mut().with_panes(|tree| tree.focus_pane(&pane));
            if app.active_id() != pane || app.active_session() != session { return; }
            let menu = window.global::<ChatMenu>();
            app.engine.borrow_mut().read_saved_chats(&session);
            menu.set_history_owner(session.as_str().into());
            menu.set_submenu("history".into());
            menu.set_open(pane);
            crate::pump_now(&app);
            sync_owner(&app, &window);
        }
    });
    menu.bind_switch_history(|pane, choice| {
        if let (Some(app),Some(window))=(crate::app(),crate::window()) {
            let menu=window.global::<ChatMenu>();
            let session=app.session_of(&pane);
            if !window.get_history_visible() || app.active_id() != pane
                || menu.get_open() != pane || menu.get_history_owner() != session.as_str()
                || menu.get_submenu() != "history" || crate::launch_view::is_instant_open()
                || app.engine.borrow().panes().active_session() != session { return; }
            if !app.engine.borrow_mut().switch_chat(&session, &choice) {
                close(&window);
                // i18n: cannot switch a busy or changed chat from history
                app.engine.borrow_mut().report_error(&tr!("This chat is busy or changed. Reopen saved chats when it is idle."));
            }
            crate::pump_now(&app);
        }
    });
    menu.bind_opened(|pane| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            open(&app, &window, &pane);
        }
    });
    menu.bind_artifacts(|| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            artifacts(&app, &window);
        }
    });
    menu.bind_loaded_skills(|| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            let session = app.session_of(&window.global::<ChatMenu>().get_open());
            close(&window);
            crate::skills_inspector_view::open(&app, &window, (!session.is_empty()).then_some(session.as_str()));
        }
    });
    menu.bind_search_in_chat(|| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            let pane = window.global::<ChatMenu>().get_open().to_string();
            close(&window);
            crate::find_view::open_in(&app, &window, &pane);
        }
    });
    menu.bind_agents_toggled(|| {
        crate::with_window(|app, window| {
            let teammate = people_view::with(app, &window.global::<ChatMenu>().get_open());
            close(window);
            if let Some(teammate) = teammate {
                people_view::menu::toggle_agents(app, &teammate);
            }
        });
    });
    menu.bind_pick(|submenu, value| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            pick(&app, &window, &submenu, &value);
            crate::pump_now(&app);
        }
    });
}
