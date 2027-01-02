//! What can be done with a teammate's chat from the menu of its pane, from
//! that of its row in the list, and by shortcut.

use clarp_core::chat_key::ChatKey;
use clarp_core::org_client::{Act, DirectSetting, DirectSettings, MUTED_FOR_GOOD};
use clarp_core::tr;
use clarp_presenter::people as presenter;
use slint::{ComponentHandle, ModelRc, VecModel};

use super::list;
use crate::{App, AppWindow, ChatChoice, ChatMenu, RowChoice, RowMenu, chat_menu, control};

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// For how long the chat can be put off, as an agent's can.
fn put_off_choices(put_off: bool) -> Vec<(String, String)> {
    let mut choices = clarp_presenter::triage::presets(put_off);
    if let Some((_, words)) = choices.iter_mut().find(|(value, _)| value == "message") {
        // i18n: chat menu and row menu of a colleague's chat, Snooze choice: quiet until they write again
        *words = tr!("Until the next message");
    }
    choices
}

/// The "⋯" of a pane, for the chat with a teammate. What only an agent has is
/// not in it.
pub(crate) fn fill(app: &App, window: &AppWindow, chat: &ChatKey) {
    let menu = window.global::<ChatMenu>();
    menu.set_view_shown(false);
    menu.set_coordination_shown(false);
    menu.set_activity_shown(false);
    menu.set_managed_host(false);
    menu.set_skills_count(0);
    let put_off = list::put_off_until(app, chat);
    menu.set_snooze_label(chat_menu::snooze_words(put_off.as_deref()).into());
    menu.set_snooze_choices(choices(put_off_choices(put_off.is_some()).into_iter().map(|(value, label)| (value, label, false))));
    let people = app.people.borrow();
    let direct = people.person(chat).and_then(|person| person.chat);
    menu.set_calls_shown(people.can_call(chat));
    menu.set_mute_shown(direct.is_some());
    let (now, until) = (now_ms(), direct.and_then(|direct| direct.settings.muted_until));
    menu.set_mute_label(presenter::mute_label(until, now).into());
    menu.set_mute_choices(choices(presenter::mute_choices(until, now).into_iter().map(|choice| (choice.value.into(), choice.label, choice.current))));
    menu.set_agents_label(direct.and_then(presenter::stop_label).unwrap_or_default().into());
}

fn choices(list: impl Iterator<Item = (String, String, bool)>) -> ModelRc<ChatChoice> {
    let list = list.map(|(value, label, current)| ChatChoice { value: value.into(), label: label.into(), current });
    ModelRc::new(VecModel::from(list.collect::<Vec<_>>()))
}

/// A choice in one of its submenus.
pub(crate) fn pick(app: &App, chat: &ChatKey, submenu: &str, value: &str) {
    match submenu {
        "snooze" => list::put_off(app, chat, value),
        "mute" => mute(app, chat, value),
        _ => {}
    }
}

/// The menu of the chat's row in the list.
pub(crate) fn open_row_menu(app: &App, window: &AppWindow, chat: &ChatKey) {
    let people = app.people.borrow();
    let Some(person) = people.person(chat) else { return };
    let put_off = list::put_off_until(app, chat);
    let choices: Vec<_> = put_off_choices(put_off.is_some()).into_iter().map(|(value, label)| RowChoice { value: value.into(), label: label.into() }).collect();
    let menu = window.global::<RowMenu>();
    let name = app.name_for(chat);
    menu.set_snooze_target(name.as_str().into());
    menu.set_title(crate::triage::menu_title(person.name, put_off.as_deref()).into());
    menu.set_choices(ModelRc::new(VecModel::from(choices)));
    menu.set_session(name.into());
}

/// Whether the person is quiet for now, as `value` of the choices says.
pub(crate) fn mute(app: &App, chat: &ChatKey, value: &str) {
    if let Some(until) = presenter::muted_until(value, now_ms()) {
        set(app, chat, DirectSetting::MutedUntil(until));
    }
}

pub(crate) fn mute_for_good(app: &App, chat: &ChatKey, muted: bool) {
    set(app, chat, DirectSetting::MutedUntil(muted.then_some(MUTED_FOR_GOOD)));
}

/// What the person has chosen for the chat. None before its first message.
pub(crate) fn settings(app: &App, chat: &ChatKey) -> Option<DirectSettings> {
    app.people.borrow().person(chat).and_then(|person| person.chat).map(|direct| direct.settings)
}

/// The source says that the window has to show it, as soon as it is asked.
/// It holds on all their devices, so it is for the person to choose, or for
/// whom they leave that to.
pub(crate) fn set(app: &App, chat: &ChatKey, change: DirectSetting) {
    if control::may_in(app, chat, Act::Decide) {
        app.people.borrow_mut().change(chat, vec![change]);
    }
}

/// Stops the agents in the chat, which whoever speaks there may, or lets them
/// go on. False without one: nobody stops a person.
pub(crate) fn toggle_agents(app: &App, chat: &ChatKey) -> bool {
    let stopped = app.people.borrow().person(chat).and_then(|person| person.chat).filter(|direct| presenter::stop_label(direct).is_some()).map(|direct| direct.stopped);
    let Some(stopped) = stopped else { return false };
    let may = if stopped { control::may_in(app, chat, Act::Decide) } else { control::may_speak_in(app, chat) };
    if may {
        app.people.borrow_mut().stop(chat, !stopped);
    }
    may
}

/// Stops the agents in the chat. False when none of them is going on.
pub(crate) fn stop_agents(app: &App, chat: &ChatKey) -> bool {
    agents_go_on(app, chat) && toggle_agents(app, chat)
}

/// Whether an agent in the chat can be stopped.
pub(crate) fn agents_go_on(app: &App, chat: &ChatKey) -> bool {
    app.people.borrow().person(chat).and_then(|person| person.chat).is_some_and(|direct| !direct.stopped && presenter::stop_label(direct).is_some())
}

/// The message that was refused last goes once more. It speaks for the person.
pub(crate) fn retry_latest(app: &App, chat: &ChatKey) -> bool {
    let row = app.people.borrow().conversation(chat).and_then(|conversation| {
        conversation.rows().iter().rev().find(|message| message.role == "user" && message.delivery_failed).map(|message| message.id.clone())
    });
    let Some(row) = row.filter(|_| super::may_reach(app, chat, Act::Write)) else { return false };
    app.people.borrow_mut().retry(chat, &row);
    true
}
