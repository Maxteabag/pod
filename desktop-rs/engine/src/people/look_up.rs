//! Questions to every organization at once, or to one alone: who is there, and
//! what was said.

use clarp_core::chat_key::ChatKey;
use clarp_core::org_client::{DirectMessage, OrgFailure, OrgKey, OrgMember};

use super::{Link, Organization, People, PeopleChange};

const PAGE: usize = 50;

/// Members by name, in one organization after the other.
#[derive(Default)]
pub struct Found {
    /// The only organization that was asked. None: every one.
    pub only: Option<OrgKey>,
    pub people: Vec<FoundPerson>,
    pub loading: bool,
    pub more: bool,
    /// Why an organization gave no answer.
    pub problem: Option<String>,
}

pub struct FoundPerson {
    pub chat: ChatKey,
    pub organization: String,
    pub member: OrgMember,
}

/// Messages in one's own chats, the newest first.
#[derive(Default)]
pub struct Hits {
    /// The words they answer.
    pub question: String,
    pub messages: Vec<Hit>,
    pub loading: bool,
    pub more: bool,
    pub problem: Option<String>,
}

pub struct Hit {
    pub chat: ChatKey,
    /// Who the chat is with.
    pub name: String,
    pub organization: String,
    pub message: DirectMessage,
}

/// A question, and what each organization has answered so far.
pub(super) struct Asking<T, Shown> {
    question: String,
    /// It is a question to this organization, and the others hear nothing of
    /// it.
    only: Option<OrgKey>,
    /// An answer to an earlier question has another number.
    number: u64,
    parts: Vec<Part<T>>,
    shown: Shown,
}

struct Part<T> {
    run: u64,
    rows: Vec<T>,
    /// The rows are no answer to this question. They stand until there is one.
    old: bool,
    next: Option<String>,
    loading: bool,
    problem: Option<String>,
}

impl<T> Part<T> {
    fn new(run: u64) -> Self {
        Self { run, rows: Vec::new(), old: true, next: None, loading: false, problem: None }
    }
}

impl<T, Shown: Default> Default for Asking<T, Shown> {
    fn default() -> Self {
        Self { question: String::new(), only: None, number: 0, parts: Vec::new(), shown: Shown::default() }
    }
}

impl<T, Shown> Asking<T, Shown> {
    fn begin(&mut self, question: &str, only: Option<OrgKey>) {
        self.question = question.trim().to_owned();
        self.only = only;
        self.number += 1;
        for part in &mut self.parts {
            *part = Part { rows: std::mem::take(&mut part.rows), ..Part::new(part.run) };
        }
    }

    /// Only what these have answered stays. True when something went.
    fn keep(&mut self, runs: &[u64]) -> bool {
        let before = self.parts.len();
        self.parts.retain(|part| runs.contains(&part.run));
        self.parts.len() < before
    }

    fn is_for(&self, org: &OrgKey) -> bool {
        self.only.as_ref().is_none_or(|only| only == org)
    }

    /// Whether this organization is to be asked for its first or next page.
    fn page(&mut self, run: u64) -> Option<Option<String>> {
        let at = self.parts.iter().position(|part| part.run == run).unwrap_or_else(|| {
            self.parts.push(Part::new(run));
            self.parts.len() - 1
        });
        let part = &mut self.parts[at];
        if part.loading || !part.old && part.next.is_none() {
            return None;
        }
        part.loading = true;
        Some(part.next.take())
    }

    fn take(&mut self, number: u64, run: u64, answer: Result<(Vec<T>, Option<String>), OrgFailure>) -> bool {
        let Some(part) = self.parts.iter_mut().find(|part| part.run == run).filter(|_| self.number == number) else { return false };
        part.loading = false;
        let old = std::mem::take(&mut part.old);
        match answer {
            Ok((rows, next)) => {
                if old {
                    part.rows.clear();
                }
                part.rows.extend(rows);
                part.next = next;
            }
            Err(failure) => part.problem = Some(failure.sentence()),
        }
        true
    }

    fn loading(&self) -> bool {
        self.parts.iter().any(|part| part.loading)
    }

    fn more(&self) -> bool {
        self.parts.iter().any(|part| part.next.is_some())
    }

    fn problem(&self) -> Option<String> {
        self.parts.iter().find_map(|part| part.problem.clone())
    }

    pub(super) fn rows(&self, run: u64) -> impl Iterator<Item = &T> {
        self.parts.iter().filter(move |part| part.run == run).flat_map(|part| &part.rows)
    }
}

impl People {
    /// Looks for members whose name has `query` in it, in every organization.
    /// Nothing: everybody. Who was found before stays until there is an answer.
    pub fn look_up(&mut self, query: &str) {
        self.look_for(query, None);
    }

    /// The same in this organization alone. Whom somebody looks for there is
    /// nothing for the others to read.
    pub fn look_up_in(&mut self, org: &OrgKey, query: &str) {
        self.look_for(query, Some(org.clone()));
    }

    fn look_for(&mut self, query: &str, only: Option<OrgKey>) {
        self.found.begin(query, only);
        self.look_further();
    }

    /// What was found goes with the right to read it: people with their
    /// organization, and messages with its chats.
    pub(super) fn forget_answers(&mut self) {
        let runs = |reads: fn(&Organization) -> bool| self.orgs.iter().filter(|org| reads(org)).map(|org| org.run).collect::<Vec<_>>();
        let (here, read) = (runs(|_| true), runs(|org| !org.waits));
        if self.found.keep(&here) {
            self.show_found();
        }
        if self.hits.keep(&read) {
            self.show_hits();
        }
        self.forget_finding(&read);
    }

    pub fn look_further(&mut self) {
        for at in 0..self.orgs.len() {
            let org = &self.orgs[at];
            if org.link != Link::Connected || !org.abilities.profiles || !self.found.is_for(&org.key) {
                continue;
            }
            let Some(after) = self.found.page(org.run) else { continue };
            let (query, number) = (self.found.question.clone(), self.found.number);
            self.ask(at, |client| async move { client.directory(&query, after.as_deref(), PAGE).await }, move |people, at, answer| {
                let answer = answer.map(|page| (page.members, page.next));
                if people.found.take(number, people.orgs[at].run, answer) {
                    people.show_found();
                }
            });
        }
        self.show_found();
    }

    pub fn found(&self) -> &Found {
        &self.found.shown
    }

    fn show_found(&mut self) {
        let people = self.orgs.iter().filter(|org| self.found.is_for(&org.key)).flat_map(|org| {
            // A service has no chat, and one does not write to oneself.
            let others = self.found.rows(org.run).filter(|member| member.person && member.active && member.user != org.me);
            others.map(|member| FoundPerson {
                chat: org.chat_with(&member.user),
                organization: org.name.clone(),
                member: member.clone(),
            })
        });
        self.found.shown = Found {
            only: self.found.only.clone(),
            people: people.collect(),
            loading: self.found.loading(),
            more: self.found.more(),
            problem: self.found.problem(),
        };
        self.tell(PeopleChange::Found);
    }

    /// Looks for messages that have `query` in them, in all chats.
    pub fn search(&mut self, query: &str) {
        self.hits.parts.clear();
        self.hits.begin(query, None);
        self.search_further();
    }

    pub fn search_further(&mut self) {
        for at in 0..self.orgs.len() {
            let org = &self.orgs[at];
            if self.hits.question.is_empty() || !org.answers() {
                continue;
            }
            let Some(before) = self.hits.page(org.run) else { continue };
            let (query, number) = (self.hits.question.clone(), self.hits.number);
            self.ask(at, |client| async move { client.search_direct(&query, None, before.as_deref(), PAGE).await }, move |people, at, answer| {
                let answer = answer.map(|page| (page.messages, page.next));
                if people.hits.take(number, people.orgs[at].run, answer) {
                    people.show_hits();
                }
            });
        }
        self.show_hits();
    }

    pub fn hits(&self) -> &Hits {
        &self.hits.shown
    }

    fn show_hits(&mut self) {
        let mut messages: Vec<Hit> = self.orgs.iter().flat_map(|org| {
            self.hits.rows(org.run).filter_map(|message| {
                let known = org.chats.values().find(|known| known.chat.room == message.room)?;
                Some(Hit {
                    chat: org.chat_with(&known.chat.peer.user),
                    name: known.chat.peer.name.clone(),
                    organization: org.name.clone(),
                    message: message.clone(),
                })
            })
        }).collect();
        messages.sort_by_key(|hit| std::cmp::Reverse(hit.message.ts_ms));
        self.hits.shown = Hits {
            question: self.hits.question.clone(),
            messages,
            loading: self.hits.loading(),
            more: self.hits.more(),
            problem: self.hits.problem(),
        };
        self.tell(PeopleChange::Hits);
    }
}
