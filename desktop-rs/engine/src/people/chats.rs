//! The chats there are, what is said in them, and what is chosen for them.

use clarp_core::chat_key::{ChatKey, UserId};
use clarp_core::conversation::{Conversation, LoadKind};
use clarp_core::org_client::{
    AgentSeat, DirectChat, DirectFrom, DirectLast, DirectMessage, DirectPage, DirectSetting, DirectSettings, OrgFailure,
    OrgMember, OrgMemberChange, OrgRoomNotice, RoomId, SeatHistory,
};
use clarp_core::people::{Talk, agents_name};
use serde_json::Value;

use super::calls::Lines;
use super::shelf::Shelf;
use super::{AGAIN, Link, News, Organization, People, PeopleChange, now_ms};

/// How many messages are asked for at a time.
const PAGE: usize = 50;
/// A page on the way back to a message that was found.
const FAR: usize = 500;
/// Characters of a message in the list.
const PREVIEW: usize = 120;

/// A chat the organization has.
pub(super) struct Known {
    pub chat: DirectChat,
    /// How many times the list had been asked for when it came. An answer to
    /// one of those cannot know it yet.
    since: u64,
    /// The choices the organization has. `chat.settings` shows those that are
    /// still on their way to it as well.
    settings: DirectSettings,
    changing: Vec<(u64, Vec<DirectSetting>)>,
    changes: u64,
    /// How many times the list had been asked for when a choice was taken. An
    /// answer to one of those may be from before it.
    settled: u64,
    /// The newest message the person was told of, or that was there before.
    told: i64,
    pub problem: Option<String>,
}

/// A chat the window shows or has shown.
pub(super) struct Open {
    pub talk: Talk,
    /// What was saved of it is in it.
    pub restored: bool,
    /// It was read since the app began.
    read: bool,
    asking: bool,
    newer: bool,
    older: bool,
    /// It is read back to this message.
    back_to: Option<i64>,
    pub shelf: Shelf,
    pub calls: Lines,
}

/// A line in the list of chats.
#[derive(Clone, PartialEq, Eq)]
pub struct PersonRow {
    pub chat: ChatKey,
    pub name: String,
    pub organization: String,
    pub color: Option<usize>,
    pub preview: String,
    /// One's own words.
    pub own: bool,
    /// The agent that said it, as it is named among people.
    pub agent: Option<String>,
    pub at_ms: i64,
    pub unread: i64,
    /// A message was refused, and the person has to say what happens to it.
    pub failed: bool,
    pub waiting: bool,
    pub muted: bool,
    /// False for somebody who has left.
    pub active: bool,
    pub now: OnTheLine,
}

/// Whether this computer is in a call with somebody.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OnTheLine {
    #[default]
    Nobody,
    /// They call.
    Rings,
    /// They were called, and did not answer yet.
    IsCalled,
    Talks,
    /// And it is written down.
    IsTranscribed,
}

/// Without who it is and what was said: this ends up in messages.
impl std::fmt::Debug for PersonRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PersonRow").field("chat", &self.chat).field("unread", &self.unread).finish_non_exhaustive()
    }
}

/// Who a chat is with.
pub struct Person<'a> {
    pub name: &'a str,
    pub organization: &'a Organization,
    /// What the organization says of them, once it was asked.
    pub member: Option<&'a OrgMember>,
    /// None before the first message.
    pub chat: Option<&'a DirectChat>,
    /// Why the last thing that was chosen for the chat did not happen.
    pub problem: Option<&'a str>,
    /// Whether something can be written to them now, or later.
    pub writable: bool,
}

impl Known {
    fn new(chat: DirectChat, since: u64) -> Self {
        let (settings, told) = (chat.settings, chat.last.as_ref().map_or(0, |last| last.seq));
        Self { chat, since, settings, changing: Vec::new(), changes: 0, settled: 0, told, problem: None }
    }

    pub fn saved(chat: DirectChat) -> Self {
        Self::new(chat, 0)
    }

    fn last_seq(&self) -> i64 {
        self.chat.last.as_ref().map_or(0, |last| last.seq)
    }

    fn show_settings(&mut self) {
        self.chat.settings = self.changing.iter().fold(self.settings, |settings, (_, changes)| settings.with(changes));
    }

    /// Takes what the list says that was asked for as number `asked`. What was
    /// read, said or chosen here since is newer than that. True when the
    /// organization has to be told how far the chat was read.
    fn follow(&mut self, listed: DirectChat, asked: u64) -> bool {
        let before = std::mem::replace(&mut self.chat, listed);
        if asked > self.settled {
            self.settings = self.chat.settings;
        } else {
            (self.chat.stopped, self.chat.seats) = (before.stopped, before.seats);
        }
        self.show_settings();
        if before.last.as_ref().map_or(0, |last| last.seq) > self.last_seq() {
            self.chat.last = before.last;
            self.chat.last_activity_ms = self.chat.last_activity_ms.max(before.last_activity_ms);
        }
        let ahead = before.last_read_seq > self.chat.last_read_seq;
        if ahead {
            self.read_to(before.last_read_seq);
        }
        ahead
    }

    /// Takes what a page of the chat has beyond the list, which comes soon.
    fn hear(&mut self, messages: &[DirectMessage], me: &UserId) {
        for message in messages.iter().filter(|message| message.seq > self.last_seq()).collect::<Vec<_>>() {
            let theirs = message.from != *me || message.agent.is_some() || message.written_by.is_some();
            self.chat.unread += i64::from(theirs && message.seq > self.chat.last_read_seq);
            self.say(message);
        }
    }

    /// The last thing that was said.
    fn say(&mut self, message: &DirectMessage) {
        self.chat.last_activity_ms = message.ts_ms;
        self.chat.last = Some(DirectLast {
            seq: message.seq,
            from: message.from.clone(),
            agent: message.agent.clone(),
            written_by: message.written_by.clone(),
            preview: message.body.chars().take(PREVIEW).collect(),
            ts_ms: message.ts_ms,
        });
    }

    fn read_to(&mut self, seq: i64) {
        self.chat.last_read_seq = seq;
        if self.last_seq() <= seq {
            self.chat.unread = 0;
        }
    }

    /// What to tell the person about, once.
    fn news(&mut self, org: &clarp_core::org_client::OrgKey, me: &UserId, my_name: &str) -> Option<News> {
        let last = self.chat.last.as_ref().filter(|last| last.seq > self.told)?;
        self.told = last.seq;
        // The person did not write it, though it is in their name.
        let theirs = last.from != *me || last.agent.is_some() || last.written_by.is_some();
        let settings = &self.chat.settings;
        if !theirs || self.chat.unread == 0 || !settings.notify || settings.muted(now_ms()) {
            return None;
        }
        let name = if last.from == *me { my_name } else { &self.chat.peer.name };
        Some(News {
            chat: ChatKey::Teammate { org: org.clone(), user: self.chat.peer.user.clone() },
            title: last.agent.as_ref().or(last.written_by.as_ref()).map_or_else(|| name.to_owned(), |agent| agents_name(name, agent)),
            text: last.preview.clone(),
            seq: last.seq,
        })
    }
}

impl Organization {
    pub fn my_name(&self) -> &str {
        self.profile.as_ref().map_or("", |profile| &profile.member.name)
    }

    pub(super) fn name_of(&self, user: &UserId) -> &str {
        let listed = self.chats.get(user).map(|known| known.chat.peer.name.as_str());
        listed.filter(|name| !name.is_empty()).or_else(|| self.members.get(user).map(|member| member.name.as_str())).unwrap_or("")
    }

    /// Whether what is written to this person is taken, now or later.
    pub(super) fn takes_messages_to(&self, user: &UserId) -> bool {
        !matches!(self.link, Link::Outdated | Link::Removed) && !self.waits && self.refused.is_none()
            && self.chats.get(user).is_none_or(|known| known.chat.writable)
            && self.members.get(user).is_none_or(|member| member.active)
    }

    /// People have other names now, also beside what they wrote before.
    fn names_in_talk(&mut self, user: &UserId) {
        let (mine, theirs) = (self.my_name().to_owned(), self.name_of(user).to_owned());
        if let Some(open) = self.talks.get_mut(user) {
            for (who, name) in [(&self.me, mine), (user, theirs)] {
                if !name.is_empty() {
                    open.talk.rename(who, &name);
                }
            }
        }
    }
}

impl People {
    // ---- the list

    /// Every chat something was said in, the newest first, over all
    /// organizations.
    pub fn chats(&self) -> Vec<PersonRow> {
        let now = now_ms();
        let (mut rows, lines) = (Vec::new(), self.on_the_line());
        for org in &self.orgs {
            let new = org.outbox.people().filter(|user| !org.chats.contains_key(*user));
            for user in org.chats.keys().chain(new) {
                let chat = org.chats.get(user).map(|known| &known.chat);
                let last = chat.and_then(|chat| chat.last.as_ref());
                let waiting = org.outbox.to(user).last();
                if last.is_none() && waiting.is_none() && chat.is_none_or(|chat| chat.active_call.is_none()) {
                    continue;
                }
                let failed = org.outbox.to(user).any(|message| message.failure.is_some());
                let listed = chat.map_or(0, |chat| chat.last_activity_ms.max(last.map_or(0, |last| last.ts_ms)));
                rows.push(PersonRow {
                    now: lines.iter().find(|(chat, _)| *chat == org.chat_with(user)).map(|(_, now)| *now).unwrap_or_default(),
                    chat: org.chat_with(user),
                    name: org.name_of(user).to_owned(),
                    organization: org.name.clone(),
                    color: org.color,
                    preview: waiting.map_or_else(|| last.map(|last| last.preview.clone()).unwrap_or_default(), |message| {
                        message.text.chars().take(PREVIEW).collect()
                    }),
                    own: waiting.map_or_else(
                        || last.is_some_and(|last| last.from == org.me && last.agent.is_none() && last.written_by.is_none()),
                        |message| message.written_by.is_none(),
                    ),
                    agent: match (waiting, last) {
                        (Some(message), _) => message.written_by.as_ref().map(|agent| agents_name(org.my_name(), agent)),
                        (None, Some(last)) => {
                            let owner = if last.from == org.me { org.my_name() } else { org.name_of(user) };
                            last.agent.as_ref().or(last.written_by.as_ref()).map(|agent| agents_name(owner, agent))
                        }
                        (None, None) => None,
                    },
                    at_ms: waiting.map_or(listed, |message| message.at_ms.max(listed)),
                    unread: chat.map_or(0, |chat| chat.unread),
                    failed,
                    waiting: org.outbox.to(user).any(|message| message.failure.is_none()),
                    muted: chat.is_some_and(|chat| !chat.settings.notify || chat.settings.muted(now)),
                    active: chat.is_none_or(|chat| chat.peer.active),
                });
            }
        }
        rows.sort_by(|a, b| b.at_ms.cmp(&a.at_ms).then_with(|| a.name.cmp(&b.name)).then_with(|| a.chat.cmp(&b.chat)));
        rows
    }

    pub fn person(&self, chat: &ChatKey) -> Option<Person<'_>> {
        let (at, user) = self.find(chat)?;
        let org = &self.orgs[at];
        let known = org.chats.get(&user);
        Some(Person {
            name: org.name_of(&user),
            organization: org,
            member: org.members.get(&user),
            chat: known.map(|known| &known.chat),
            problem: known.and_then(|known| known.problem.as_deref()),
            writable: org.takes_messages_to(&user),
        })
    }

    pub(super) fn read_list(&mut self, at: usize) {
        let org = &mut self.orgs[at];
        if org.client.is_none() || !org.abilities.direct_messages || !org.list.begin() {
            return;
        }
        org.lists += 1;
        let number = org.lists;
        self.ask(at, |client| async move { client.direct_chats().await }, move |people, at, answer| {
            let org = &mut people.orgs[at];
            let again = org.list.end();
            match answer {
                Ok(chats) => people.take_list(at, number, chats),
                Err(OrgFailure::SignedOut) => return,
                // The next connection asks for it.
                Err(failure) if failure.passes() => {
                    if org.listening {
                        people.after(at, AGAIN, Self::read_list);
                    }
                    return;
                }
                Err(failure) if failure.is("device_not_approved") => {}
                Err(failure) => {
                    org.refused = Some(failure.sentence());
                    people.tell(PeopleChange::Account);
                }
            }
            if again {
                people.read_list(at);
            }
        });
    }

    fn take_list(&mut self, at: usize, number: u64, listed: Vec<DirectChat>) {
        let org = &mut self.orgs[at];
        let first = !std::mem::replace(&mut org.listed, true);
        let (waited, refused) = (std::mem::take(&mut org.waits), org.refused.take());
        let rooms: Vec<RoomId> = listed.iter().map(|chat| chat.room.clone()).collect();
        let gone = |known: &Known| known.since < number && !rooms.contains(&known.chat.room);
        let gone: Vec<UserId> = org.chats.values().filter(|known| gone(known)).map(|known| known.chat.peer.user.clone()).collect();
        // What was asked for after something was said in a room knows it.
        let decided: Vec<RoomId> = org.unknown_rooms.extract_if(|_, asked| *asked < number).map(|(room, _)| room).collect();
        org.other_rooms.extend(decided.into_iter().filter(|room| !rooms.contains(room)));
        for user in gone {
            self.forget_chat(at, &user);
        }
        for chat in listed {
            let (org, user) = (&mut self.orgs[at], chat.peer.user.clone());
            let my_name = org.my_name().to_owned();
            let told_before = org.chats.contains_key(&user);
            let known = org.chats.entry(user.clone()).or_insert_with(|| Known::new(chat.clone(), 0));
            let mark = known.follow(chat, number);
            if first {
                known.told = known.last_seq();
            } else if !told_before {
                known.told = 0;
            }
            let news = known.news(&org.key, &org.me, &my_name);
            let last = known.last_seq();
            org.names_in_talk(&user);
            let behind = org.talks.get(&user).is_some_and(|open| !open.read || open.talk.last_seq() < last);
            if mark {
                self.mark_read(at, &user);
            }
            if behind {
                self.read_on(at, &user);
            }
            if let Some(news) = news {
                self.tell(PeopleChange::Arrived(news));
            }
        }
        for user in self.orgs[at].talks.keys().cloned().collect::<Vec<_>>() {
            // It may only be known now that nothing was ever said here.
            if !self.orgs[at].chats.contains_key(&user) {
                self.read_on(at, &user);
            }
            self.tell(PeopleChange::Person(self.orgs[at].chat_with(&user)));
        }
        if waited || refused.is_some() {
            self.tell(PeopleChange::Account);
            self.send_at_once(at);
        }
        self.orgs[at].unsaved.list = true;
        self.tell(PeopleChange::Chats);
        self.calls_listed(at);
    }

    /// A chat this person began, or that is told of before the list has it.
    pub(super) fn chat_began(&mut self, at: usize, chat: DirectChat) {
        let org = &mut self.orgs[at];
        let (user, since) = (chat.peer.user.clone(), org.lists);
        org.unknown_rooms.remove(&chat.room);
        org.chats.entry(user.clone()).or_insert_with(|| Known::new(chat, since));
        org.unsaved.list = true;
        org.names_in_talk(&user);
        self.tell(PeopleChange::Chats);
        self.tell(PeopleChange::Person(self.orgs[at].chat_with(&user)));
        self.read_on(at, &user);
    }

    /// The chat is closed to this person. Nothing of it stays on the computer.
    pub(super) fn forget_chat(&mut self, at: usize, user: &UserId) {
        let org = &mut self.orgs[at];
        org.chats.remove(user);
        let chat = org.chat_with(user);
        let waiting = org.outbox.forget(user).into_iter().flat_map(|message| message.files).map(|file| file.path);
        let files: Vec<_> = waiting.chain(org.attachments.take(user).into_iter().map(|file| file.path)).collect();
        org.unsaved.outbox = true;
        org.unsaved.attachments = true;
        org.unsaved.list = true;
        org.unsaved.talks.remove(user);
        self.disk.remove(org.place.talk(user));
        self.remove_files(files);
        let org = &mut self.orgs[at];
        if let Some(open) = org.talks.get_mut(user) {
            *open = Open::new(org.me.clone());
            open.restored = true;
            self.tell(PeopleChange::Conversation(chat.clone()));
            self.tell(PeopleChange::Attached(chat.clone()));
        }
        self.tell(PeopleChange::Person(chat));
        self.tell(PeopleChange::Chats);
    }

    pub(super) fn said_in(&mut self, at: usize, notice: &OrgRoomNotice) {
        let org = &mut self.orgs[at];
        let Some(room) = RoomId::new(&notice.room_id).filter(|room| !org.other_rooms.contains(room)) else { return };
        let message = notice.notice == "message";
        let with = org.chats.values().find(|known| known.chat.room == room).map(|known| known.chat.peer.user.clone());
        match with {
            Some(user) if message => self.read_on(at, &user),
            Some(_) => {}
            // A chat begins with its first message, and the list says whether
            // this is one.
            None if message => {
                org.unknown_rooms.insert(room, org.lists);
            }
            None => return,
        }
        self.read_list(at);
    }

    // ---- who somebody is

    pub(super) fn read_member(&mut self, at: usize, user: &UserId) {
        let org = &mut self.orgs[at];
        if !org.abilities.profiles || org.link != Link::Connected || org.client.is_none() {
            return;
        }
        if !org.asked_for.entry(user.clone()).or_default().begin() {
            return;
        }
        let (asked, user) = (user.clone(), user.clone());
        self.ask(at, |client| async move { client.member_of(&asked).await }, move |people, at, answer| {
            let org = &mut people.orgs[at];
            let again = org.asked_for.remove(&user).is_some_and(|mut asked| asked.end());
            match answer {
                Ok(member) => {
                    org.members.insert(user.clone(), member);
                }
                Err(failure) if failure.is("member_not_found") => {
                    org.members.entry(user.clone()).or_insert_with(|| OrgMember::nobody(user.clone())).active = false;
                }
                Err(_) => {}
            }
            org.unsaved.list = true;
            org.names_in_talk(&user);
            let chat = org.chat_with(&user);
            people.tell(PeopleChange::Person(chat.clone()));
            people.tell(PeopleChange::Conversation(chat));
            if again {
                people.read_member(at, &user);
            }
        });
    }

    pub(super) fn member_changed(&mut self, at: usize, change: &OrgMemberChange) {
        let org = &self.orgs[at];
        let known = org.members.contains_key(&change.user) || org.talks.contains_key(&change.user);
        let listed = org.chats.contains_key(&change.user);
        if change.user == org.me {
            self.read_profile(at);
        } else if known {
            self.read_member(at, &change.user);
        }
        // It has their name and picture, and whether they are still there.
        if listed {
            self.read_list(at);
        }
    }

    // ---- what is said

    pub fn conversation(&self, chat: &ChatKey) -> Option<&Conversation> {
        self.talk(chat).map(Talk::conversation)
    }

    /// The chat as it was said: who wrote which row, and what came with it.
    pub fn talk(&self, chat: &ChatKey) -> Option<&Talk> {
        let (at, user) = self.find(chat)?;
        self.orgs[at].talks.get(&user).map(|open| &open.talk)
    }

    /// Shows a chat: what was saved of it at once, and then what is new.
    /// Looking at somebody begins no chat with them.
    pub fn open(&mut self, chat: &ChatKey) {
        let Some((at, user)) = self.find(chat) else { return };
        let org = &mut self.orgs[at];
        if org.talks.contains_key(&user) {
            self.read_on(at, &user);
        } else {
            org.talks.insert(user.clone(), Open::new(org.me.clone()));
            let (path, back, with) = (org.place.talk(&user), self.back(at), user.clone());
            self.disk.run(move || {
                let saved = std::fs::read(path).ok().and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
                back.send(move |people, at| people.take_talk(at, &with, saved.as_ref()));
            });
        }
        self.read_member(at, &user);
    }

    fn take_talk(&mut self, at: usize, user: &UserId, saved: Option<&Value>) {
        let org = &mut self.orgs[at];
        let Some(open) = org.talks.get_mut(user).filter(|open| !open.restored) else { return };
        if let Some(talk) = saved.and_then(|saved| Talk::restore(org.me.clone(), saved)) {
            open.talk = talk;
            open.shelf = saved.and_then(Value::as_object).map(Shelf::restore).unwrap_or_default();
            open.calls.restore(saved.map_or(&Value::Null, |saved| &saved["calls"]));
        }
        open.restored = true;
        for message in org.outbox.to(user) {
            open.talk.write(message);
        }
        org.names_in_talk(user);
        self.tell(PeopleChange::Conversation(self.orgs[at].chat_with(user)));
        self.read_on(at, user);
        self.read_calls(at, user);
    }

    /// Brings a chat that is shown up to date, when there is somebody to ask.
    pub(super) fn read_on(&mut self, at: usize, user: &UserId) {
        let org = &mut self.orgs[at];
        let (answers, begun) = (org.answers(), org.chats.contains_key(user));
        let Some(open) = org.talks.get_mut(user).filter(|open| open.restored) else { return };
        if answers && begun {
            open.newer = true;
            return self.read_next(at, user);
        }
        // The list says whether there is a chat at all.
        let soon = org.link == Link::Connecting || answers && !org.listed;
        let rows = open.talk.conversation_mut();
        rows.set_loading(soon && rows.is_empty());
        if !soon && !answers && begun && rows.is_empty() {
            let reason = if org.link == Link::SignedOut { OrgFailure::SignedOut } else { OrgFailure::Unreachable };
            rows.fail_read(LoadKind::Replace, &reason.sentence());
        }
        self.talk_changed(at, user, false);
    }

    /// The page above what is shown.
    pub fn load_older(&mut self, chat: &ChatKey) {
        let Some((at, user)) = self.find(chat) else { return };
        if let Some(open) = self.orgs[at].talks.get_mut(&user) {
            open.older = true;
            self.read_next(at, &user);
        }
    }

    pub(super) fn read_back(&mut self, at: usize, user: &UserId, seq: i64) {
        if let Some(open) = self.orgs[at].talks.get_mut(user).filter(|open| !open.talk.reaches(seq)) {
            open.back_to = Some(seq);
            open.older = true;
            self.read_next(at, user);
        }
    }

    /// Whether the chat is being read back to a message.
    pub fn reaching(&self, chat: &ChatKey) -> bool {
        let open = self.find(chat).and_then(|(at, user)| self.orgs[at].talks.get(&user));
        open.is_some_and(|open| open.back_to.is_some())
    }

    /// One page at a time: each says where the next one begins.
    fn read_next(&mut self, at: usize, user: &UserId) {
        let org = &mut self.orgs[at];
        let answers = org.answers();
        let Some(room) = org.chats.get(user).map(|known| known.chat.room.clone()).filter(|_| answers) else { return };
        let Some(open) = org.talks.get_mut(user).filter(|open| !open.asking) else { return };
        let from = if std::mem::take(&mut open.newer) {
            open.talk.next()
        } else if std::mem::take(&mut open.older) && let Some(from) = open.talk.older() {
            from
        } else {
            // What was looked for is not above what is here.
            open.back_to.take_if(|_| open.read);
            return;
        };
        let limit = if open.back_to.is_some() { FAR } else { PAGE };
        open.asking = true;
        let rows = open.talk.conversation_mut();
        if rows.is_empty() || matches!(from, DirectFrom::Before(_)) {
            rows.set_loading(true);
        }
        let (asked, user) = (room.clone(), user.clone());
        self.talk_changed(at, &user, false);
        self.ask(at, |client| async move { client.direct_history(&asked, from, limit).await }, move |people, at, answer| {
            people.take_page(at, &user, &room, from, answer);
        });
    }

    fn take_page(&mut self, at: usize, user: &UserId, room: &RoomId, from: DirectFrom, answer: Result<DirectPage, OrgFailure>) {
        let org = &mut self.orgs[at];
        // The chat was closed, and another one may have begun.
        let Some(known) = org.chats.get_mut(user).filter(|known| known.chat.room == *room) else { return };
        let Some(open) = org.talks.get_mut(user) else { return };
        open.asking = false;
        let arrived = answer.is_ok();
        match answer {
            Ok(page) => {
                known.hear(&page.messages, &org.me);
                open.newer |= open.talk.take(from, page);
                open.read = true;
                open.back_to.take_if(|seq| open.talk.reaches(*seq));
                open.older |= open.back_to.is_some();
            }
            Err(failure) if failure.closes_chat() => return self.forget_chat(at, user),
            Err(failure) => {
                let kind = match from {
                    DirectFrom::Newest => LoadKind::Replace,
                    DirectFrom::Before(_) => LoadKind::Older,
                    DirectFrom::After(_) => LoadKind::Delta,
                };
                open.back_to = None;
                let rows = open.talk.conversation_mut();
                rows.set_loading(false);
                // What is new is asked for again by itself.
                if kind == LoadKind::Older || rows.is_empty() {
                    rows.fail_read(kind, &failure.sentence());
                }
                if kind != LoadKind::Older && failure.passes() && org.listening {
                    let user = user.clone();
                    self.after(at, AGAIN, move |people, at| people.read_on(at, &user));
                }
            }
        }
        self.talk_changed(at, user, arrived);
        if arrived {
            self.tell(PeopleChange::Chats);
            self.read_named(at, user, true);
            self.calls_follow_messages(at, user);
        }
        self.read_next(at, user);
    }

    pub(super) fn talk_changed(&mut self, at: usize, user: &UserId, save: bool) {
        let org = &mut self.orgs[at];
        let Some(open) = org.talks.get_mut(user) else { return };
        // The window compares rows; it does not follow single steps.
        open.talk.take_ops();
        if save {
            org.unsaved.talks.insert(user.clone());
        }
        self.tell(PeopleChange::Conversation(self.orgs[at].chat_with(user)));
    }

    // ---- what was read

    /// The person has seen the chat to its end, as far as it is here.
    pub fn seen(&mut self, chat: &ChatKey) {
        let Some((at, user)) = self.find(chat) else { return };
        let org = &mut self.orgs[at];
        let (Some(open), Some(known)) = (org.talks.get(&user), org.chats.get_mut(&user)) else { return };
        let seq = open.talk.last_seq();
        if seq > known.chat.last_read_seq {
            known.read_to(seq);
            org.unsaved.list = true;
            self.tell(PeopleChange::Chats);
            self.mark_read(at, &user);
        }
    }

    /// The person says that they know what was said, without opening the chat.
    pub fn read_all(&mut self, chat: &ChatKey) {
        let Some((at, user)) = self.find(chat) else { return };
        let org = &mut self.orgs[at];
        let Some(known) = org.chats.get_mut(&user) else { return };
        let seq = known.last_seq();
        if seq > known.chat.last_read_seq {
            known.read_to(seq);
            org.unsaved.list = true;
            self.tell(PeopleChange::Chats);
            self.mark_read(at, &user);
        }
    }

    /// One that does not arrive is sent again after the next list.
    fn mark_read(&mut self, at: usize, user: &UserId) {
        let org = &self.orgs[at];
        let Some(known) = org.chats.get(user).filter(|_| org.answers()) else { return };
        let (room, seq, user) = (known.chat.room.clone(), known.chat.last_read_seq, user.clone());
        self.ask(at, |client| async move { client.mark_read(&room, seq).await }, move |people, at, answer| {
            let org = &mut people.orgs[at];
            let Some(known) = org.chats.get_mut(&user) else { return };
            if let Ok((read, unread)) = answer && read >= known.chat.last_read_seq {
                known.chat.last_read_seq = read;
                known.chat.unread = unread;
                org.unsaved.list = true;
                people.tell(PeopleChange::Chats);
            }
        });
    }

    /// A message of this person's arrived. Who answers has read what is
    /// there, and who has an agent write has read neither that nor this.
    pub(super) fn arrived(&mut self, at: usize, user: &UserId, client_id: &str, message: DirectMessage) {
        let org = &mut self.orgs[at];
        let own = message.written_by.is_none();
        if let Some(known) = org.chats.get_mut(user) {
            known.hear(std::slice::from_ref(&message), &org.me);
            if own {
                known.told = known.told.max(message.seq);
                if message.seq > known.chat.last_read_seq {
                    known.read_to(message.seq);
                }
            }
        }
        org.unsaved.list = true;
        if let Some(open) = org.talks.get_mut(user).filter(|open| open.restored) {
            open.talk.sent(client_id, message);
            self.talk_changed(at, user, true);
        }
        if own {
            self.mark_read(at, user);
        }
        self.tell(PeopleChange::Chats);
    }

    // ---- what is chosen for a chat

    /// Holds at once, and goes back when the organization does not take it.
    pub fn change(&mut self, chat: &ChatKey, changes: Vec<DirectSetting>) {
        let Some((at, user)) = self.find(chat) else { return };
        let Some(known) = self.orgs[at].chats.get_mut(&user) else { return };
        known.changes += 1;
        known.changing.push((known.changes, changes.clone()));
        known.problem = None;
        known.show_settings();
        let (room, number) = (known.chat.room.clone(), known.changes);
        self.chat_changed(at, &user);
        self.ask_about(at, &user, |client| async move { client.change_direct(&room, &changes).await }, move |known, answer| {
            known.changing.retain(|(change, _)| *change != number);
            let answer = answer.map(|settings| known.settings = settings);
            known.show_settings();
            answer
        });
    }

    /// Stops the agents in a chat, or lets them go on. Nobody stops a person.
    pub fn stop(&mut self, chat: &ChatKey, stop: bool) {
        self.with_room(chat, |people, at, user, room| {
            people.ask_about(at, user, |client| async move { client.stop_direct(&room, stop).await }, move |known, answer| {
                answer.map(|()| known.chat.stopped = stop)
            });
        });
    }

    /// Answers one's own agent, which asks to join.
    pub fn answer_agent(&mut self, chat: &ChatKey, seat: String, yes: Option<SeatHistory>) {
        self.with_room(chat, |people, at, user, room| {
            people.ask_about(at, user, |client| async move { client.answer_seat(&room, &seat, yes).await }, seated);
        });
    }

    pub fn remove_agent(&mut self, chat: &ChatKey, seat: String) {
        self.with_room(chat, |people, at, user, room| {
            people.ask_about(at, user, |client| async move { client.remove_seat(&room, &seat).await }, seated);
        });
    }

    pub(super) fn with_room(&mut self, chat: &ChatKey, run: impl FnOnce(&mut Self, usize, &UserId, RoomId)) {
        let Some((at, user)) = self.find(chat) else { return };
        let Some(known) = self.orgs[at].chats.get_mut(&user) else { return };
        known.problem = None;
        let room = known.chat.room.clone();
        run(self, at, &user, room);
    }

    /// Asks for something about one chat. A refusal is said where it was
    /// asked for, and not by the list.
    pub(super) fn ask_about<T: Send + 'static, F: Future<Output = Result<T, OrgFailure>> + Send + 'static>(
        &mut self,
        at: usize,
        user: &UserId,
        request: impl FnOnce(clarp_net::org::OrgHttpClient) -> F,
        take: impl FnOnce(&mut Known, Result<T, OrgFailure>) -> Result<(), OrgFailure> + Send + 'static,
    ) {
        let with = user.clone();
        let then = move |people: &mut Self, at: usize, answer: Result<T, OrgFailure>| {
            let org = &mut people.orgs[at];
            let Some(known) = org.chats.get_mut(&with) else { return };
            match take(known, answer) {
                Ok(()) => known.settled = org.lists,
                Err(failure) => known.problem = Some(failure.sentence()),
            }
            people.chat_changed(at, &with);
        };
        if self.orgs[at].client.is_some() {
            self.ask(at, request, then);
        } else {
            then(self, at, Err(OrgFailure::SignedOut));
        }
    }

    fn chat_changed(&mut self, at: usize, user: &UserId) {
        self.orgs[at].unsaved.list = true;
        self.tell(PeopleChange::Person(self.orgs[at].chat_with(user)));
        self.tell(PeopleChange::Chats);
    }
}

pub(super) fn seated(known: &mut Known, answer: Result<AgentSeat, OrgFailure>) -> Result<(), OrgFailure> {
    let seat = answer?;
    match known.chat.seats.iter_mut().find(|known| known.id == seat.id) {
        Some(known) => *known = seat,
        None => known.chat.seats.push(seat),
    }
    Ok(())
}

impl Open {
    fn new(me: UserId) -> Self {
        let mut talk = Talk::new(me);
        talk.conversation_mut().set_loading(true);
        Self {
            talk, restored: false, read: false, asking: false, newer: false, older: false, back_to: None, shelf: Shelf::default(),
            calls: Lines::default(),
        }
    }

    /// As it is written down: what was said, and what came with it.
    pub fn saved(&self) -> Value {
        let mut saved = self.talk.saved();
        saved["artifacts"] = self.shelf.saved();
        saved["calls"] = self.calls.saved();
        saved
    }
}
