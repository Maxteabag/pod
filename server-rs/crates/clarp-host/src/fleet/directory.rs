//! Immutable fleet directory snapshots, lookup indices, and live helper activity queries.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use clarp_kernel::devices::PushBook;
use clarp_kernel::helpers;
use clarp_kernel::launch_directories::{Ledger, Owners};
use clarp_kernel::personas::Book;

use crate::bound_privacy::AsAgentPrivacy as _;
use crate::pairing::{self, Device, Scope};
use crate::wire;

use super::{Member, Peer};

#[derive(Default, PartialEq, Eq)]
pub(crate) struct DirectoryIndex {
    member_by_session: HashMap<String, usize>,
    member_by_id: HashMap<String, usize>,
    janitor_by_session: HashMap<String, usize>,
    janitor_by_id: HashMap<String, usize>,
}

impl DirectoryIndex {
    fn build(members: &[Arc<Member>], janitors: &[Arc<Member>]) -> Self {
        let mut member_by_session = HashMap::with_capacity(members.len());
        let mut member_by_id = HashMap::with_capacity(members.len());
        for (idx, member) in members.iter().enumerate() {
            member_by_session
                .entry(member.record.session.clone())
                .or_insert(idx);
            member_by_id
                .entry(member.record.agent_id.clone())
                .or_insert(idx);
        }
        let mut janitor_by_session = HashMap::with_capacity(janitors.len());
        let mut janitor_by_id = HashMap::with_capacity(janitors.len());
        for (idx, member) in janitors.iter().enumerate() {
            janitor_by_session
                .entry(member.record.session.clone())
                .or_insert(idx);
            janitor_by_id
                .entry(member.record.agent_id.clone())
                .or_insert(idx);
        }
        Self {
            member_by_session,
            member_by_id,
            janitor_by_session,
            janitor_by_id,
        }
    }
}

/// The fleet as a whole, as it was when it last changed.
#[derive(Default)]
pub struct Directory {
    pub launch_usage: Arc<Ledger>,
    pub cwd_owners: Arc<Owners>,
    /// The agents of the roster: everyone a person can speak to.
    pub members: Vec<Arc<Member>>,
    /// The janitors: members of the fleet with a job of maintenance, apart from the roster.
    /// Nothing that goes through the agents meets them; who means one asks for it.
    pub janitors: Vec<Arc<Member>>,
    /// The Host's own hidden agents ([`AgentRecord::is_hidden`]), apart from both the roster
    /// and janitors. Never exposed in user-facing rosters, chat lists, or contacts.
    pub hidden: Vec<Arc<Member>>,
    /// The agent that is open, by id.
    pub focus: Option<String>,
    /// The paired devices that may speak, by the digest of their token.
    pub devices: HashMap<String, Arc<Device>>,
    /// The devices that are told of finished turns: who gets a push.
    pub push: Arc<PushBook>,
    pub(crate) cursors: Arc<HashMap<String, super::chat_cursor::Stored>>,
    /// The other Hosts this one may write to, by name.
    pub(crate) legacy_peers: Arc<BTreeMap<String, Peer>>,
    /// The settings the owner makes from an app, each a text under its key
    /// (`transcription.agent_engines`), as the Python Host keeps them.
    pub settings: Arc<BTreeMap<String, String>>,
    pub(crate) coordination: crate::hidden_coordination::Roster,
    /// The personas the owner made, and how he made built-in ones look.
    pub personas: Arc<Book>,
    /// The agents that were removed, by id: the name and the session each had last. A row an
    /// agent wrote, or that answers one, still names it by them, as the Python Host's roster
    /// keeps a removed agent's row.
    pub gone: Arc<BTreeMap<String, (String, String)>>,
    pub(crate) index: OnceLock<Arc<DirectoryIndex>>,
    /// Never handed on with the index, which stands when an agent is renamed.
    pub(crate) names: OnceLock<Arc<HashSet<String>>>,
}

type PartitionedMembers = (Vec<Arc<Member>>, Vec<Arc<Member>>, Vec<Arc<Member>>);

/// The members of the fleet as the roster, the janitors, and the hidden ones apart from both.
pub(super) fn apart(members: &[Arc<Member>]) -> PartitionedMembers {
    let mut roster = Vec::new();
    let mut janitors = Vec::new();
    let mut hidden = Vec::new();
    for member in members {
        if member.record.is_hidden() {
            hidden.push(member.clone());
        } else if member.record.is_janitor {
            janitors.push(member.clone());
        } else {
            roster.push(member.clone());
        }
    }
    (roster, janitors, hidden)
}

/// Whether two lists name the same agents in the same places.
fn same_places(before: &[Arc<Member>], now: &[Arc<Member>]) -> bool {
    before.len() == now.len()
        && before.iter().zip(now).all(|(before, now)| {
            Arc::ptr_eq(before, now)
                || (before.record.agent_id == now.record.agent_id
                    && before.record.session == now.record.session)
        })
}

impl Directory {
    /// The index of the directory before, for one that names the same agents in the same
    /// places: most changes of the fleet are of one agent's record or cursor and move nobody,
    /// and a new index is a copy of every name.
    pub(super) fn index_kept(
        &self,
        members: &[Arc<Member>],
        janitors: &[Arc<Member>],
    ) -> OnceLock<Arc<DirectoryIndex>> {
        match self.index.get() {
            Some(index)
                if same_places(&self.members, members) && same_places(&self.janitors, janitors) =>
            {
                debug_assert!(**index == DirectoryIndex::build(members, janitors));
                OnceLock::from(index.clone())
            }
            _ => OnceLock::new(),
        }
    }

    /// Whether what a chat shows of coordination is chosen from the same records as here
    /// ([`crate::hidden_coordination::Roster`]).
    pub(super) fn choices_stand(
        &self,
        members: &[Arc<Member>],
        janitors: &[Arc<Member>],
        hidden: &[Arc<Member>],
    ) -> bool {
        let same = |before: &Arc<Member>, now: &Arc<Member>| {
            Arc::ptr_eq(before, now)
                || crate::hidden_coordination::Roster::same(&before.record, &now.record)
        };
        let all = |before: &[Arc<Member>], now: &[Arc<Member>]| {
            before.len() == now.len() && before.iter().zip(now).all(|(a, b)| same(a, b))
        };
        all(&self.members, members) && all(&self.janitors, janitors) && all(&self.hidden, hidden)
    }

    fn index(&self) -> &DirectoryIndex {
        self.index
            .get_or_init(|| Arc::new(DirectoryIndex::build(&self.members, &self.janitors)))
    }

    /// The personas and the sessions of its agents and janitors, as `bound_privacy` keeps them
    /// visible: made once, since a directory never changes.
    pub(crate) fn names(&self) -> &Arc<HashSet<String>> {
        self.names.get_or_init(|| {
            let everyone = self.members.iter().chain(&self.janitors);
            let everyone = everyone.map(|member| member.record.as_agent_privacy());
            Arc::new(clarp_privacy::names_of(everyone))
        })
    }

    /// A setting's text, when it is set.
    pub fn setting(&self, key: &str) -> Option<&str> {
        self.settings.get(key).map(String::as_str)
    }

    pub fn by_session(&self, session: &str) -> Option<&Arc<Member>> {
        self.index()
            .member_by_session
            .get(session)
            .and_then(|&idx| self.members.get(idx))
    }

    /// An agent or janitor matching this exact session name (roster before janitors).
    pub(crate) fn by_session_any(&self, session: &str) -> Option<&Arc<Member>> {
        self.by_session(session).or_else(|| {
            self.index()
                .janitor_by_session
                .get(session)
                .and_then(|&idx| self.janitors.get(idx))
        })
    }

    /// The agent a request names, by its session name or by its id.
    pub fn named(&self, key: &str) -> Option<&Arc<Member>> {
        self.by_session(key).or_else(|| {
            self.index()
                .member_by_id
                .get(key)
                .and_then(|&idx| self.members.get(idx))
        })
    }

    /// The janitor a request names, by its session name or by its id.
    pub fn janitor(&self, key: &str) -> Option<&Arc<Member>> {
        let index = self.index();
        index
            .janitor_by_session
            .get(key)
            .or_else(|| index.janitor_by_id.get(key))
            .and_then(|&idx| self.janitors.get(idx))
    }

    /// The agent or the janitor a request names: for what is read of either.
    pub fn anyone(&self, key: &str) -> Option<&Arc<Member>> {
        self.named(key).or_else(|| self.janitor(key))
    }

    /// The anonymous internal Oracle primary agent, when provisioned.
    pub fn oracle_internal(&self) -> Option<&Arc<Member>> {
        self.hidden
            .iter()
            .find(|member| member.record.is_oracle_internal)
    }

    /// The agent that owns what came to this Host by a link, once something has.
    pub(crate) fn received(&self) -> Option<&Arc<Member>> {
        self.hidden
            .iter()
            .find(|member| member.record.holds_received)
    }

    /// Everyone whose artifacts are in the libraries as a matter of course: the roster, and the
    /// holder of what came by a link. A janitor's are asked for apart.
    pub(crate) fn makers(&self) -> impl Iterator<Item = &Arc<Member>> + Clone {
        self.members.iter().chain(self.received())
    }

    /// The hidden agent a request names, by its session or its id.
    pub(crate) fn hidden_named(&self, key: &str) -> Option<&Arc<Member>> {
        self.hidden
            .iter()
            .find(|member| member.record.session == key || member.record.agent_id == key)
    }

    /// The anonymous internal Oracle primary agent if `key` matches its session or agent id.
    pub fn oracle_internal_named(&self, key: &str) -> Option<&Arc<Member>> {
        self.oracle_internal()
            .filter(|member| member.record.session == key || member.record.agent_id == key)
    }

    /// Every member managed by the fleet: roster agents, janitors, and the hidden ones.
    pub(crate) fn all(&self) -> impl Iterator<Item = &Arc<Member>> {
        self.members
            .iter()
            .chain(&self.janitors)
            .chain(&self.hidden)
    }

    /// The name and the session of the agent of this id as the roster has them now, also of
    /// one that was removed: what a row that names another agent shows of it when it is read.
    /// By its id alone, as the Python Host joins its roster.
    pub fn shown_as(&self, agent_id: &str) -> Option<(String, String)> {
        match self.by_id(agent_id) {
            Some(member) => Some((member.record.persona.clone(), member.record.session.clone())),
            None => self.gone.get(agent_id).cloned(),
        }
    }

    /// An agent of the roster, by its id alone.
    pub(crate) fn member_by_id(&self, agent_id: &str) -> Option<&Arc<Member>> {
        let at = *self.index().member_by_id.get(agent_id)?;
        self.members.get(at)
    }

    /// A current agent, janitor, or hidden agent, by id without a session lookup or
    /// tombstone fallback.
    pub(crate) fn by_id(&self, agent_id: &str) -> Option<&Member> {
        let index = self.index();
        index
            .member_by_id
            .get(agent_id)
            .and_then(|&idx| self.members.get(idx))
            .or_else(|| {
                index
                    .janitor_by_id
                    .get(agent_id)
                    .and_then(|&idx| self.janitors.get(idx))
            })
            .or_else(|| {
                self.hidden
                    .iter()
                    .find(|member| member.record.agent_id == agent_id)
            })
            .map(Arc::as_ref)
    }

    /// The device that presents this token, when it is paired and not revoked.
    pub fn device(&self, token: &str) -> Option<&Arc<Device>> {
        if !pairing::looks_like_a_token(token) {
            return None;
        }
        self.devices.get(&pairing::digest(token))
    }

    /// Whether pushes may go to a row this owner has: a row nobody owns keeps its pushes,
    /// a paired device's only while the device is paired with full scope. A revoked phone
    /// is not shown what agents say.
    pub fn can_receive(&self, owner: &str) -> bool {
        can_receive(&self.devices, owner)
    }
}

pub(super) fn can_receive(devices: &HashMap<String, Arc<Device>>, owner: &str) -> bool {
    !owner.starts_with("device_")
        || devices
            .values()
            .any(|device| device.device_id == owner && device.scope == Scope::Full)
}

/// What an agent is doing right now, among the agents of the roster: whether a turn runs or
/// waits, the background processes it left running, its helpers at work, and when anything
/// of it last changed.
pub fn doing(members: &[Arc<Member>], member: &Member) -> helpers::Doing {
    {
        let view = member.agent.view();
        let children: Vec<&Member> = members
            .iter()
            .map(|child| &**child)
            .filter(|child| child.record.parent_agent_id.as_ref() == Some(&member.record.agent_id))
            .collect();
        let helper_sessions: Vec<&str> = children
            .iter()
            .filter(|child| child.record.is_helper())
            .map(|child| child.record.session.as_str())
            .collect();
        let processes = view
            .jobs
            .iter()
            .filter(|job| job.status.is_active())
            .filter(|job| {
                !view.mirrored_provider(&job.id)
                    && wire::mirrored_helper(job, &helper_sessions).is_none()
            });
        let last_job = view.jobs.iter().map(|job| job.updated_at_ms).max();
        let last_turn = view.status.last.as_ref().map(|last| last.ended_at_ms);
        helpers::Doing {
            // A paused queue will not run on its own, so paused queued turns must not keep a
            // stopped helper stuck in `running` forever.
            busy: view.status.live.is_some()
                || (!view.status.paused && !view.status.waiting.is_empty()),
            active_jobs: processes.count(),
            // A helper that reported and is still in its turn works for it all the same.
            running_children: children
                .iter()
                .filter(|child| child.shown_helper_state() == Some("running"))
                .count(),
            idle_since_ms: [Some(member.record.created_at_ms), last_job, last_turn]
                .into_iter()
                .flatten()
                .max()
                .unwrap_or(0),
        }
    }
}
