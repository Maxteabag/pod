//! Words in one chat, and the way back to a message that is not here yet.

use clarp_core::chat_find;
use clarp_core::chat_key::ChatKey;
use clarp_core::message_search::searchable;
use clarp_core::org_client::DirectMessage;

use super::{People, PeopleChange};
use crate::search::ChatFindResults;

/// So many are asked for at once, and so many at most.
const PAGE: usize = 200;
const MOST: usize = 1000;

#[derive(Default)]
pub(super) struct Finding {
    chat: Option<ChatKey>,
    /// The number of the organization that was asked.
    run: u64,
    words: String,
    /// An answer to an earlier question has another number.
    number: u64,
    asking: bool,
    /// The newest first. None while nobody has answered.
    messages: Option<Vec<DirectMessage>>,
    more: bool,
    problem: String,
}

impl People {
    /// Looks for the messages of `chat` that have all of `words` in them.
    /// Nothing: no more.
    pub fn find_in(&mut self, chat: &ChatKey, words: &str) {
        let number = self.finding.number + 1;
        let run = self.find(chat).map_or(0, |(at, _)| self.orgs[at].run);
        self.finding = Finding { chat: Some(chat.clone()), run, words: words.trim().to_owned(), number, ..Finding::default() };
        self.find_further(None);
        self.tell(PeopleChange::Hits);
    }

    /// Nobody waits for an answer, or reads one, of an organization that is
    /// not among `runs`.
    pub(super) fn forget_finding(&mut self, runs: &[u64]) {
        let finding = &mut self.finding;
        if runs.contains(&finding.run) || !finding.asking && finding.messages.is_none() {
            return;
        }
        let Finding { chat, run, words, number, .. } = std::mem::take(finding);
        *finding = Finding { chat, run, words, number: number + 1, ..Finding::default() };
        self.tell(PeopleChange::Hits);
    }

    fn find_further(&mut self, before: Option<String>) {
        let (words, number) = (self.finding.words.clone(), self.finding.number);
        let Some((at, user)) = self.finding.chat.clone().and_then(|chat| self.find(&chat)) else { return };
        let org = &self.orgs[at];
        let Some(room) = org.chats.get(&user).map(|known| known.chat.room.clone()).filter(|_| org.answers() && !words.is_empty()) else { return };
        self.finding.asking = true;
        self.ask(at, |client| async move { client.search_direct(&words, Some(&room), before.as_deref(), PAGE).await }, move |people, _, answer| {
            let finding = &mut people.finding;
            if finding.number != number {
                return;
            }
            finding.asking = false;
            match answer {
                Ok(page) => {
                    let found = finding.messages.get_or_insert_default();
                    found.extend(page.messages);
                    finding.more = page.next.is_some();
                    if found.len() < MOST && page.next.is_some() {
                        people.find_further(page.next);
                    }
                }
                Err(failure) => finding.problem = failure.sentence(),
            }
            people.tell(PeopleChange::Hits);
        });
    }

    /// What was found, by message, the oldest first. Where the organization
    /// did not answer, it is what is held here.
    pub fn found_in(&self, chat: &ChatKey, words: &str) -> ChatFindResults {
        let (query, finding) = (words.trim().to_owned(), &self.finding);
        if finding.chat.as_ref() != Some(chat) || finding.words != query {
            return ChatFindResults { pending: !query.is_empty(), answered: query.is_empty(), query, ..Default::default() };
        }
        if finding.asking {
            return ChatFindResults { query, pending: true, ..Default::default() };
        }
        let local = finding.messages.is_none();
        let ids: Vec<String> = match &finding.messages {
            Some(messages) => messages.iter().rev().map(|message| message.id.clone()).collect(),
            None => {
                let terms = chat_find::terms(&query);
                let rows = self.conversation(chat).into_iter().flat_map(|conversation| conversation.rows());
                rows.filter(|row| searchable(row).is_some_and(|text| chat_find::matches(text, &terms))).map(|row| row.id.clone()).collect()
            }
        };
        ChatFindResults { query, total: ids.len(), ids, truncated: finding.more, answered: true, local, error: finding.problem.clone(), ..Default::default() }
    }

    /// The row that message `id` of `chat` has, or will have when it is here.
    pub fn row_of(&self, chat: &ChatKey, id: &str) -> String {
        self.talk(chat).map_or(id, |talk| talk.row_named(id)).to_owned()
    }

    /// Reads `chat` back to message `id`, which was found. False when nobody
    /// knows how far back it is.
    pub fn reach(&mut self, chat: &ChatKey, id: &str) -> bool {
        let Some((at, user)) = self.find(chat) else { return false };
        let found = self.finding.messages.iter().flatten().chain(self.hits.rows(self.orgs[at].run));
        let Some(seq) = found.filter(|message| message.id == id).map(|message| message.seq).next() else { return false };
        self.read_back(at, &user, seq);
        true
    }
}
