//! The profile of a teammate: who they are, what is chosen for the chat with
//! them, which agents are in it, and what was shared there. An agent's is in
//! `profile_view`, and this one stands in the same place with the same cards.

use crate::control::bindings::*;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use clarp_core::chat_key::ChatKey;
use clarp_core::org_client::{Act, DirectSetting, OrgArtifactSummary, SeatHistory, Transcribe};
use clarp_core::tr;
use clarp_engine::people::Person;
use clarp_presenter::org_governance::{readable_slug, role_name};
use clarp_presenter::people::{self as presenter, Standing, status};
use slint::ComponentHandle;

use super::{invite, menu, things};
use crate::commands::Below;
use crate::model_sync::{sync_model_rc, sync_strings};
use crate::{App, AppWindow, PersonAgent, PersonBridge, PersonThing, avatar_view, commands, control, view};

// i18n-screen: Colleague's profile

pub(crate) const OVERLAY: &str = "person";
/// How much of what was shared the profile lists itself.
const NEWEST: usize = 5;

thread_local! {
    /// Whose profile is open, and what it was opened over.
    static OPEN: RefCell<Option<(ChatKey, Below)>> = const { RefCell::new(None) };
}

fn shown() -> Option<ChatKey> {
    OPEN.with_borrow(|open| open.as_ref().map(|(chat, _)| chat.clone()))
}

/// Opens the profile of the person `chat` is with.
pub(crate) fn open(app: &Rc<App>, window: &AppWindow, chat: &ChatKey) {
    if !chat.is_teammate() {
        return;
    }
    let below = match OPEN.take() {
        // Somebody else's takes its place.
        Some((_, below)) if app.overlay.borrow().as_str() == OVERLAY => below,
        _ => Below::now(app, window),
    };
    OPEN.set(Some((chat.clone(), below)));
    {
        let mut people = app.people.borrow_mut();
        // It reads who they are, also when nothing was ever said.
        people.open(chat);
        people.look_at_shared(chat);
    }
    invite::begin(app, chat);
    fill(app, window);
    commands::open_overlay(app, window, OVERLAY);
    super::settle(app, window);
}

/// Something opens over the profile.
pub(crate) fn put_aside() -> Below {
    let Some((chat, below)) = OPEN.take() else { return Below::default() };
    let choice = invite::put_aside();
    Below::dialog(below.panel(), move |app, window| {
        choice.put_back();
        OPEN.set(Some((chat, below)));
        commands::open_overlay(app, window, OVERLAY);
        fill(app, window);
    })
}

pub(crate) fn close(app: &App, window: &AppWindow) {
    if app.overlay.borrow().as_str() == OVERLAY {
        commands::close_overlay(app, window);
    }
}

/// What it was opened over is there again. False when nobody's was open.
pub(crate) fn give_back(app: &App, window: &AppWindow) -> bool {
    let Some((_, below)) = OPEN.take() else { return false };
    below.show(app, window);
    true
}

/// The profile closes for what it leads to.
fn leave(app: &App, window: &AppWindow) {
    let below = OPEN.with_borrow_mut(|open| open.as_mut().map(|(_, below)| std::mem::take(below))).unwrap_or_default();
    close(app, window);
    below.leave(app, window);
}

/// Something about teammates changed.
pub(super) fn refresh(app: &App, window: &AppWindow) {
    if app.overlay.borrow().as_str() == OVERLAY {
        fill(app, window);
    }
}

/// Draws what is known. A row that is the same stays, with the keyboard on it.
fn fill(app: &App, window: &AppWindow) {
    let Some(chat) = shown() else { return };
    let portrait = super::portrait(app, &chat, avatar_view::sizes(app).card);
    let people = app.people.borrow();
    // Their organization can have been left meanwhile.
    let Some(person) = people.person(&chat) else {
        drop(people);
        return close(app, window);
    };
    let bridge = window.global::<PersonBridge>();
    let said = status(&Standing::of(&person, Instant::now()));
    bridge.set_session(app.name_for(&chat).into());
    bridge.set_name(person.name.into());
    bridge.set_initial(view::initial(person.name));
    bridge.set_portrait(portrait);
    bridge.set_status(said.text.into());
    bridge.set_trouble(said.trouble);
    let member = person.member;
    bridge.set_bio(member.map(|member| member.bio.as_str()).unwrap_or_default().into());
    bridge.set_role(member.map(|member| role_name(&member.role)).unwrap_or_default().into());
    let groups: Vec<_> = member.into_iter().flat_map(|member| &member.groups).map(|group| readable_slug(group)).collect();
    bridge.set_groups(groups.join(", ").into());
    bridge.set_organization(person.organization.name.as_str().into());
    bridge.set_problem(person.problem.unwrap_or_default().into());
    let org = person.organization;
    bridge.set_readers(presenter::readers(person.chat, people.own_settings(&org.key), &people.acting_hosts(&org.key), org.me(), person.name).into());
    chosen(&bridge, &person);
    bridge.set_calls_offered(people.can_call(&chat));
    bridge.set_calls_missing(person.organization.abilities.calls && !people.carries_calls());
    bridge.set_transcripts_offered(people.can_call(&chat) && person.organization.abilities.transcripts);
    invite::fill(app, &bridge, &chat, &person);
    let shared: Vec<_> = people.shared(&chat).take(NEWEST).map(|artifact| thing(&chat, artifact)).collect();
    let nothing = shared.is_empty() && person.chat.is_some();
    // i18n: colleague's profile, under "Shared in this chat" while there is nothing (sentence)
    bridge.set_things_note(if nothing { tr!("Nothing yet.") } else { String::new() }.into());
    sync_model_rc(&bridge.get_things(), shared, |things| bridge.set_things(things));
}

/// What is chosen for the chat, and the agents in it.
fn chosen(bridge: &PersonBridge<'_>, person: &Person<'_>) {
    bridge.set_has_chat(person.chat.is_some());
    let Some(direct) = person.chat else { return };
    let mute = presenter::mute_choices(direct.settings.muted_until, chrono::Utc::now().timestamp_millis());
    let current = mute.iter().position(|choice| choice.current).unwrap_or(0);
    sync_strings(&bridge.get_mute_choices(), mute.iter().map(|choice| &choice.label), |choices| bridge.set_mute_choices(choices));
    bridge.set_mute_index(current as i32);
    bridge.set_notify(direct.settings.notify);
    bridge.set_ring(direct.settings.ring);
    let transcribe = presenter::transcribe_choices(direct.settings.transcribe);
    let current = transcribe.iter().position(|choice| choice.current).unwrap_or(0);
    sync_strings(&bridge.get_transcribe_choices(), transcribe.iter().map(|choice| &choice.label), |choices| bridge.set_transcribe_choices(choices));
    bridge.set_transcribe_index(current as i32);
    bridge.set_device_note(presenter::device_note(direct).unwrap_or_default().into());
    let organization = person.organization;
    let agents = presenter::seats(direct, organization.me(), &organization.name).into_iter().map(|seat| PersonAgent {
        seat: seat.id.into(), name: seat.name.into(), note: seat.note.into(), asks: seat.asks, asks_less: seat.asks_less, removable: seat.removable,
    });
    sync_model_rc(&bridge.get_agents(), agents.collect(), |agents| bridge.set_agents(agents));
    bridge.set_stop_label(presenter::stop_label(direct).unwrap_or_default().into());
}

fn thing(chat: &ChatKey, artifact: &OrgArtifactSummary) -> PersonThing {
    let ChatKey::Teammate { org, .. } = chat else { return PersonThing::default() };
    PersonThing {
        id: things::name(org, &artifact.artifact_id).into(),
        title: artifact.title.as_str().into(),
        note: view::stamp(artifact.created_at).into(),
    }
}

fn act(run: impl FnOnce(&Rc<App>, &AppWindow, &ChatKey)) {
    let Some(chat) = shown() else { return };
    crate::with_window(|app, window| {
        run(app, window, &chat);
        super::settle(app, window);
    });
}

/// What an agent is let into is for the person to say, or for whom they let
/// do it. A yes to one that asks is theirs (`yes`).
fn seats(yes: bool, run: impl FnOnce(&mut clarp_engine::people::People, &ChatKey)) {
    act(|app, _, chat| {
        let may = if yes { control::may_in_at_their_word } else { control::may_in };
        if may(app, chat, Act::Seat) {
            run(&mut app.people.borrow_mut(), chat);
        }
    });
}

fn history(all: bool) -> SeatHistory {
    if all { SeatHistory::All } else { SeatHistory::New }
}

pub(crate) fn wire(window: &AppWindow) {
    let bridge = window.global::<PersonBridge>();
    bridge.bind_open_for(|text| {
        crate::with_window(|app, window| {
            if let Some(chat) = app.teammate(&text) {
                open(app, window, &chat);
            }
        });
    });
    bridge.bind_close(|| crate::with_window(|app, window| close(app, window)));
    bridge.bind_write(|| act(|app, window, chat| {
        leave(app, window);
        super::open(app, window, chat);
        app.focus_composer();
    }));
    bridge.bind_set_mute(|index| act(|app, _, chat| {
        let until = menu::settings(app, chat).and_then(|settings| settings.muted_until);
        let choices = presenter::mute_choices(until, chrono::Utc::now().timestamp_millis());
        if let Some(choice) = usize::try_from(index).ok().and_then(|index| choices.get(index)) {
            menu::mute(app, chat, choice.value);
        }
    }));
    bridge.bind_set_notify(|on| act(|app, _, chat| menu::set(app, chat, DirectSetting::Notify(on))));
    bridge.bind_set_ring(|on| act(|app, _, chat| menu::set(app, chat, DirectSetting::Ring(on))));
    bridge.bind_set_transcribe(|index| act(|app, _, chat| {
        let choices = presenter::transcribe_choices(Transcribe::Default);
        let Some(choice) = usize::try_from(index).ok().and_then(|index| choices.get(index)) else { return };
        let setting = presenter::transcribe_setting(choice.value);
        // These can come to a yes without another one.
        let agrees = matches!(setting, Transcribe::Always | Transcribe::Default);
        if !agrees || control::may_in_at_their_word(app, chat, Act::Decide) {
            menu::set(app, chat, DirectSetting::Transcribe(setting));
        }
    }));
    bridge.bind_call(|video| act(|app, window, chat| {
        leave(app, window);
        crate::call_view::start(app, window, chat, video);
    }));
    bridge.bind_stop_agents(|| act(|app, _, chat| {
        menu::toggle_agents(app, chat);
    }));
    bridge.bind_allow(|seat, all| seats(true, |people, chat| people.answer_agent(chat, seat.into(), Some(history(all)))));
    bridge.bind_decline(|seat| seats(false, |people, chat| people.answer_agent(chat, seat.into(), None)));
    bridge.bind_take_out(|seat| seats(false, |people, chat| people.remove_agent(chat, seat.into())));
    bridge.bind_pick_agent(|index| act(|app, window, _| {
        invite::pick_agent(index);
        refresh(app, window);
    }));
    bridge.bind_pick_history(|all| act(|app, window, _| {
        invite::pick_history(history(all));
        refresh(app, window);
    }));
    bridge.bind_invite(|| act(|app, _, chat| invite::invite(app, chat)));
    bridge.bind_open_thing(|id| act(|app, window, _| {
        crate::artifacts_view::open(app, window, &id);
    }));
    bridge.bind_show_things(|| act(|app, window, chat| {
        crate::publications_view::open(app, window, &app.name_for(chat));
    }));
}
