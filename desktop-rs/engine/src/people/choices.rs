//! What the person decides for their own computers in an organization. Each
//! computer keeps its answers, and the organization can take a decision away
//! at any time, so they are asked for whenever somebody looks at them.

use clarp_core::org_client::{OrgFailure, OrgKey};
use clarp_core::own_choices::{Choices, Matter};
use clarp_core::tr;

use super::decided::Remote;
use super::invite::OwnComputer;
use super::{People, PeopleChange};

// i18n-screen: Organization > Overview

/// One of the person's computers in an organization, and what it does there.
#[derive(Clone)]
pub struct OwnChoices {
    /// Which computer it is, for [`People::choose`].
    pub id: String,
    pub name: String,
    pub choices: Choices,
    /// Why the last change was not made.
    pub problem: Option<String>,
    /// A change is on its way there.
    busy: bool,
    computer: OwnComputer,
    /// Empty where it does not say.
    host_id: String,
}

impl OwnChoices {
    /// What the organization calls this computer, where it is known.
    pub fn host_id(&self) -> Option<&str> {
        Some(self.host_id.as_str()).filter(|id| !id.is_empty())
    }
}

/// What the person's computers said of one organization.
#[derive(Default)]
pub(super) struct Chosen {
    asked: u64,
    said: Vec<OwnChoices>,
}

impl People {
    /// Asks the person's computers what they do in `org`. What they said
    /// before stands until then.
    pub fn look_at_choices(&mut self, org: &OrgKey, computers: Vec<OwnComputer>) {
        let Some(at) = self.at(org) else { return };
        let chosen = &mut self.orgs[at].chosen;
        chosen.asked += 1;
        chosen.said.retain(|known| computers.iter().any(|computer| computer.id() == known.id));
        let asked = chosen.asked;
        for computer in computers {
            let (back, host, org, me) = (self.back(at), computer.host.clone(), org.clone(), self.orgs[at].me.clone());
            self.runtime.spawn(async move {
                let Ok(said) = host.memberships().await else { return };
                // Whoever it belongs to there decides for it.
                let its_own = said.into_iter().find(|row| row.org == org && row.user.as_ref() == Some(&me));
                let choices = if its_own.is_some() { host.choices(&org).await } else { Ok(Choices::default()) };
                let host_id = its_own.map(|row| row.host_id).unwrap_or_default();
                back.send(move |people, at| people.take_choices(at, asked, computer, host_id, choices));
            });
        }
    }

    fn take_choices(&mut self, at: usize, asked: u64, computer: OwnComputer, host_id: String, answer: Result<Choices, OrgFailure>) {
        let chosen = &mut self.orgs[at].chosen;
        if chosen.asked != asked {
            return;
        }
        let id = computer.id();
        let known = chosen.said.iter().position(|known| known.id == id);
        match (answer, known) {
            // A change that is on its way answers for all of them.
            (Ok(_), Some(known)) if chosen.said[known].busy => return,
            (Ok(choices), known) if choices != Choices::default() => {
                let now = OwnChoices { id, name: computer.name.clone(), choices, problem: None, busy: false, computer, host_id };
                match known {
                    Some(known) => chosen.said[known] = now,
                    None => chosen.said.push(now),
                }
            }
            // A computer from before these choices says that it knows no such
            // thing.
            (_, Some(known)) => _ = chosen.said.remove(known),
            (_, None) => return,
        }
        self.chosen(at);
    }

    /// What the person's computers do in `org`, as far as they said.
    pub fn choices(&self, org: &OrgKey) -> &[OwnChoices] {
        self.at(org).map_or(&[], |at| &self.orgs[at].chosen.said)
    }

    /// Has the computer `id` do something in `org`, or stop it. One change at a
    /// time. It hears where an agent wants that, and decides what it does then.
    pub fn choose(&mut self, org: &OrgKey, id: &str, matter: Matter, on: bool) {
        let Some(at) = self.at(org) else { return };
        let (back, by_agent) = (self.back(at), self.acting.as_ref().is_some_and(Remote::is_agent));
        let Some(known) = self.orgs[at].chosen.said.iter_mut().find(|known| known.id == id && !known.busy) else { return };
        (known.busy, known.problem) = (true, None);
        let (id, host, org) = (id.to_owned(), known.computer.host.for_agent(by_agent), org.clone());
        self.runtime.spawn(async move {
            let (now, failure) = match host.choose(&org, matter, on).await {
                Ok(now) => (Some(now), None),
                // Who decides it can have changed since somebody looked.
                Err(failure) => (host.choices(&org).await.ok(), Some(failure)),
            };
            back.send(move |people, at| people.chose(at, &id, now, failure));
        });
        self.chosen(at);
    }

    fn chose(&mut self, at: usize, id: &str, now: Option<Choices>, failure: Option<OrgFailure>) {
        let Some(known) = self.orgs[at].chosen.said.iter_mut().find(|known| known.id == id) else { return };
        known.busy = false;
        known.choices = now.unwrap_or_else(|| std::mem::take(&mut known.choices));
        known.problem = failure.map(|failure| why(&known.name, &failure));
        self.chosen(at);
    }

    fn chosen(&mut self, at: usize) {
        let org = self.orgs[at].key.clone();
        self.tell(PeopleChange::OwnChoices(org));
    }
}

fn why(computer: &str, failure: &OrgFailure) -> String {
    match failure {
        // i18n: Organization, a setting of one of your own computers was not changed; {} is the computer's name
        OrgFailure::Unreachable | OrgFailure::SignedOut => tr!("{} didn’t answer. Try again in a while.", computer),
        OrgFailure::Refused { .. } => failure.sentence(),
    }
}
