//! Triage of many chats: thin Slint/Engine adapter over [`clarp_presenter::triage`].

use crate::control::bindings::*;
use std::collections::{HashMap, HashSet};

use clarp_core::roster::AgentRow;
use clarp_engine::Engine;
use serde_json::{Map, Value, json};

#[allow(unused_imports)]
pub use clarp_presenter::triage::{
    Kind, SCOPES, SETTING, Snooze, counts_from, holds, in_scope, kind, label, presets,
    snooze_entry, until_for,
};

use crate::{App, people_view};

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn stored(engine: &Engine) -> Map<String, Value> {
    engine
        .settings()
        .get(SETTING)
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

fn host_for<'a>(engine: &'a Engine, session: &'a str) -> &'a str {
    clarp_core::all_hosts::split(session).map_or_else(|| engine.server_id(), |(host, _)| host)
}

/// Older desktop settings recorded just a session name. A newly saved
/// filter must not follow the same name to another Host or agent.
fn same_chat(engine: &Engine, session: &str, entry: &Value) -> bool {
    entry
        .get("host")
        .is_none_or(|id| id.as_str() == Some(host_for(engine, session)))
        && entry.get("agent_id").is_none_or(|id| {
            engine
                .roster()
                .find(session)
                .is_some_and(|row| id.as_str() == Some(row.agent_id.as_str()))
        })
}

fn local_snooze(
    engine: &Engine,
    map: &Map<String, Value>,
    session: &str,
    preview: &str,
    now: i64,
) -> Option<Snooze> {
    let entry = map.get(session)?;
    if !same_chat(engine, session, entry) {
        return None;
    }
    let value = snooze_entry(map, session, preview, now)?;
    if value.until == 0
        && let Some(previous) = entry.get("latest").and_then(Value::as_u64)
        && engine
            .latest_chat_position(session)
            .is_some_and(|latest| latest > previous)
    {
        return None;
    }
    Some(value)
}

pub fn snooze_for_message(engine: &Engine, session: &str, last_message: &str) -> Option<Snooze> {
    let map = engine.settings().get(SETTING)?.as_object()?;
    local_snooze(engine, map, session, last_message, now_ms())
}

pub fn active_snoozes(engine: &Engine, rows: &[AgentRow]) -> HashMap<String, String> {
    let Some(map) = engine
        .settings()
        .get(SETTING)
        .and_then(Value::as_object)
        .filter(|m| !m.is_empty())
    else {
        return HashMap::new();
    };
    let now = now_ms();
    rows.iter()
        .filter_map(|row| {
            local_snooze(engine, map, &row.session, &row.last_message, now)
                .map(|s| (row.session.clone(), label(&s)))
        })
        .collect()
}

pub fn pending(engine: &Engine) -> HashSet<String> {
    engine
        .pending_attention_sessions()
        .map(str::to_owned)
        .collect()
}

pub fn menu_target(engine: &Engine, session: &str) -> String {
    let Some(agent) = engine.roster().find(session) else {
        return String::new();
    };
    json!([host_for(engine, session), session, agent.agent_id]).to_string()
}

pub fn pick_snooze(app: &App, session: &str, choice: &str, original: &str) {
    // A teammate's name in the window is never another's.
    if app.teammate(session).is_some() {
        return set(app, session, choice);
    }
    if original.is_empty() || original != menu_target(&app.engine.borrow(), session) {
        // i18n: error when a menu still points to a chat that was replaced
        app.engine.borrow_mut().report_error(&clarp_core::tr!(
            "Pod could not verify this chat. Open the chat and try again."
        ));
        return;
    }
    set(app, session, choice);
}

pub fn open_row_menu(app: &App, window: &crate::AppWindow, session: &str) {
    use slint::ComponentHandle;
    if session.is_empty() || session.starts_with("pair:") {
        return;
    }
    if let Some(chat) = app.teammate(session) {
        return people_view::menu::open_row_menu(app, window, &chat);
    }
    let engine = app.engine.borrow();
    let Some(agent) = engine.roster().find(session) else {
        return;
    };
    let name = clarp_core::protocol::display_name(agent).to_owned();
    let snooze = snooze_for_message(&engine, &agent.session, &agent.last_message);
    let title = menu_title(&name, snooze.as_ref().map(label).as_deref());
    let choices: Vec<crate::RowChoice> = presets(snooze.is_some())
        .into_iter()
        .map(|(value, label)| crate::RowChoice {
            value: value.into(),
            label: label.into(),
        })
        .collect();
    let menu = window.global::<crate::RowMenu>();
    menu.set_snooze_target(menu_target(&engine, session).into());
    menu.set_title(title.into());
    menu.set_choices(slint::ModelRc::new(slint::VecModel::from(choices)));
    menu.set_session(session.into());
}

/// What stands over the choices of a chat's row, and until when it is snoozed.
pub(crate) fn menu_title(name: &str, until: Option<&str>) -> String {
    match until {
        // i18n: chat row right-click menu header when already snoozed; {0} is the agent's name, {1} is when the snooze ends
        Some(until) => clarp_core::tr!("{0}: snoozed until {1}", name, until),
        // i18n: chat row right-click menu header; {} is the agent's name
        None => clarp_core::tr!("Snooze {}", name),
    }
}

fn dismiss_row_menu(window: &crate::AppWindow) {
    use slint::ComponentHandle;
    let menu = window.global::<crate::RowMenu>();
    menu.set_session(slint::SharedString::new());
    menu.set_snooze_target(slint::SharedString::new());
    // The menu's focus scope goes away on the next layout. Restore the
    // previous keyboard region only if nothing else took focus meanwhile.
    slint::Timer::single_shot(std::time::Duration::ZERO, || {
        if let (Some(app), Some(window)) = (crate::app(), crate::window())
            && window.global::<crate::RowMenu>().get_session().is_empty()
        {
            crate::commands::regain_keyboard(&app, &window);
        }
    });
}

pub fn wire(window: &crate::AppWindow) {
    use slint::ComponentHandle;
    let menu = window.global::<crate::RowMenu>();
    menu.bind_opened(|session| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            open_row_menu(&app, &window, &session);
        }
    });
    menu.bind_dismiss(|| {
        if let Some(window) = crate::window() {
            dismiss_row_menu(&window);
        }
    });
    menu.bind_pick(|session, how| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            let menu = window.global::<crate::RowMenu>();
            let target = menu.get_snooze_target();
            dismiss_row_menu(&window);
            pick_snooze(&app, &session, &how, &target);
            crate::pump_now(&app);
        }
    });
}

pub fn set(app: &App, session: &str, how: &str) {
    if session.is_empty() || session.starts_with("pair:") {
        return;
    }
    if let Some(chat) = app.teammate(session) {
        return people_view::list::put_off(app, &chat, how);
    }
    {
        let mut engine = app.engine.borrow_mut();
        let Some(agent) = engine.roster().find(session) else {
            return;
        };
        let mut map = stored(&engine);
        if how == "wake" {
            if map
                .get(session)
                .is_some_and(|value| same_chat(&engine, session, value))
            {
                map.remove(session);
            }
        } else {
            map.insert(
                session.to_owned(),
                json!({
                    "until": until_for(how), "message": agent.last_message,
                    "host": host_for(&engine, session), "agent_id": agent.agent_id,
                    "latest": engine.latest_chat_position(session)
                }),
            );
        }
        engine.settings_mut().set(SETTING, Value::Object(map));
    }
    app.refresh(&[clarp_engine::Change::Roster]);
}

pub fn attention_queue(engine: &Engine) -> Vec<String> {
    engine
        .attention_queue()
        .into_iter()
        .filter(|session| !is_snoozed(engine, session))
        .collect()
}

/// Whether the chat the window calls `name` is snoozed, whoever it is with.
pub fn snoozed(app: &App, name: &str) -> bool {
    match app.teammate(name) {
        Some(chat) => people_view::list::put_off_until(app, &chat).is_some(),
        None => is_snoozed(&app.engine.borrow(), name),
    }
}

pub fn is_snoozed(engine: &Engine, session: &str) -> bool {
    engine
        .roster()
        .find(session)
        .is_some_and(|agent| snooze_for_message(engine, &agent.session, &agent.last_message).is_some())
}

pub fn tick(app: &App) {
    if app.engine.try_borrow_mut().is_ok() {
        people_view::list::wake(app);
    }
    let due = {
        let Ok(engine) = app.engine.try_borrow() else {
            return;
        };
        let Some(map) = engine
            .settings()
            .get(SETTING)
            .and_then(Value::as_object)
            .filter(|m| !m.is_empty())
        else {
            return;
        };
        let roster = engine.roster();
        let now = now_ms();
        map.iter()
            .filter(|(session, entry)| {
                let until = entry.get("until").and_then(Value::as_i64).unwrap_or(0);
                (until > 0 && now >= until)
                    || (until == 0
                        && same_chat(&engine, session, entry)
                        && roster.find(session).is_some_and(|agent| {
                            local_snooze(&engine, map, session, &agent.last_message, now).is_none()
                        }))
            })
            .map(|(session, _)| session.clone())
            .collect::<Vec<_>>()
    };
    if due.is_empty() {
        return;
    }
    if let Ok(mut engine) = app.engine.try_borrow_mut() {
        let mut map = stored(&engine);
        for session in &due {
            map.remove(session);
        }
        engine.settings_mut().set(SETTING, Value::Object(map));
    } else {
        return;
    }
    app.refresh(&[clarp_engine::Change::Roster]);
}
