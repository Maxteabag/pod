//! Brings an agent of one's own into a chat with a teammate. The organization
//! gives it a seat, and then the computer it runs on has it sit there. That
//! computer hears which room and which agent, and whether it was an agent that
//! wanted it. It hears nothing of who else is there or what they said.

use clarp_core::all_hosts;
use clarp_core::chat_key::{ChatKey, Session};
use clarp_core::org_client::{AgentSeat, OrgFailure, SeatHistory};
use clarp_core::own_host::{HostMembership, SeatRequest};
use clarp_core::tr;
use clarp_net::{HostRefusal, OwnHost};

use super::chats::{Known, seated};
use super::{People, PeopleChange, Remote};
use crate::Engine;

// i18n-screen: Colleague's profile

/// A connected computer of the person's own, whose agents can sit in an
/// organization's rooms.
#[derive(Clone)]
pub struct OwnComputer {
    pub name: String,
    /// The organization that runs it, where one does. Empty when it does not
    /// say which.
    pub managed_by: Option<String>,
    /// None for the computer whose chats have plain names here.
    server_id: Option<String>,
    pub(super) host: OwnHost,
}

impl OwnComputer {
    pub(super) fn is_same(&self, other: &Self) -> bool {
        self.server_id == other.server_id && self.host.is_same(&other.host)
    }

    /// Tells it from the person's other computers.
    pub(super) fn id(&self) -> String {
        self.server_id.clone().unwrap_or_default()
    }

    /// What `agent` of this computer is called here.
    fn here(&self, agent: &Session) -> Session {
        self.server_id.as_ref().map_or_else(|| agent.clone(), |id| Session::new(&all_hosts::qualify(id, agent)))
    }
}

/// One's own agent that works for an organization.
pub struct OwnAgent<'a> {
    pub session: Session,
    pub computer: &'a OwnComputer,
    /// What the organization calls that computer.
    pub host_id: &'a str,
}

/// What the person's computers said of one organization.
#[derive(Default)]
pub(super) struct Own {
    asked: u64,
    said: Vec<(OwnComputer, HostMembership)>,
}

impl Engine {
    /// The connected computers whose agents can sit in an organization's rooms.
    pub fn own_computers(&self) -> Vec<OwnComputer> {
        let peers = self.peers.list.iter().filter(|peer| !peer.server_id.is_empty());
        let peers = peers.filter_map(|peer| peer.engine.own_computer(peer.label.clone(), Some(peer.server_id.clone())));
        self.own_computer(self.server_name().to_owned(), None).into_iter().chain(peers).collect()
    }

    /// The computer whose commands drive this app, if one is connected.
    pub fn driver(&self) -> Option<OwnComputer> {
        self.connected_computer(self.server_name().to_owned(), None)
    }

    fn own_computer(&self, name: String, server_id: Option<String>) -> Option<OwnComputer> {
        self.connected_computer(name, server_id).filter(|_| self.host_mode_info().org_rooms)
    }

    fn connected_computer(&self, name: String, server_id: Option<String>) -> Option<OwnComputer> {
        let mode = self.host_mode_info();
        let host = self.own_host().filter(|_| self.connected)?;
        let managed_by = mode.is_managed().then(|| mode.managed_org_name.clone().unwrap_or_default());
        Some(OwnComputer { name, managed_by, server_id, host })
    }
}

impl People {
    /// Asks the person's computers which of their agents work for the
    /// organization `chat` is in. What they said before stands until then.
    pub fn look_at_own_agents(&mut self, chat: &ChatKey, computers: Vec<OwnComputer>) {
        let Some((at, _)) = self.find(chat) else { return };
        let own = &mut self.orgs[at].own;
        own.asked += 1;
        own.said.retain(|(known, _)| computers.iter().any(|computer| computer.server_id == known.server_id));
        let asked = own.asked;
        for computer in computers {
            let (back, host) = (self.back(at), computer.host.clone());
            self.runtime.spawn(async move {
                if let Ok(said) = host.memberships().await {
                    back.send(move |people, at| people.take_own(at, asked, computer, said));
                }
            });
        }
    }

    fn take_own(&mut self, at: usize, asked: u64, computer: OwnComputer, said: Vec<HostMembership>) {
        let org = &mut self.orgs[at];
        if org.own.asked != asked {
            return;
        }
        org.own.said.retain(|(known, _)| known.server_id != computer.server_id);
        // Without what the organization calls it, no agent of it gets a seat.
        let its = |row: &HostMembership| row.org == org.key && row.user.as_ref() == Some(&org.me) && !row.host_id.is_empty();
        if let Some(membership) = said.into_iter().find(its) {
            org.own.said.push((computer, membership));
        }
        self.tell(PeopleChange::OwnAgents);
    }

    /// The person's agents that work for the organization `chat` is in.
    pub fn own_agents(&self, chat: &ChatKey) -> Vec<OwnAgent<'_>> {
        let Some((at, _)) = self.find(chat) else { return Vec::new() };
        let said = self.orgs[at].own.said.iter();
        said.flat_map(|(computer, membership)| {
            membership.agents.iter().map(|agent| OwnAgent { session: computer.here(agent), computer, host_id: &membership.host_id })
        }).collect()
    }

    /// Invites an agent of one's own, which the chat calls `name`. What it may
    /// read is part of the question.
    pub fn invite_agent(&mut self, chat: &ChatKey, agent: &Session, name: &str, history: SeatHistory) {
        let Some((at, _)) = self.find(chat) else { return };
        let org = &self.orgs[at];
        let found = org.own.said.iter().find_map(|(computer, membership)| {
            let there = membership.agents.iter().find(|there| computer.here(there) == *agent)?;
            Some((computer.clone(), membership.host_id.clone(), there.clone()))
        });
        let Some((computer, host_id, there)) = found else { return };
        let (key, name) = (org.key.clone(), name.to_owned());
        let host = computer.host.for_agent(self.acting.as_ref().is_some_and(Remote::is_agent));
        self.with_room(chat, |people, at, user, room| {
            let asked = SeatRequest::new(&key, &room, &there, &name);
            let invite = |client: clarp_net::org::OrgHttpClient| async move {
                let refused = |refusal| Some(why(&computer.name, &name, refusal));
                // No agent is let in that its computer would not bring.
                if let Err(refusal) = host.may_change() {
                    return Ok((None, refused(refusal)));
                }
                let seat = client.invite_agent(&room, &host_id, &name, history).await?;
                let Err(refusal) = host.seat(&asked).await else { return Ok((Some(seat), None)) };
                // Nobody answers from a seat that its computer knows nothing of.
                let seat = client.remove_seat(&room, &seat.id).await.unwrap_or(seat);
                Ok((Some(seat), refused(refusal)))
            };
            people.ask_about(at, user, invite, |known: &mut Known, answer: Result<(Option<AgentSeat>, Option<String>), OrgFailure>| {
                let (seat, problem) = answer?;
                known.problem = problem;
                seat.map_or(Ok(()), |seat| seated(known, Ok(seat)))
            });
        });
    }
}

fn why(computer: &str, agent: &str, refusal: HostRefusal) -> String {
    match refusal {
        // i18n: colleague's profile, after inviting an agent; {0} is the name of the computer it runs on, {1} the agent's name, {2} the computer's own explanation (a sentence)
        HostRefusal::Said { why, .. } if !why.is_empty() => tr!("{0} couldn’t bring {1} into the chat: {2}", computer, agent, why),
        // i18n: colleague's profile, after inviting an agent; {0} is the name of the computer it runs on, {1} the agent's name
        _ => tr!("{0} didn’t answer, so {1} isn’t in the chat. Try again in a while.", computer, agent),
    }
}
