//! Somebody calls: a card over the window, which leaves the keyboard where it
//! is, the ring tone, and a popup of the desktop where the window is not
//! looked at.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use clarp_core::chat_key::ChatKey;
use clarp_core::tr;
use clarp_presenter::people::{asked_for_call, call_kind, missed_call};
use slint::ComponentHandle;

use super::sound;
use crate::model_sync::sync_model_rc;
use crate::platform::desktop::{self, Note};
use crate::{App, AppWindow, RingingCall, StageBridge, control, people_view, view};

// i18n-screen: Call with a colleague

/// How large the portrait on the card is.
const FACE: f32 = 40.;

thread_local! {
    /// The chats that have a popup of the desktop.
    static TOLD: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// The window may go to the back while it rings.
    static LOOKS: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
}

struct Calls {
    chat: ChatKey,
    name: String,
    organization: String,
    video: bool,
    /// That it was their agent that asked for it, if it was.
    asked: String,
}

pub(super) fn sync(app: &Rc<App>, window: &AppWindow) {
    let calls: Vec<Calls> = {
        let people = app.people.borrow();
        let several = people.organizations().len() > 1;
        let of = |ring: &clarp_engine::people::Ring| {
            let person = people.person(&ring.chat)?;
            let organization = if several { person.organization.name.clone() } else { String::new() };
            let asked = ring.asked_by().map(|agent| asked_for_call(agent, person.name, false)).unwrap_or_default();
            Some(Calls { chat: ring.chat.clone(), name: person.name.to_owned(), organization, video: ring.video, asked })
        };
        people.rings().iter().filter_map(of).collect()
    };
    let rows = calls.iter().map(|call| RingingCall {
        chat: app.name_for(&call.chat).into(),
        name: call.name.as_str().into(),
        initial: view::initial(&call.name),
        portrait: people_view::portrait(app, &call.chat, FACE),
        kind: call_kind(call.video).into(),
        asked: call.asked.as_str().into(),
        organization: call.organization.as_str().into(),
        mark: people_view::mark_of(app, &call.chat).unwrap_or_default(),
        video: call.video,
    });
    let bridge = window.global::<StageBridge>();
    sync_model_rc(&bridge.get_rings(), rows.collect(), |rings| bridge.set_rings(rings));
    // Whoever talks already sees the card, and does not get the tone into
    // their ear. Whether agents' answers are spoken is another matter.
    let quiet = app.people.borrow().is_in_call() || control::talks_with_agents();
    sound::ring(!calls.is_empty() && !quiet);
    popups(app, &calls);
    LOOKS.with_borrow_mut(|looks| match looks {
        Some(_) if calls.is_empty() => *looks = None,
        None if !calls.is_empty() => {
            let timer = slint::Timer::default();
            timer.start(slint::TimerMode::Repeated, Duration::from_secs(1), || crate::with_window(sync));
            *looks = Some(timer);
        }
        _ => {}
    });
}

fn popups(app: &App, calls: &[Calls]) {
    let now: Vec<String> = calls.iter().map(|call| app.name_for(&call.chat)).collect();
    let over = TOLD.with_borrow_mut(|told| told.extract_if(.., |chat| !now.contains(chat)).collect::<Vec<_>>());
    for chat in over {
        desktop::close_ring(&chat);
    }
    if desktop::window_focused() || !crate::app::events::popups_wanted(&app.engine.borrow()) {
        return;
    }
    for (call, chat) in calls.iter().zip(now) {
        if TOLD.with_borrow(|told| told.contains(&chat)) {
            continue;
        }
        TOLD.with_borrow_mut(|told| told.push(chat.clone()));
        let mut body = call_kind(call.video);
        if !call.organization.is_empty() {
            // i18n: a notification while a colleague calls; {0} is "Audio call" or "Video call", {1} the organization's name
            body = tr!("{0}, {1}", body, call.organization);
        }
        if !call.asked.is_empty() {
            body = format!("{body}\n{}", call.asked);
        }
        desktop::notify(Note {
            title: call.name.clone(),
            body,
            session: chat,
            host: desktop::RINGING.to_owned(),
            choices: vec![
                // i18n: a notification while a colleague calls, button: you take it (verb)
                (desktop::ANSWER.to_owned(), tr!("verb" => "Answer")),
                // i18n: a notification while a colleague calls, button: you do not take it (verb)
                (desktop::DECLINE.to_owned(), tr!("Decline")),
            ],
            ..Note::default()
        });
    }
}

/// Nobody took the call.
pub(super) fn missed(app: &Rc<App>, window: &AppWindow, chat: &ChatKey, video: bool) {
    let name = app.people.borrow().person(chat).map(|person| person.name.to_owned());
    if let Some(name) = name {
        people_view::tell(app, window, chat, &name, &missed_call(video));
    }
}
