//! Teammates' chats in the list of chats.

use clarp_core::chat_key::ChatKey;
use clarp_engine::people::PersonRow;
use clarp_presenter::people::{self as presenter, Count, Kept, Place, PutOff};
use clarp_presenter::triage::{self, Snooze};

use crate::{App, AppWindow, ChatRow, view};

struct Listed {
    row: PersonRow,
    pinned: bool,
    put_off: Option<PutOff>,
}

/// What the list has to know of teammates' chats, read once for each drawing.
pub(crate) struct Teammates {
    rows: Vec<Listed>,
    /// A colour tells the organizations apart when there are more of them.
    several: bool,
    /// The one that is open.
    open: Option<ChatKey>,
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub(super) fn kept(app: &App) -> Kept {
    Kept::read(app.engine.borrow().settings().get(Kept::SETTING))
}

/// The number of the last message in the chat.
fn last_seq(app: &App, chat: &ChatKey) -> i64 {
    let people = app.people.borrow();
    people.person(chat).and_then(|person| person.chat?.last.as_ref().map(|last| last.seq)).unwrap_or(0)
}

/// Until when a chat is put off, in words.
fn until(put_off: PutOff) -> String {
    triage::label(&Snooze { until: put_off.until, message: String::new() })
}

impl Teammates {
    pub(crate) fn read(app: &App) -> Self {
        let kept = kept(app);
        let now = now_ms();
        let people = app.people.borrow();
        let rows = people.chats().into_iter().map(|row| {
            let seq = people.person(&row.chat).and_then(|person| person.chat?.last.as_ref().map(|last| last.seq)).unwrap_or(0);
            Listed { pinned: kept.pinned(&row.chat), put_off: kept.put_off_until(&row.chat, seq, now), row }
        });
        let open = app.engine.borrow().panes().active_chat().filter(|chat| chat.is_teammate()).cloned();
        Self { rows: rows.collect(), several: people.organizations().len() > 1, open }
    }

    pub(crate) fn count(&self) -> Count {
        presenter::counts(self.rows.iter().map(|listed| (&listed.row, listed.put_off.is_some())))
    }

    /// Those that belong in the list's `scope` and fit what was typed, each a
    /// family of one.
    pub(crate) fn rows(&self, app: &App, scope: &str, query: &str) -> Vec<(Place, Vec<ChatRow>)> {
        let shown = self.rows.iter().filter(|listed| {
            presenter::in_scope(scope, &listed.row, listed.put_off.is_some()) && presenter::matches(query, &listed.row)
        });
        shown.map(|listed| {
            let place = Place { pinned: listed.pinned, snoozed: listed.put_off.is_some(), at_ms: listed.row.at_ms };
            (place, vec![self.draw(app, listed)])
        }).collect()
    }

    fn draw(&self, app: &App, Listed { row, put_off, .. }: &Listed) -> ChatRow {
        let line = presenter::line(row);
        let unread = put_off.is_none() && row.unread > 0;
        ChatRow {
            session: app.name_for(&row.chat).into(),
            name: view::one_line(&row.name).into(),
            initial: view::initial(&row.name),
            stamp: view::stamp(row.at_ms).into(),
            preview: line.preview.into(),
            watch: line.warning.into(),
            label: line.label.into(),
            unread,
            unread_count: if unread { i32::try_from(row.unread).unwrap_or(i32::MAX) } else { 0 },
            muted: row.muted,
            snoozed: put_off.map(until).unwrap_or_default().into(),
            selected: self.open.as_ref() == Some(&row.chat),
            team: true,
            has_mark: self.several && row.color.is_some(),
            mark: crate::org_view::mark(row.color),
            ..ChatRow::default()
        }
    }
}

/// Keeps or lets go of the chat's place at the top.
pub(super) fn pin(app: &App, window: &AppWindow, chat: &ChatKey, pinned: bool) {
    let mut kept = kept(app);
    kept.pin(chat, pinned);
    save(app, window, &kept);
}

/// Puts the chat off, or takes it back with "wake".
pub(super) fn put_off(app: &App, window: &AppWindow, chat: &ChatKey, how: &str) {
    let mut kept = kept(app);
    let put_off = (how != "wake").then(|| PutOff { until: triage::until_for(how), seq: last_seq(app, chat) });
    kept.put_off(chat, put_off);
    save(app, window, &kept);
}

/// Until when the chat is put off, if it is.
pub(super) fn put_off_until(app: &App, chat: &ChatKey) -> Option<String> {
    kept(app).put_off_until(chat, last_seq(app, chat), now_ms()).map(until)
}

fn save(app: &App, window: &AppWindow, kept: &Kept) {
    app.engine.borrow_mut().settings_mut().set(Kept::SETTING, kept.save());
    app.refresh_chat_list(window);
}

/// Chats whose time has come are in the list again.
pub(super) fn wake(app: &App, window: &AppWindow) {
    let mut kept = kept(app);
    let now = now_ms();
    let chats: Vec<_> = app.people.borrow().chats().into_iter().map(|row| row.chat).collect();
    let over = chats.iter().fold(false, |over, chat| kept.wake(chat, last_seq(app, chat), now) || over);
    if over {
        save(app, window, &kept);
    }
}
