//! Teammates and what was said to them, in the quick switcher and on the
//! search page. Their organizations are asked. No computer is.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use clarp_core::chat_key::ChatKey;
use clarp_presenter::people::{hit_line, hit_snippet, team_member};

use super::list;
use crate::search_view::{self, DEBOUNCE};
use crate::switcher::{Item, Person};
use crate::{App, AppWindow, people_view};

thread_local! {
    /// What the organizations were last asked for, or are about to be, and
    /// whether that was for messages too.
    static ASKED: RefCell<(String, bool)> = const { RefCell::new((String::new(), false)) };
    static TIMER: slint::Timer = slint::Timer::default();
}

/// The switcher opened. The next words are asked afresh.
pub(crate) fn forget_asked() {
    TIMER.with(slint::Timer::stop);
    ASKED.take();
}

/// Asks who has `query` in the name, and for `messages` with it, once the
/// typing pauses.
pub(crate) fn ask(app: &App, query: &str, messages: bool) {
    let asked = (query.trim().to_owned(), messages);
    if ASKED.with_borrow(|before| *before == asked) {
        return;
    }
    let nothing = asked.0.is_empty();
    ASKED.set(asked);
    if nothing {
        TIMER.with(slint::Timer::stop);
        app.people.borrow_mut().search("");
        return;
    }
    TIMER.with(|timer| timer.start(slint::TimerMode::SingleShot, DEBOUNCE, || {
        crate::with_window(|app, window| {
            let (query, messages) = ASKED.with_borrow(Clone::clone);
            if messages {
                app.people.borrow_mut().search(&query);
            }
            app.people.borrow_mut().look_up(&query);
            people_view::settle(app, window);
        });
    }));
}

/// The teammates whose name has `query` in it: those with a chat, then
/// everybody else who was found.
pub(crate) fn people(app: &App, query: &str) -> Vec<Person> {
    let needle = query.trim().to_lowercase();
    let fits = |name: &str| name.to_lowercase().contains(&needle);
    let kept = list::kept(app);
    let open = app.active_teammate();
    let people = app.people.borrow();
    let row = |chat: &ChatKey, name: &str, organization: &str, unread: bool| Person {
        chat: app.name_for(chat),
        name: crate::view::one_line(name),
        detail: team_member(organization),
        unread,
        visited_ms: kept.visited(chat),
        open: open.as_ref() == Some(chat),
    };
    let chats = people.chats();
    let mut rows: Vec<Person> = chats.iter().filter(|chat| fits(&chat.name))
        .map(|chat| row(&chat.chat, &chat.name, &chat.organization, chat.unread > 0)).collect();
    if !needle.is_empty() {
        let known: HashSet<&ChatKey> = chats.iter().map(|row| &row.chat).collect();
        let others = people.found().people.iter().filter(|found| fits(&found.member.name) && !known.contains(&found.chat));
        rows.extend(others.map(|found| row(&found.chat, &found.member.name, &found.organization, false)));
    }
    rows
}

/// What was found in the chats with teammates.
#[derive(Default)]
pub(crate) struct Messages {
    /// Each with when it was said, the newest first.
    pub(crate) rows: Vec<(i64, Item)>,
    pub(crate) searching: bool,
    pub(crate) more: bool,
    pub(crate) problem: Option<String>,
}

pub(crate) fn messages(app: &App, query: &str) -> Messages {
    let words = query.trim();
    if words.is_empty() {
        return Messages::default();
    }
    let people = app.people.borrow();
    let connected = people.organizations().iter().any(|org| org.link == clarp_engine::people::Link::Connected);
    let hits = people.hits();
    // What was found for other words is no answer to these.
    if hits.question != words {
        return Messages { searching: connected, ..Messages::default() };
    }
    let several = people.organizations().len() > 1;
    let now = chrono::Local::now();
    let rows = hits.messages.iter().map(|hit| {
        let ChatKey::Teammate { org, .. } = &hit.chat else { return (0, None) };
        let me = people.organization(org).map(|org| org.me().clone());
        let when = clarp_core::time_format::chat_stamp(hit.message.ts_ms, &now);
        let target = search_view::message_target(&app.name_for(&hit.chat), &hit.message.id);
        let snippet = search_view::marked(&hit_snippet(hit, words));
        (hit.message.ts_ms, Some(Item::message(target, hit_line(hit, me.as_ref(), &when, several), snippet)))
    });
    Messages {
        rows: rows.filter_map(|(at, item)| Some((at, item?))).collect(),
        searching: hits.loading,
        more: hits.more,
        problem: hits.problem.clone(),
    }
}

/// The next page of messages from every organization that has one.
pub(crate) fn load_more(app: &Rc<App>, window: &AppWindow) {
    app.people.borrow_mut().search_further();
    people_view::settle(app, window);
}

/// Opens the chat that the window calls `name`. False when it is no
/// teammate's.
pub(crate) fn open(app: &Rc<App>, window: &AppWindow, name: &str) -> bool {
    let Some(chat) = app.teammate(name) else { return false };
    people_view::open(app, window, &chat);
    true
}
