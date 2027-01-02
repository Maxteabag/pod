//! Teammates in the window. What [`clarp_engine::people`] knows is drawn in
//! the list, the panes and the composer that agents' chats have, and no Host
//! is told of any of it.

pub(crate) mod find;
mod invite;
pub(crate) mod list;
pub(crate) mod menu;
pub(crate) mod names;
mod notify;
pub(crate) mod person;
mod pictures;
pub(crate) mod rows;
pub(crate) mod saving;
pub(crate) mod shelf;
pub(crate) mod things;
pub(crate) mod voice;

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use clarp_core::chat_key::ChatKey;
use clarp_core::org_client::Act;
use clarp_core::people::Attachment as Waiting;
use clarp_engine::people::{NewFile, People, PeopleChange};
use slint::SharedString;

use crate::{App, AppWindow, Attachment, control, org_view, view};

pub(crate) use list::{Teammates, visited};
pub(crate) use notify::{clicked as notice_clicked, tell};
pub(crate) use pictures::{of as picture_of, portrait, trim_caches};

/// Answers that arrive together are taken in together.
static SCHEDULED: AtomicBool = AtomicBool::new(false);

pub(crate) fn source(runtime: tokio::runtime::Handle) -> People {
    People::new(runtime, folder(), || {
        if !SCHEDULED.swap(true, Ordering::AcqRel) && slint::invoke_from_event_loop(woken).is_err() {
            SCHEDULED.store(false, Ordering::Release);
        }
    })
}

/// Where chats and pictures are kept on this computer.
fn folder() -> PathBuf {
    let named = std::env::var_os("CLARP_PEOPLE").filter(|path| !path.is_empty()).map(PathBuf::from);
    let usual = || clarp_core::dirs::data_home().map(|data| data.join("clarp").join("people"));
    named.or_else(usual).unwrap_or_else(|| std::env::temp_dir().join(format!("clarp-people-{}", std::process::id())))
}

fn woken() {
    SCHEDULED.store(false, Ordering::Release);
    crate::with_window(settle);
}

/// Shows what was saved at once, and looks for the sign-ins.
pub(crate) fn begin(app: &Rc<App>, window: &AppWindow) {
    crate::call_view::begin(app);
    org_view::know_members(app, window);
    settle(app, window);
}

/// Takes in what arrived, and shows it.
pub(crate) fn settle(app: &Rc<App>, window: &AppWindow) {
    let changes = app.people.borrow_mut().pump();
    if !changes.is_empty() {
        show(app, window, &changes);
    }
}

thread_local! {
    static WAITING: Cell<usize> = const { Cell::new(0) };
}

/// Draws it again after `wait` as if `change` had happened then: what is said
/// depends on how long something takes.
pub(crate) fn again_in(wait: Duration, change: PeopleChange) {
    // Each message and each connection asks once. More than this is a storm.
    if WAITING.get() >= 64 {
        return;
    }
    WAITING.set(WAITING.get() + 1);
    slint::Timer::single_shot(wait + Duration::from_millis(20), move || {
        WAITING.set(WAITING.get() - 1);
        crate::with_window(|app, window| show(app, window, &[change]));
    });
}

/// Nothing borrows the source while the window changes: what is drawn asks it.
fn show(app: &Rc<App>, window: &AppWindow, changes: &[PeopleChange]) {
    for change in changes {
        if let PeopleChange::Closed(org, user) = change {
            app.engine.borrow_mut().forget_messages_to(org, user.as_ref());
            app.reload_drafts();
        }
    }
    crate::call_view::people_changed(app, window, changes);
    // While somebody talks that is all that happens, many times a second.
    if changes.iter().all(|change| matches!(change, PeopleChange::CallSeen | PeopleChange::Call)) {
        return;
    }
    if changes.iter().any(|change| matches!(change, PeopleChange::Chats | PeopleChange::Account | PeopleChange::Picture(..))) {
        app.refresh_chat_list(window);
    }
    app.refresh_teammates(window, changes);
    person::refresh(app, window);
    crate::account_view::refresh(app, window, changes);
    crate::share_view::people_changed(app, window, changes);
    crate::launch_view::people_changed(app, window, changes);
    crate::find_view::people_changed(app, window, changes);
    things::follow(app, window, changes);
    saving::people_changed(app, window, changes);
    crate::artifact_panel::history_changed();
    crate::publications_view::people_changed(app, window);
    crate::artifact_panel::sync_chat_artifacts_if_open(app, window);
    org_view::people_changed(app, window, changes);
    org_view::computers::people_changed(app, window, changes);
    org_view::calls::people_changed(app, window, changes);
    for change in changes {
        if let PeopleChange::NotDone(why) | PeopleChange::NotAttached(why) = change {
            app.engine.borrow_mut().report_error(why);
        }
    }
    // What the engine was told of it is drawn with the rest.
    let told = app.engine.borrow_mut().pump();
    if !told.is_empty() {
        app.refresh(&told);
    }
    if changes.iter().any(|change| matches!(change, PeopleChange::Found | PeopleChange::Hits)) {
        crate::commands::refresh_switcher(app, window);
    }
    for change in changes {
        if let PeopleChange::Arrived(news) = change {
            notify::arrived(app, window, news);
        }
    }
    if app.active_chat().is_some_and(|chat| chat.is_teammate()) {
        crate::app::events::check_visible_read();
    }
}

/// The colour of the organization `chat` is in, where there are more of them
/// to tell apart.
pub(crate) fn mark_of(app: &App, chat: &ChatKey) -> Option<slint::Color> {
    let ChatKey::Teammate { org, .. } = chat else { return None };
    let people = app.people.borrow();
    let color = people.organization(org)?.color.filter(|_| people.organizations().len() > 1);
    color.map(|color| org_view::mark(Some(color)))
}

/// The teammate whose chat pane `pane` shows.
pub(crate) fn with(app: &App, pane: &str) -> Option<ChatKey> {
    app.chat_of(pane).filter(ChatKey::is_teammate)
}

/// Opens the chat with a teammate in the active pane. It exists for them
/// too once something was sent.
pub(crate) fn open(app: &Rc<App>, window: &AppWindow, chat: &ChatKey) {
    crate::app::wire::show_chats(app, window);
    put_in_front(app, chat);
}

/// The chat is in the active pane now, because the person wanted it there.
pub(crate) fn put_in_front(app: &Rc<App>, chat: &ChatKey) {
    list::visited(app, chat);
    app.engine.borrow_mut().with_panes(|panes| panes.set_active_chat(chat));
    crate::app::events::pump_pending(app);
}

/// Whether there is a chat with them. Until something is sent to somebody
/// there is none.
pub(crate) fn has_met(app: &App, chat: &ChatKey) -> bool {
    app.people.borrow().person(chat).is_some_and(|person| person.chat.is_some())
}

/// Whether whoever acts now may send something in `chat` ([`Act::Write`]), or
/// call there ([`Act::Call`]). What comes first with a teammate also begins
/// the chat, and that is a decision like others.
pub(crate) fn may_reach(app: &App, chat: &ChatKey, act: Act) -> bool {
    control::may_in(app, chat, act) && (has_met(app, chat) || control::may_in(app, chat, Act::Decide))
}

/// Sends what is written in `pane` to the teammate whose chat it shows. None
/// when it shows none. Nothing in the answer means that the words stay where
/// they are, otherwise it is the message's row.
pub(crate) fn send(app: &Rc<App>, window: &AppWindow, pane: &str, text: &str) -> Option<SharedString> {
    let chat = with(app, pane)?;
    // Whoever drives this window may write a draft. What they send says who
    // wrote it, and only goes where the person lets them.
    if !may_reach(app, &chat, Act::Write) || !app.people.borrow_mut().send_draft(&chat, text) {
        return Some(SharedString::new());
    }
    list::visited(app, &chat);
    app.engine.borrow_mut().set_draft(&chat, "");
    app.replace_draft(&chat, "", None);
    let row = app.people.borrow().conversation(&chat).and_then(|conversation| {
        conversation.rows().iter().rev().find(|message| message.pending && message.role == "user").map(|message| message.id.clone())
    });
    app.scroll_after_send(pane);
    settle(app, window);
    Some(row.unwrap_or_default().into())
}

/// A message that was refused goes once more. It speaks for the person.
pub(crate) fn send_again(app: &Rc<App>, window: &AppWindow, pane: &str, row: &str) {
    if let Some(chat) = with(app, pane).filter(|chat| may_reach(app, chat, Act::Write)) {
        app.people.borrow_mut().retry(&chat, row);
        settle(app, window);
    }
}

/// Words that did not arrive are gone with this.
pub(crate) fn remove_unsent(app: &Rc<App>, window: &AppWindow, pane: &str, row: &str) {
    if let Some(chat) = with(app, pane).filter(|chat| control::may_in(app, chat, Act::Decide)) {
        app.people.borrow_mut().discard(&chat, row);
        settle(app, window);
    }
}

pub(crate) fn attach(app: &Rc<App>, window: &AppWindow, chat: &ChatKey, paths: Vec<PathBuf>) {
    for path in paths {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let content_type = content_type(&path, &name);
        app.people.borrow_mut().attach(chat, NewFile { path, name, content_type });
    }
    settle(app, window);
    crate::pump_now(app);
}

fn content_type(path: &std::path::Path, name: &str) -> String {
    use std::io::Read;
    let mut start = Vec::new();
    if let Ok(file) = std::fs::File::open(path) {
        let _ = file.take(64).read_to_end(&mut start);
    }
    clarp_core::attachments::content_type(name, &start)
}

/// A picture that was pasted.
pub(crate) fn attach_picture(app: &Rc<App>, window: &AppWindow, chat: &ChatKey, png: Vec<u8>) {
    // i18n: a teammate's chat: the name a pasted picture is sent with, without ".png"
    let name = format!("{}.png", clarp_core::tr!("Picture"));
    app.people.borrow_mut().attach_bytes(chat, &name, "image/png", png);
    settle(app, window);
    crate::pump_now(app);
}

/// A file that waits with the draft, as the composer shows it. The window
/// calls the chat `name`.
pub(crate) fn chip(file: &Waiting, name: &str) -> Attachment {
    let picture = file.content_type.starts_with("image/") && !file.copying && file.problem.is_none();
    let status = match (&file.problem, file.copying) {
        (Some(_), _) => "failed",
        (None, true) => "uploading",
        (None, false) => "ready",
    };
    Attachment {
        id: file.id.as_str().into(),
        name: file.name.as_str().into(),
        status: status.into(),
        thumbnail: if picture { view::pictures::thumbnail(&file.path, name) } else { slint::Image::default() },
    }
}

/// Takes a file away from the draft in `pane`. False when no teammate's chat
/// is there.
pub(crate) fn detach(app: &Rc<App>, window: &AppWindow, pane: &str, id: &str) -> bool {
    let Some(chat) = with(app, pane) else { return false };
    app.people.borrow_mut().detach(&chat, id);
    settle(app, window);
    true
}

pub(crate) fn load_older(app: &Rc<App>, window: &AppWindow, pane: &str) -> bool {
    let Some(chat) = with(app, pane) else { return false };
    app.people.borrow_mut().load_older(&chat);
    settle(app, window);
    true
}

/// The person looked at the active chat to its end. True when that chat is a
/// teammate's.
pub(crate) fn read(app: &Rc<App>, window: &AppWindow) -> bool {
    let Some(chat) = app.active_chat().filter(ChatKey::is_teammate) else { return false };
    let name = app.name_for(&chat);
    // The end shows for a moment on the way to an older message.
    if crate::search_view::seeking_message(&name) {
        return true;
    }
    if crate::app::events::shows_chats(app, window) && app.displays_teammate(&chat) && app.active_report().reading_the_end() {
        app.people.borrow_mut().seen(&chat);
        crate::platform::desktop::close_teammate(&name);
        settle(app, window);
    }
    true
}

/// Everything is written before the app closes.
pub(crate) fn finish(app: &App) {
    crate::call_view::leave(app);
    app.people.borrow_mut().flush();
}
