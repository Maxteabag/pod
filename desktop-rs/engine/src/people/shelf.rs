//! What came with the messages of a chat. A message only has the ID of an
//! artifact; what it is and what it is called is read beside it, and saved
//! with the chat.

use std::collections::{HashMap, HashSet};

use clarp_core::chat_key::{ChatKey, UserId};
use clarp_core::json::{Object, array};
use clarp_core::org_client::{
    OrgArtifactChange, OrgArtifactSummary, OrgFailure, RoomId, artifact_to_json, parse_artifact_summary,
};
use clarp_core::people::Place;
use serde_json::Value;

use super::{People, PeopleChange, Reading, disk};

#[derive(Default)]
pub(super) struct Shelf {
    known: HashMap<String, OrgArtifactSummary>,
    /// Those this person cannot read any more.
    gone: HashSet<String>,
    /// Those of them that were refused in this connection. Nothing was missed
    /// since, so there is no need to ask again.
    refused: HashSet<String>,
    /// All of it was asked for since the app began.
    asked: bool,
    asking: Reading,
}

impl Shelf {
    pub fn restore(saved: &Object) -> Self {
        let rows = array(saved, "artifacts");
        let known = rows.iter().filter_map(Value::as_object).map(parse_artifact_summary);
        Self { known: known.map(|artifact| (artifact.artifact_id.clone(), artifact)).collect(), ..Self::default() }
    }

    pub fn saved(&self) -> Value {
        let mut rows: Vec<_> = self.known.values().collect();
        rows.sort_by(|a, b| a.artifact_id.cmp(&b.artifact_id));
        rows.into_iter().map(artifact_to_json).collect()
    }

    /// What was saved of a chat, but without this one. None where it did not
    /// come with that chat.
    fn without(saved: &str, id: &str) -> Option<String> {
        // Most chats do not name it, and need not be taken apart for that.
        let mut saved: Value = serde_json::from_str(Some(saved).filter(|saved| saved.contains(id))?).ok()?;
        let rows = saved.get_mut("artifacts")?.as_array_mut()?;
        let before = rows.len();
        rows.retain(|row| row.as_object().is_none_or(|row| parse_artifact_summary(row).artifact_id != id));
        (rows.len() < before).then(|| saved.to_string())
    }

    /// Leaves out what ended while the file was read.
    pub fn leave_out(&mut self, closed: &HashSet<String>) {
        for id in closed.iter().filter(|id| self.known.contains_key(*id)).cloned().collect::<Vec<_>>() {
            self.refuse(&id);
        }
    }

    pub fn known(&self, id: &str) -> Option<&OrgArtifactSummary> {
        self.known.get(id)
    }

    /// Whether it was not asked for yet.
    fn is_new(&self, id: &str) -> bool {
        !self.known.contains_key(id) && !self.gone.contains(id)
    }

    fn put(&mut self, artifact: OrgArtifactSummary) {
        let id = artifact.artifact_id.clone();
        self.gone.remove(&id);
        self.refused.remove(&id);
        self.known.insert(id, artifact);
    }

    fn refuse(&mut self, id: &str) {
        self.known.remove(id);
        self.gone.insert(id.to_owned());
        self.refused.insert(id.to_owned());
    }
}

impl People {
    /// What is known of an artifact of this chat.
    pub fn artifact(&self, chat: &ChatKey, id: &str) -> Option<&OrgArtifactSummary> {
        let (at, user) = self.find(chat)?;
        self.orgs[at].talks.get(&user)?.shelf.known.get(id)
    }

    /// Whether this person cannot read it any more.
    pub fn artifact_gone(&self, chat: &ChatKey, id: &str) -> bool {
        self.find(chat).and_then(|(at, user)| self.orgs[at].talks.get(&user)).is_some_and(|open| open.shelf.gone.contains(id))
    }

    /// Everything that was shared in this chat, as a computer lists what an
    /// agent made: the one that changed last comes first.
    pub fn shared(&self, chat: &ChatKey) -> impl Iterator<Item = &OrgArtifactSummary> {
        let open = self.find(chat).and_then(|(at, user)| self.orgs[at].talks.get(&user));
        let mut all: Vec<_> = open.map(|open| open.shelf.known.values().collect()).unwrap_or_default();
        all.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then_with(|| b.artifact_id.cmp(&a.artifact_id)));
        all.into_iter()
    }

    /// Reads what was shared in a chat again, for a page that shows it.
    pub fn look_at_shared(&mut self, chat: &ChatKey) {
        if let Some((at, user)) = self.find(chat) {
            self.read_shelf(at, &user);
        }
    }

    /// Whether that is on its way.
    pub fn looks_at_shared(&self, chat: &ChatKey) -> bool {
        self.find(chat).and_then(|(at, user)| self.orgs[at].talks.get(&user)).is_some_and(|open| open.shelf.asking.is_running())
    }

    /// Reads what the messages of a chat name, if they name anything. All of
    /// it when something may have been missed.
    pub(super) fn read_named(&mut self, at: usize, user: &UserId, only_new: bool) {
        let Some(open) = self.orgs[at].talks.get_mut(user) else { return };
        // What was saved may have ended while the app was closed.
        let only_new = only_new && open.shelf.asked;
        if !only_new {
            open.shelf.refused.clear();
        }
        let named = |new: bool| open.talk.artifacts().any(|(_, id)| !new || open.shelf.is_new(id));
        if named(only_new) {
            self.read_shelf(at, user);
        }
    }

    pub(super) fn artifact_changed(&mut self, at: usize, change: &OrgArtifactChange) {
        self.read_again(at, &change.artifact_id, change.source_room_id.as_deref().and_then(RoomId::new));
    }

    /// Whoever shows an artifact reads it again, and so does the chat in
    /// `room`, where it was made.
    pub(super) fn read_again(&mut self, at: usize, id: &str, room: Option<RoomId>) {
        let org = &self.orgs[at];
        let made_here = |user: &UserId| room.is_some() && org.chats.get(user).map(|known| &known.chat.room) == room.as_ref();
        let concerned = org.talks.iter().filter(|(user, open)| open.shelf.known.contains_key(id) || made_here(user));
        for user in concerned.map(|(user, _)| user.clone()).collect::<Vec<_>>() {
            self.read_shelf(at, &user);
        }
        self.named_changed(at, id);
        self.read_opened(at, id);
    }

    /// This person may not read it any more: every chat it came with says so.
    /// A list that is on its way may still have it, so another one is asked
    /// for instead.
    pub(super) fn off_the_shelves(&mut self, at: usize, id: &str) {
        let (mut concerned, mut late) = (Vec::new(), Vec::new());
        for (user, open) in &mut self.orgs[at].talks {
            if open.shelf.known.contains_key(id) {
                open.shelf.refuse(id);
                concerned.push(user.clone());
            }
            if open.shelf.asking.drop_answer() {
                late.push(user.clone());
            }
        }
        for user in concerned {
            self.shelf_changed(at, &user);
        }
        for user in late {
            self.read_shelf(at, &user);
        }
    }

    /// Chats that were saved name it too, also those that nobody has open. A
    /// file that cannot be written again without it goes as a whole: the
    /// organization has what was said.
    pub(super) fn off_the_disk(&self, at: usize, id: &str) {
        let (folder, id) = (self.orgs[at].place.folder().to_owned(), id.to_owned());
        self.disk.run(move || {
            for path in disk::all(&folder, Place::TALKS) {
                let rest = std::fs::read_to_string(&path).ok().and_then(|saved| Shelf::without(&saved, &id));
                if rest.is_some_and(|rest| disk::write(&path, rest.as_bytes(), false).is_err()) {
                    disk::remove(&path);
                }
            }
        });
    }

    /// This person may read it once more, or do more with it.
    pub(super) fn on_the_shelves_again(&mut self, at: usize, id: &str) {
        let mut concerned = Vec::new();
        for (user, open) in &mut self.orgs[at].talks {
            if open.shelf.refused.remove(id) || open.shelf.known.contains_key(id) || open.shelf.gone.contains(id) {
                concerned.push(user.clone());
            }
        }
        for user in concerned {
            self.read_shelf(at, &user);
        }
    }

    fn read_shelf(&mut self, at: usize, user: &UserId) {
        let org = &mut self.orgs[at];
        let answers = org.answers();
        let Some(room) = org.chats.get(user).map(|known| known.chat.room.clone()).filter(|_| answers) else { return };
        let Some(open) = org.talks.get_mut(user) else { return };
        let Some(turn) = open.shelf.asking.begin() else { return };
        open.shelf.asked = true;
        let user = user.clone();
        self.ask(at, |client| async move { client.direct_artifacts(&room, "").await }, move |people, at, answer| {
            let open = people.orgs[at].talks.get_mut(&user);
            let Some(open) = open.filter(|open| open.shelf.asking.waits_for(turn)) else { return };
            match answer {
                Ok(list) => {
                    let before = std::mem::take(&mut open.shelf.known);
                    for artifact in list {
                        open.shelf.put(artifact);
                    }
                    // The rest came from elsewhere, and is asked for one by one.
                    let named: Vec<String> = open.talk.artifacts().map(|(_, id)| id.to_owned()).collect();
                    let asked_for = |id: &String| !open.shelf.known.contains_key(id) && !open.shelf.refused.contains(id);
                    let elsewhere: Vec<_> = named.into_iter().filter(asked_for).collect();
                    for (id, artifact) in before {
                        if elsewhere.contains(&id) {
                            open.shelf.known.insert(id, artifact);
                        }
                    }
                    let org = &mut people.orgs[at];
                    if let Some(open) = org.talks.get(&user) {
                        org.closed.retain(|id| !open.shelf.known.contains_key(id));
                    }
                    people.shelf_changed(at, &user);
                    people.read_elsewhere(at, user, turn, elsewhere);
                }
                Err(_) => {
                    open.shelf.asked = false;
                    people.shelf_read(at, &user);
                }
            }
        });
    }

    fn read_elsewhere(&mut self, at: usize, user: UserId, turn: u64, mut left: Vec<String>) {
        let Some(id) = left.pop() else { return self.shelf_read(at, &user) };
        let (asked, with) = (id.clone(), user.clone());
        let begun = self.ask(at, |client| async move { client.artifact_of(&asked).await }, move |people, at, answer| {
            let open = people.orgs[at].talks.get_mut(&user);
            let Some(open) = open.filter(|open| open.shelf.asking.waits_for(turn)) else { return };
            match answer {
                Ok(detail) => {
                    open.shelf.put(detail.summary);
                    people.orgs[at].closed.remove(&id);
                }
                Err(failure) if failure.closes_artifact() => {
                    open.shelf.refuse(&id);
                    people.off_the_disk(at, &id);
                    people.orgs[at].closed.insert(id);
                }
                // The next connection asks for it.
                Err(OrgFailure::Unreachable | OrgFailure::SignedOut) => left.clear(),
                Err(_) => {}
            }
            people.shelf_changed(at, &user);
            people.read_elsewhere(at, user, turn, left);
        });
        if !begun {
            self.shelf_read(at, &with);
        }
    }

    fn shelf_read(&mut self, at: usize, user: &UserId) {
        let again = self.orgs[at].talks.get_mut(user).is_some_and(|open| open.shelf.asking.end());
        if again {
            self.read_shelf(at, user);
        }
    }

    fn shelf_changed(&mut self, at: usize, user: &UserId) {
        self.tell(PeopleChange::Person(self.orgs[at].chat_with(user)));
        self.talk_changed(at, user, true);
    }
}
