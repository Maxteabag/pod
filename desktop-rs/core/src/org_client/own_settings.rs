//! What a member decides in one organization about their own devices, agents
//! and computers. The organization keeps it, and only an app of the member
//! changes it. What an organization leaves out, or says in a word that this
//! app does not know, is not offered for change.

use serde_json::{Value, json};

use crate::chat_key::ChatKey;
use crate::json::{Object, array, boolean, object, string};

use super::http::encode_segment;
use super::parse::opt_string;
use super::{OrgApiBuilder, OrgApiRequest};

/// Something that an agent can do in the member's place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    /// Write somebody a message.
    Write,
    /// Let an agent into a chat, answer one that asks, take one out.
    Seat,
    /// Give a copy of something from a chat to others.
    Share,
    Call,
    /// Press the switches and answer the questions in the member's app.
    Decide,
}

impl Act {
    pub const ALL: [Self; 5] = [Self::Write, Self::Seat, Self::Share, Self::Call, Self::Decide];

    fn word(self) -> &'static str {
        match self {
            Self::Write => "write",
            Self::Seat => "seat",
            Self::Share => "share",
            Self::Call => "call",
            Self::Decide => "decide",
        }
    }
}

/// Whether an agent does it without the member's own hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum May {
    Never,
    /// Once the member has asked the agent for it, in their own chat with it.
    Asked,
    /// Also by itself. Where somebody else's words led to it, the member is
    /// asked first all the same.
    Always,
}

impl May {
    pub const ALL: [Self; 3] = [Self::Never, Self::Asked, Self::Always];

    fn word(self) -> &'static str {
        match self {
            Self::Never => "never",
            Self::Asked => "asked",
            Self::Always => "always",
        }
    }
}

/// Whose words made an agent do something.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Turn {
    /// The member's, in their own chat with it, or their yes to it.
    Owner,
    /// Nobody else's either: a time that the member set, or another agent of
    /// theirs.
    Other,
    /// Somebody else's: a message, a page, a file. It is taken to be so
    /// wherever nobody says.
    #[default]
    Person,
}

impl Turn {
    pub fn named(word: &str) -> Self {
        [Self::Owner, Self::Other].into_iter().find(|turn| turn.word() == word).unwrap_or_default()
    }

    pub fn word(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Other => "other",
            Self::Person => "person",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OwnSettings {
    /// A new sign-in of the member reads all their messages at once.
    pub new_devices: Option<bool>,
    /// All their agents read the chats that they are in.
    pub agents_read: Option<bool>,
    /// What looks like a key or a path stays in what they share.
    pub shares_as_it_is: Option<bool>,
    may: [Option<May>; Act::ALL.len()],
}

/// One of them, as it is to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnSetting {
    NewDevices(bool),
    AgentsRead(bool),
    SharesAsItIs(bool),
    AgentsMay(Act, May),
}

/// What one of the member's devices changed about them, this one too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnChange {
    Settings,
    /// Somebody signed in as them, or one of their devices was let in or
    /// signed out.
    Devices,
    /// A computer came, or acts for them now, or does not any more.
    Hosts,
    /// Something a later server has a word for.
    Other,
}

pub(super) fn own_change(data: &Object) -> OwnChange {
    match string(data, "change").as_str() {
        "settings" => OwnChange::Settings,
        "devices" => OwnChange::Devices,
        "hosts" => OwnChange::Hosts,
        _ => OwnChange::Other,
    }
}

impl OwnSettings {
    pub fn may(&self, act: Act) -> Option<May> {
        self.may[act as usize]
    }

    /// Whether an agent does this now.
    pub fn allows(&self, act: Act, turn: Turn) -> bool {
        match self.may(act) {
            Some(May::Always) => turn != Turn::Person,
            Some(May::Asked) => turn == Turn::Owner,
            Some(May::Never) | None => false,
        }
    }

    /// Who a chat is with, for a computer whose agents use the app for the
    /// member. This is the only way by which a teammate's ID leaves for one.
    pub fn person(&self, chat: &ChatKey, turn: Turn) -> Option<Value> {
        let ChatKey::Teammate { org, user } = chat else { return None };
        self.allows(Act::Decide, turn).then(|| json!({"org_id": org.org_id, "origin": org.origin, "user_id": user.wire()}))
    }

    pub fn with(mut self, change: OwnSetting) -> Self {
        match change {
            OwnSetting::NewDevices(open) => self.new_devices = Some(open),
            OwnSetting::AgentsRead(all) => self.agents_read = Some(all),
            OwnSetting::SharesAsItIs(all) => self.shares_as_it_is = Some(all),
            OwnSetting::AgentsMay(act, may) => self.may[act as usize] = Some(may),
        }
        self
    }
}

fn one_of(word: &str, off: &str, on: &str) -> Option<bool> {
    (word == on).then_some(true).or_else(|| (word == off).then_some(false))
}

pub fn parse_own_settings(obj: &Object) -> Option<OwnSettings> {
    let settings = obj.get("settings")?.as_object()?;
    let agents = object(settings, "agents_may");
    Some(OwnSettings {
        new_devices: one_of(&string(settings, "new_devices"), "ask", "open"),
        agents_read: one_of(&string(settings, "agents_read_chats"), "invited", "all"),
        shares_as_it_is: one_of(&string(settings, "before_sharing"), "clean", "keep"),
        may: Act::ALL.map(|act| {
            let word = string(&agents, act.word());
            May::ALL.into_iter().find(|may| may.word() == word)
        }),
    })
}

fn body(change: OwnSetting) -> Value {
    match change {
        OwnSetting::NewDevices(open) => json!({"new_devices": if open { "open" } else { "ask" }}),
        OwnSetting::AgentsRead(all) => json!({"agents_read_chats": if all { "all" } else { "invited" }}),
        OwnSetting::SharesAsItIs(all) => json!({"before_sharing": if all { "keep" } else { "clean" }}),
        OwnSetting::AgentsMay(act, may) => json!({"agents_may": {act.word(): may.word()}}),
    }
}

/// A computer that is signed in to the organization for the member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActingHost {
    pub id: String,
    /// Empty for one from before that was kept.
    pub name: String,
    /// The organization runs it, so its administrators can read what it reads.
    pub managed: bool,
    /// Its agents may do what the member allows their agents.
    pub for_owner: bool,
    /// Where the member said yes to it. None where nobody knows.
    pub let_in_by: Option<LetInBy>,
}

/// A device of the member's. It may be signed out by now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LetInBy {
    pub device: String,
    pub name: String,
}

pub fn parse_acting_hosts(obj: &Object) -> Vec<ActingHost> {
    let host = |row: &Object| {
        let by = object(row, "let_in_by");
        Some(ActingHost {
            id: opt_string(row, "host_id")?,
            name: string(row, "name"),
            managed: boolean(row, "managed"),
            for_owner: boolean(row, "for_owner"),
            let_in_by: opt_string(&by, "device_id").map(|device| LetInBy { device, name: string(&by, "name") }),
        })
    };
    array(obj, "hosts").iter().filter_map(|row| host(row.as_object()?)).collect()
}

impl OrgApiBuilder {
    /// The rest of them stays as it is.
    pub fn change_own_settings(&self, change: OwnSetting) -> OrgApiRequest {
        self.send("PATCH", "/v1/me/settings", Some(body(change)))
    }

    pub fn acting_hosts(&self) -> OrgApiRequest {
        self.get(self.endpoint("/v1/me/hosts"))
    }

    pub fn let_host_act(&self, host: &str, for_owner: bool) -> OrgApiRequest {
        self.send("PATCH", &format!("/v1/me/hosts/{}", encode_segment(host)), Some(json!({"for_owner": for_owner})))
    }

    /// Ends the sign-in of one of the member's computers.
    pub fn sign_out_host(&self, host: &str) -> OrgApiRequest {
        self.send("DELETE", &format!("/v1/me/hosts/{}", encode_segment(host)), None)
    }
}
