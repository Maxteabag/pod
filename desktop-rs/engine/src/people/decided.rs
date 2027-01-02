//! What the person decides in an organization about their own devices, agents
//! and computers. The organization keeps it. A choice is shown at once, and
//! goes back where the organization does not take it.
//!
//! It also says what may be done here in the person's place by who drives
//! this window for them.

use clarp_core::chat_key::ChatKey;
use clarp_core::org_client::{Act, ActingHost, OrgFailure, OrgKey, OwnSetting, OwnSettings, Turn};
use clarp_core::own_host::HostMembership;
use clarp_net::org::OrgHttpClient;
use serde_json::Value;

use super::invite::OwnComputer;
use super::reading::Reading;
use super::{Organization, People, PeopleChange};

/// One of them, as it is to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnWish {
    Setting(OwnSetting),
    /// Whether the agents on this computer act for the person.
    Host(String, bool),
}

impl OwnWish {
    /// Both say something about the same thing.
    pub fn is_about(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Setting(OwnSetting::AgentsMay(one, _)), Self::Setting(OwnSetting::AgentsMay(other, _))) => one == other,
            (Self::Setting(one), Self::Setting(other)) => std::mem::discriminant(one) == std::mem::discriminant(other),
            (Self::Host(one, _), Self::Host(other, _)) => one == other,
            _ => false,
        }
    }
}

/// Who has this app do something without being at its window. A computer that
/// it is connected to asks for that.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Remote {
    /// The person, on another device of theirs.
    Person,
    /// An agent, by its name, and whose words made it do that.
    Agent(String, Turn),
    /// The computer does not say who.
    #[default]
    Unsaid,
}

impl Remote {
    /// The agent's name.
    pub fn agent(&self) -> Option<&str> {
        match self {
            Self::Agent(name, _) => Some(name),
            Self::Person | Self::Unsaid => None,
        }
    }

    /// Whether it counts as an agent. Whoever the computer doesn't name can
    /// be one.
    pub fn is_agent(&self) -> bool {
        *self != Self::Person
    }

    /// Whose words led to what it does.
    pub(super) fn turn(&self) -> Turn {
        match self {
            Self::Person => Turn::Owner,
            Self::Agent(_, turn) => *turn,
            Self::Unsaid => Turn::Person,
        }
    }
}

/// The computer whose commands this app runs.
pub(super) struct Driver {
    computer: OwnComputer,
    /// The organizations it works for, once it was asked.
    memberships: Option<Vec<HostMembership>>,
}

#[derive(Default)]
pub(super) struct Decided {
    /// None until they were read.
    hosts: Option<Vec<ActingHost>>,
    asking: Reading,
    /// What the organization does not have yet, and who decided it if it was
    /// an agent. The first one is on its way.
    wished: Vec<(OwnWish, Option<Remote>)>,
    /// What did not hold, and why.
    problem: Option<(OwnWish, String)>,
}

impl Organization {
    fn kept(&self) -> Option<OwnSettings> {
        self.profile.as_ref()?.settings
    }

    /// With what the person wishes.
    fn wanted(&self) -> Option<OwnSettings> {
        Some(self.decided.wished.iter().fold(self.kept()?, |now, (wish, _)| match wish {
            OwnWish::Setting(change) => now.with(*change),
            OwnWish::Host(..) => now,
        }))
    }

    fn wanted_hosts(&self) -> Vec<ActingHost> {
        let mut hosts = self.decided.hosts.clone().unwrap_or_default();
        for host in &mut hosts {
            let wish = self.decided.wished.iter().rev().find_map(|(wish, _)| match wish {
                OwnWish::Host(id, acts) if *id == host.id => Some(*acts),
                _ => None,
            });
            host.for_owner = wish.unwrap_or(host.for_owner);
        }
        hosts
    }
}

impl People {
    /// Another device of the person may have changed them.
    pub fn look_at_decided(&mut self, org: &OrgKey) {
        let Some(at) = self.at(org) else { return };
        self.orgs[at].decided.problem = None;
        self.read_profile(at);
        self.read_acting_hosts(at);
    }

    /// Only an organization that keeps such settings has the list.
    pub(super) fn read_acting_hosts(&mut self, at: usize) {
        if self.orgs[at].kept().is_none() {
            return;
        }
        let Some(turn) = self.orgs[at].decided.asking.begin() else { return };
        let asked = self.ask(at, |client| async move { client.acting_hosts().await }, move |people, at, answer| {
            let decided = &mut people.orgs[at].decided;
            if !decided.asking.waits_for(turn) {
                return;
            }
            let again = decided.asking.end();
            if let Ok(hosts) = answer {
                decided.hosts = Some(hosts);
                people.learn_driver();
                people.tell(PeopleChange::Account);
            }
            if again {
                people.read_acting_hosts(at);
            }
        });
        if !asked {
            self.orgs[at].decided.asking.drop_answer();
        }
    }

    /// The profile was read: the first time it says that there are such
    /// settings, the computers are asked for too.
    pub(super) fn profile_said(&mut self, at: usize) {
        if self.orgs[at].decided.hosts.is_none() {
            self.read_acting_hosts(at);
        }
    }

    /// Only where the person's messages are read, something is decided too.
    fn decides(&self, org: &OrgKey) -> Option<&Organization> {
        self.organization(org).filter(|org| !org.waits)
    }

    /// As the person wants them. None where the organization keeps none.
    pub fn own_settings(&self, org: &OrgKey) -> Option<OwnSettings> {
        self.decides(org)?.wanted()
    }

    /// The person's computers in `org`, as they want them.
    pub fn acting_hosts(&self, org: &OrgKey) -> Vec<ActingHost> {
        self.decides(org).map(Organization::wanted_hosts).unwrap_or_default()
    }

    /// The last choice that did not hold, and why.
    pub fn decided_problem(&self, org: &OrgKey) -> Option<(&OwnWish, &str)> {
        self.organization(org)?.decided.problem.as_ref().map(|(wish, why)| (wish, why.as_str()))
    }

    // ---- who else may act here

    /// The computer whose commands this app runs from now on.
    pub fn driven_by(&mut self, computer: Option<OwnComputer>) {
        let same = self.driver.as_ref().zip(computer.as_ref()).is_some_and(|(known, now)| known.computer.is_same(now));
        if !same {
            self.driver = computer.map(|computer| Driver { computer, memberships: None });
        }
        self.learn_driver();
    }

    /// What the organizations call it matters where one of them runs it, and
    /// once one of the person's own computers does not act for them any more:
    /// it may be that one.
    fn learn_driver(&self) {
        let Some(driver) = self.driver.as_ref().filter(|driver| driver.memberships.is_none()) else { return };
        let matters = |org: &Organization| driver.computer.managed_by.is_some() || org.wanted_hosts().iter().any(|host| !host.for_owner && !host.managed);
        let Some(at) = self.orgs.iter().position(matters) else { return };
        let (computer, back) = (driver.computer.clone(), self.back(at));
        self.runtime.spawn(async move {
            if let Ok(said) = computer.host.memberships().await {
                back.send(move |people, _| {
                    if let Some(driver) = people.driver.as_mut().filter(|driver| driver.computer.is_same(&computer)) {
                        driver.memberships = Some(said);
                    }
                });
            }
        });
    }

    /// Whether the computer that drives this app acts for the person in
    /// `org`. What is opened holds once the organization has it, and what is
    /// closed at once.
    fn drives(&self, org: &Organization) -> bool {
        let Some((driver, kept)) = self.driver.as_ref().zip(org.decided.hosts.as_ref()) else { return false };
        let managed = driver.computer.managed_by.is_some();
        let called = driver.memberships.iter().flatten().find(|row| row.org == org.key && row.user.as_ref() == Some(&org.me) && !row.host_id.is_empty());
        let acts = |hosts: &[ActingHost]| match called {
            // One that somebody else runs has to be known here as the
            // organization's own, and the person has to have said it.
            Some(row) if managed => hosts.iter().any(|host| host.id == row.host_id && host.managed && host.for_owner),
            None if managed => false,
            // One that was signed out is not in the list any more.
            Some(row) => hosts.iter().any(|host| host.id == row.host_id && host.for_owner),
            // Once one of the computers acts for the person no more, each has
            // to show that it is another one.
            None => hosts.iter().all(|host| host.for_owner || host.managed),
        };
        acts(kept) && acts(&org.wanted_hosts())
    }

    /// Whether the person leaves this to their agents in `org`, where `turn`
    /// led to it.
    fn allows(&self, org: &OrgKey, act: Act, turn: Turn) -> bool {
        let allows = |own: Option<OwnSettings>| own.is_some_and(|own| own.allows(act, turn));
        self.decides(org).is_some_and(|org| self.drives(org) && allows(org.kept()) && allows(org.wanted()))
    }

    /// Whether `org` hears which agent does something there, and whose words
    /// led to it. What nobody says of it, it takes for the person's own.
    pub fn hears_agents(&self, org: &OrgKey) -> bool {
        self.organization(org).is_some_and(|org| org.abilities.hears_agents)
    }

    /// Whether `remote` can do something in `org` at all. Its computer has to
    /// act for the person there, and `org` has to hear of an agent. That is
    /// enough for what nobody is asked about, such as to stop the agents in a
    /// chat.
    pub fn speaks(&self, org: &OrgKey, remote: &Remote) -> bool {
        let told = match remote {
            Remote::Person => true,
            Remote::Agent(..) => self.hears_agents(org),
            Remote::Unsaid => false,
        };
        told && self.decides(org).is_some_and(|org| self.drives(org))
    }

    /// Whether `remote` may do this for the person in `org`.
    pub fn lets(&self, org: &OrgKey, act: Act, remote: &Remote) -> bool {
        self.speaks(org, remote) && (*remote == Remote::Person || self.allows(org, act, remote.turn()))
    }

    /// The same for what waits for the person's own word, whatever they leave
    /// to their agents: what those may do and read, who else signs in as the
    /// person or works for them, a way into the organization, and a yes to
    /// somebody.
    pub fn lets_at_their_word(&self, org: &OrgKey, act: Act, remote: &Remote) -> bool {
        remote.turn() == Turn::Owner && self.lets(org, act, remote)
    }

    /// `client` as `remote` uses it in `org`. None is the person at this
    /// window, or this app by itself. Whoever `org` cannot be told of only
    /// reads there.
    pub fn speaks_for(&self, org: &OrgKey, remote: Option<&Remote>, client: OrgHttpClient) -> OrgHttpClient {
        match remote {
            None => client,
            Some(Remote::Person) if self.speaks(org, &Remote::Person) => client,
            Some(Remote::Agent(agent, turn)) if self.hears_agents(org) => client.signed(agent, *turn),
            Some(_) => client.only_reading(),
        }
    }

    /// Who a chat is with, for who may use this app for the person. The
    /// computer keeps what it is told, and its agents can read that. So where
    /// the person themselves asks, it is no more than all of them may know.
    pub fn person_for(&self, chat: &ChatKey, remote: &Remote) -> Option<Value> {
        let ChatKey::Teammate { org, .. } = chat else { return None };
        // To look is no act, so nobody is asked whose words led to it, and no
        // organization hears of it.
        let turn = if matches!(remote, Remote::Agent(_, Turn::Owner)) { Turn::Owner } else { Turn::Other };
        if self.allows(org, Act::Decide, turn) { self.own_settings(org)?.person(chat, turn) } else { None }
    }

    /// What is asked for from now on is asked for by `remote`, and the
    /// organization hears that. None for the person. Answers who it was before.
    pub fn acts_for(&mut self, remote: Option<Remote>) -> Option<Remote> {
        std::mem::replace(&mut self.acting, remote)
    }

    // ---- what the person decides

    /// The last choice about each holds.
    pub fn decide(&mut self, org: &OrgKey, wish: OwnWish) {
        let Some(at) = self.at(org).filter(|_| self.own_settings(org).is_some()) else { return };
        let (decided, by) = (&mut self.orgs[at].decided, self.acting.clone());
        decided.problem = None;
        let idle = decided.wished.is_empty();
        // The one on its way is answered first. Two on their way could arrive
        // in the other order.
        match decided.wished.iter().skip(1).position(|(other, _)| other.is_about(&wish)) {
            Some(other) => decided.wished[other + 1] = (wish, by),
            None => decided.wished.push((wish, by)),
        }
        if idle {
            self.tell_wish(at);
        }
        self.learn_driver();
        self.tell(PeopleChange::Account);
    }

    fn tell_wish(&mut self, at: usize) {
        let Some((wish, by)) = self.orgs[at].decided.wished.first().cloned() else { return };
        let before = self.acts_for(by);
        let sent = match wish.clone() {
            OwnWish::Setting(change) => self.ask(at, move |client| async move { client.change_own_settings(change).await }, |people, at, answer| {
                let done = answer.map(|now| {
                    if let Some(profile) = &mut people.orgs[at].profile {
                        profile.settings = Some(now);
                    }
                });
                people.wish_told(at, done);
            }),
            OwnWish::Host(host, acts) => self.ask(at, move |client| async move { client.let_host_act(&host, acts).await }, |people, at, answer| {
                people.wish_told(at, answer);
            }),
        };
        self.acts_for(before);
        if !sent {
            let decided = &mut self.orgs[at].decided;
            decided.wished.clear();
            decided.problem = Some((wish, OrgFailure::SignedOut.sentence()));
        }
    }

    fn wish_told(&mut self, at: usize, done: Result<(), OrgFailure>) {
        let decided = &mut self.orgs[at].decided;
        let wish = (!decided.wished.is_empty()).then(|| decided.wished.remove(0).0);
        match (done, wish) {
            (Err(failure), wish) => decided.problem = wish.map(|wish| (wish, failure.sentence())),
            (Ok(()), Some(OwnWish::Host(id, acts))) => {
                let hosts = decided.hosts.iter_mut().flatten();
                hosts.filter(|host| host.id == id).for_each(|host| host.for_owner = acts);
            }
            // The devices that waited are let in with it.
            (Ok(()), Some(OwnWish::Setting(OwnSetting::NewDevices(true)))) => self.read_my_devices(at),
            _ => {}
        }
        // What is on its way may have been written before that.
        if self.orgs[at].asked.profile.drop_answer() {
            self.read_profile(at);
        }
        if self.orgs[at].decided.asking.drop_answer() {
            self.read_acting_hosts(at);
        }
        self.tell_wish(at);
        self.tell(PeopleChange::Account);
    }
}
