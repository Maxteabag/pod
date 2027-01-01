//! Agents in the person's chats that are writing an answer now. Nobody keeps
//! that for later: it is known while it is heard.

use std::time::Instant;

use clarp_core::chat_key::ChatKey;
use clarp_core::org_client::{AgentSeat, AgentWork, RoomId};

use super::{People, PeopleChange};

/// An agent that said it is at work, and nothing else since.
pub(super) struct Answering {
    room: RoomId,
    seat: String,
    /// Until then it says so again. If it does not, its computer is away.
    until: Instant,
}

impl People {
    /// The agents that are writing an answer in this chat.
    pub fn answering(&self, chat: &ChatKey) -> Vec<&AgentSeat> {
        let Some((at, user)) = self.find(chat) else { return Vec::new() };
        let org = &self.orgs[at];
        let Some(known) = org.chats.get(&user) else { return Vec::new() };
        let now = Instant::now();
        let works = |seat: &&AgentSeat| org.answering.iter().any(|one| one.room == known.chat.room && one.seat == seat.id && one.until > now);
        known.chat.agents().filter(works).collect()
    }

    pub(super) fn agent_works(&mut self, at: usize, work: AgentWork) {
        let AgentWork { room, seat, lasts } = work;
        let now = Instant::now();
        let answering = &mut self.orgs[at].answering;
        let before = answering.iter().position(|one| one.room == room && one.seat == seat).map(|known| answering.swap_remove(known));
        if let Some(lasts) = lasts {
            answering.push(Answering { room: room.clone(), seat, until: now + lasts });
            self.after(at, lasts, Self::work_ends);
        }
        if before.is_some_and(|before| before.until > now) != lasts.is_some() {
            self.tell_of_work(at, &room);
        }
    }

    /// What was not said again is over.
    fn work_ends(&mut self, at: usize) {
        let now = Instant::now();
        let over: Vec<_> = self.orgs[at].answering.extract_if(.., |one| one.until <= now).map(|one| one.room).collect();
        for room in over {
            self.tell_of_work(at, &room);
        }
    }

    fn tell_of_work(&mut self, at: usize, room: &RoomId) {
        let org = &self.orgs[at];
        let chat = org.chats.iter().find(|(_, known)| known.chat.room == *room).map(|(user, _)| org.chat_with(user));
        if let Some(chat) = chat {
            self.tell(PeopleChange::Person(chat));
        }
    }
}
