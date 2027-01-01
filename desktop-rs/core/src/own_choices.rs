//! What the person decides for their own computer in an organization, where the
//! organization leaves it to its members. The computer keeps the answers and
//! goes by them.

use serde_json::{Value, json};

use crate::json::Object;
use crate::org_client::{OrgKey, encode_segment};
use crate::own_sharing::ShareRequest;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Matter {
    /// Whether email addresses and phone numbers are left out of what the
    /// person shares from it.
    ContactDetails,
    /// Whether the agents that work for the person alone read what is shared
    /// with everybody there, or with one of the person's groups.
    AgentsRead,
}

impl Matter {
    fn word(self) -> &'static str {
        match self {
            Self::ContactDetails => "scrub_contact_info",
            Self::AgentsRead => "personal_agent_read",
        }
    }
}

/// What holds now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Choice {
    pub on: bool,
    /// The person decides it. Otherwise the organization does, for everybody.
    pub free: bool,
}

/// What the computer does there. None: it has no such choice.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Choices {
    pub contact_details: Option<Choice>,
    pub agents_read: Option<Choice>,
}

impl Choices {
    pub fn read(answer: &Object) -> Self {
        let read = |matter: Matter| {
            let on = answer.get(matter.word())?.as_bool()?;
            let by = answer.get("decided_by").and_then(|by| by.get(matter.word()));
            Some(Choice { on, free: by.and_then(Value::as_str) == Some("owner") })
        };
        Self { contact_details: read(Matter::ContactDetails), agents_read: read(Matter::AgentsRead) }
    }

    pub fn of(&self, matter: Matter) -> Option<Choice> {
        match matter {
            Matter::ContactDetails => self.contact_details,
            Matter::AgentsRead => self.agents_read,
        }
    }
}

impl ShareRequest {
    /// What the computer does in an organization, and who decides it.
    pub fn choices(org: &OrgKey) -> Self {
        Self::new("GET", settings_of(org), None)
    }

    /// Changes one of them and leaves the other as it is.
    pub fn choose(org: &OrgKey, matter: Matter, on: bool) -> Self {
        Self::new("PATCH", settings_of(org), Some(json!({matter.word(): on})))
    }
}

fn settings_of(org: &OrgKey) -> String {
    format!("/orgs/{}/settings", encode_segment(&org.org_id))
}
