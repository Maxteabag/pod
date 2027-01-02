//! The calls of a chat, as they stand among what was said in it.

use clarp_core::chat_key::{ChatKey, UserId};
use clarp_core::org_client::{Call, CallId, CallPage, OrgFailure, OrgKey, RoomId};
use serde_json::Value;

use super::super::reading::Once;
use super::super::{People, PeopleChange};

/// How many calls are asked for at a time.
const PAGE: usize = 50;

/// What is known of a chat's calls.
#[derive(Default)]
pub(in crate::people) struct Lines {
    /// The oldest first.
    calls: Vec<Call>,
    /// What the calls before those are asked for with.
    older: Option<i64>,
    /// The newest page was read.
    read: bool,
    asking: Once,
}

/// So many calls of a chat are kept for when the organization is away.
const KEPT: usize = 200;

impl Lines {
    pub(in crate::people) fn saved(&self) -> Value {
        let skip = self.calls.len().saturating_sub(KEPT);
        Value::Array(self.calls.iter().skip(skip).filter_map(Call::saved).collect())
    }

    /// What was kept. The organization may know more of it, and may have said
    /// so already.
    pub(in crate::people) fn restore(&mut self, saved: &Value) {
        self.take(saved.as_array().into_iter().flatten().filter_map(Call::restore).collect());
    }

    /// The newest ones were read since the app began.
    pub(super) fn is_read(&self) -> bool {
        self.read
    }

    /// True when something is new.
    fn take(&mut self, calls: Vec<Call>) -> bool {
        let mut new = false;
        for call in calls {
            match self.calls.iter_mut().find(|known| known.id == call.id) {
                Some(known) if known.revision >= call.revision => {}
                Some(known) => (*known, new) = (call, true),
                None => {
                    self.calls.push(call);
                    new = true;
                }
            }
        }
        self.calls.sort_by_key(|call| call.created_ms);
        new
    }
}

impl People {
    /// The calls of a chat that is open, the oldest first. They reach as far
    /// back as its messages do.
    pub fn calls_in(&self, chat: &ChatKey) -> &[Call] {
        let found = self.find(chat).and_then(|(at, user)| self.orgs[at].talks.get(&user));
        found.map_or(&[], |open| &open.calls.calls)
    }

    /// Something about the calls in this room changed.
    pub(in crate::people) fn calls_changed_in(&mut self, at: usize, room: &RoomId) {
        let with = self.orgs[at].chats.values().find(|known| known.chat.room == *room).map(|known| known.chat.peer.user.clone());
        if let Some(user) = with {
            self.read_calls(at, &user);
        }
    }

    /// The newest calls of a chat that is open.
    pub(in crate::people) fn read_calls(&mut self, at: usize, user: &UserId) {
        let org = &mut self.orgs[at];
        if !org.answers() || !org.abilities.calls {
            return;
        }
        let Some(room) = org.chats.get(user).map(|known| known.chat.room.clone()) else { return };
        if org.talks.get_mut(user).is_some_and(|open| open.calls.asking.begin()) {
            self.ask_for_calls(at, user.clone(), room, None);
        }
    }

    fn ask_for_calls(&mut self, at: usize, user: UserId, room: RoomId, before: Option<i64>) {
        let asked = room.clone();
        self.ask(at, move |client| async move { client.calls(&asked, before, PAGE).await }, move |people, at, answer| {
            people.take_calls(at, &user, room, before, answer);
        });
    }

    fn take_calls(&mut self, at: usize, user: &UserId, room: RoomId, before: Option<i64>, answer: Result<CallPage, OrgFailure>) {
        let org = &mut self.orgs[at];
        let chat = org.chat_with(user);
        let Some(open) = org.talks.get_mut(user) else { return };
        let again = open.calls.asking.end();
        if let Ok(page) = answer {
            if before.is_some() || !open.calls.read {
                open.calls.older = page.next;
            }
            open.calls.read = true;
            if open.calls.take(page.calls) {
                org.unsaved.talks.insert(user.clone());
                self.tell(PeopleChange::Conversation(chat));
            }
        }
        if again {
            return self.read_calls(at, user);
        }
        self.calls_reach_back(at, user, room);
    }

    /// Messages from before the oldest call that is known may have calls
    /// among them.
    pub(in crate::people) fn calls_follow_messages(&mut self, at: usize, user: &UserId) {
        if let Some(room) = self.orgs[at].chats.get(user).map(|known| known.chat.room.clone()) {
            self.calls_reach_back(at, user, room);
        }
    }

    fn calls_reach_back(&mut self, at: usize, user: &UserId, room: RoomId) {
        let Some(open) = self.orgs[at].talks.get_mut(user) else { return };
        let first = open.talk.messages().next().map(|message| message.ts_ms);
        let (Some(older), Some(first)) = (open.calls.older, first) else { return };
        if older > first && open.calls.asking.begin() {
            self.ask_for_calls(at, user.clone(), room, Some(older));
        }
    }

    /// The call that was written down as this artifact, and the chat it was
    /// in. None unless that chat was opened.
    pub fn call_of_transcript(&self, org: &OrgKey, artifact: &str) -> Option<(ChatKey, CallId)> {
        let org = self.organization(org)?;
        org.talks.iter().find_map(|(user, open)| {
            let call = open.calls.calls.iter().find(|call| call.transcript.artifact.as_deref() == Some(artifact))?;
            Some((org.chat_with(user), call.id.clone()))
        })
    }

    /// For both people, and for good. While there is no text of the call yet,
    /// it is what was recorded that goes, and no text comes of it.
    pub fn delete_transcript(&mut self, chat: &ChatKey, call: &CallId) {
        let Some((at, user)) = self.find(chat) else { return };
        let (asked, kept, of) = (call.clone(), call.clone(), chat.clone());
        let begun = self.ask(at, move |client| async move { client.delete_transcript(&asked).await }, move |people, at, answer| match answer {
            Ok(call) => {
                let chat = people.orgs[at].chat_with(&user);
                if people.orgs[at].talks.get_mut(&user).is_some_and(|open| open.calls.take(vec![call])) {
                    people.tell(PeopleChange::Conversation(chat));
                }
            }
            Err(failure) => {
                people.calls.deleting.remove(&kept);
                people.tell(PeopleChange::Conversation(of));
                people.tell(PeopleChange::NotDone(failure.sentence()));
            }
        });
        if begun {
            self.calls.deleting.insert(call.clone());
            self.tell(PeopleChange::Conversation(chat.clone()));
        }
    }

    /// Whether it is the person here who deletes the transcript of this call.
    /// They need not be told why it is gone.
    pub fn deletes_transcript(&self, call: &CallId) -> bool {
        self.calls.deleting.contains(call)
    }
}
