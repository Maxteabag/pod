//! Owner-approval policy wire types, binding diff rules, and approval card builders.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::access::{AgentPrivacy, Reader};

/// Kept-store book name for pending owner approval cards created by bound-privacy policy.
pub const ASKED: &str = "bound-privacy-asked";

/// Outcome of a request to change who may read a bound agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadersChange {
    /// Applied immediately by the owner.
    Done(Vec<String>),
    /// Submitted as owner approval card(s) on behalf of an asking agent.
    Asked(Vec<Value>),
}

/// A pending owner-approval question tracked by the Host under `decision_id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asked {
    pub decision_id: String,
    pub asker_id: String,
    /// What whoever asks is called where an app does not say which agent uses it. The card is then
    /// with one that knows nothing of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub called: Option<String>,
    pub bound_id: String,
    pub change: Change,
    /// When the owner said yes, in milliseconds, where what follows is still to be done: a Host
    /// that stops in between does it at its next start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agreed_at: Option<i64>,
}

/// The specific privacy mutation the owner is asked to approve.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Change {
    /// Grant `reader_id` read access to the bound agent.
    Reader { reader_id: String },
    /// Change the bound agent's provider/home binding or cloud speech setting.
    Binding {
        #[serde(default)]
        home: String,
        #[serde(default)]
        provider: String,
        #[serde(default)]
        agy_home: String,
        #[serde(default)]
        agy_provider: String,
        cloud_speech: Option<bool>,
    },
    /// Have the agent work for this organization; `None` for the owner alone.
    Org { org_id: Option<String> },
    /// Have these people read an artifact of an organization, and no others. `sharing` is all of
    /// what its server is told, with the state it is to be written on top of.
    /// `title` is what the card called it: it need not be on this computer.
    Sharing {
        org_id: String,
        artifact_id: String,
        sharing: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
    /// Have an artifact of this computer be shared with an organization that it is not shared with.
    /// `readers` is whom it is for, with all that the card said of that.
    Share {
        org_id: String,
        artifact_id: String,
        /// Whether what changes later goes there by itself. `None`: nobody said so.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        auto_push: Option<bool>,
        readers: Value,
        /// What the card called it.
        title: String,
    },
    /// Have an artifact of this computer be shared no more. `without`: nobody else can read it any
    /// more, and its owner does without what others made of it that cannot be had.
    Unshare {
        artifact_id: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        without: bool,
    },
    /// Have an artifact of the owner's that is not on this computer be in an organization no more.
    /// `title`: what the card called it.
    Removal {
        org_id: String,
        artifact_id: String,
        #[serde(default)]
        title: String,
    },
    /// Have the owner be called this in an organization, say this of themselves and be seen with
    /// this picture there. What is not named stays. `revision` is their profile as the card
    /// showed it.
    Profile {
        org_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display_name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bio: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        avatar: Option<Avatar>,
        revision: u64,
    },
    /// Have one link made that leads to an artifact, for anybody who has it. `says` is what the
    /// artifact was when the card was made: another one is not meant by the yes to it.
    Link {
        artifact_id: String,
        /// What it was called then, as the user is told of it.
        title: String,
        says: String,
        /// Which of its pictures could not be looked through for where they were taken, in one
        /// word. The card says that there are some, and the yes is to these.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        unchecked: String,
        /// How long it works, in milliseconds from the yes.
        life: i64,
        one_person: bool,
        from_name: String,
        /// For whom it is, in the words of the agent that asks.
        whom: String,
    },
    /// Have a phone or computer that an agent paired be one of the user's own. A no disconnects it.
    Device { device_id: String },
    /// Have the recording of a call at an organization, or the text of it, be deleted for both who
    /// were in it. `with`: the other one of them, as the card said.
    Call {
        org_id: String,
        call_id: String,
        part: CallPart,
        #[serde(default)]
        with: String,
    },
    /// Have this computer join an organization or leave it, or somebody be invited there.
    Belonging(Belonging),
    /// Change one or more of the owner's per-organization settings on this Host.
    OrgSettings {
        org_id: String,
        changes: BTreeMap<String, bool>,
    },
}

/// What of a member's belonging to an organization their agent asks them for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "what", rename_all = "snake_case")]
pub enum Belonging {
    /// This computer joins the one at this address. `asked` is how, as the agent was given it, with
    /// the code of an invitation where there is one. It is kept until the card is answered.
    Join { url: String, asked: Value },
    /// This computer leaves it. `release`: the agents that work for it are their owner's own then.
    Leave { org_id: String, release: bool },
    /// Somebody is invited to it, as the card said whom and as what.
    Invite { org_id: String, asked: Value },
}

/// What is left of a call once it is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallPart {
    Recording,
    Text,
}

/// The picture that others are to see of the owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Avatar {
    /// This file of this computer's, as long as it holds these bytes.
    File { asset_id: String, sha256: String },
    /// None any more.
    Removed,
}

/// What a request to have an agent work for another organization, or for none, leads to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrgMove {
    Done,
    /// Only the owner's own yes does it.
    AskOwner,
    /// It cannot say whose request it is.
    Refused,
}

/// Whether `reader` may have `agent` work for `to`.
///
/// The conversation goes with the agent, so a move opens it to other readers: taking an agent out
/// of an organization opens what the organization's agent said, and an organization's agent that
/// takes in one of the owner's own would come to read what that one said.
pub fn org_move(reader: &Reader, agent: &AgentPrivacy<'_>, to: Option<&str>) -> OrgMove {
    match reader {
        Reader::Owner => OrgMove::Done,
        Reader::Unknown | Reader::Elsewhere => OrgMove::Refused,
        Reader::Agent { .. } if agent.org_id == to => OrgMove::Done,
        Reader::Agent { org_id: None, .. } if agent.org_id.is_none() => OrgMove::Done,
        Reader::Agent { .. } => OrgMove::AskOwner,
    }
}

/// Target provider binding requested for an agent (all empty to unbind).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Binding {
    pub codex_home: String,
    pub codex_provider: String,
    pub agy_home: String,
    pub agy_provider: String,
    pub cloud_speech: Option<bool>,
}

impl Binding {
    /// Returns `true` when all provider/home fields are empty (unbinding).
    pub fn is_unbound(&self) -> bool {
        self.codex_home.is_empty()
            && self.codex_provider.is_empty()
            && self.agy_home.is_empty()
            && self.agy_provider.is_empty()
    }

    /// Converts this binding into a persisted [`Change::Binding`].
    pub fn to_change(&self) -> Change {
        Change::Binding {
            home: self.codex_home.clone(),
            provider: self.codex_provider.clone(),
            agy_home: self.agy_home.clone(),
            agy_provider: self.agy_provider.clone(),
            cloud_speech: self.cloud_speech,
        }
    }
}

/// Whether `reader` must ask the owner before changing a bound agent's binding from `current`
/// to `to`: true for any non-owner mutating an already-bound agent's binding.
pub fn must_ask(reader: &Reader, bound_is_bound: bool, current: &Binding, to: &Binding) -> bool {
    *reader != Reader::Owner && bound_is_bound && current != to
}

/// Computes the updated reader allowlist after adding or removing `agent_ids`.
pub fn apply_reader_list(existing: &[String], agent_ids: &[&str], add: bool) -> Vec<String> {
    let mut readers = existing.to_vec();
    for &id in agent_ids {
        readers.retain(|entry| entry != id);
        if add {
            readers.push(id.to_string());
        }
    }
    readers
}

/// Builds the owner approval card payload asking to change or unbind `bound_persona`'s provider.
pub fn binding_card(
    asker_session: &str,
    asker_persona: &str,
    bound_persona: &str,
    current_provider: &str,
    to: &Binding,
) -> Value {
    let unbinds = to.is_unbound();
    let title = if unbinds {
        format!("Unbind {bound_persona} from its provider?")
    } else {
        format!("Change {bound_persona}'s provider?")
    };
    let speech = match to.cloud_speech {
        None => "as its kind has it",
        Some(true) => "on",
        Some(false) => "off",
    };
    let question = if unbinds {
        format!(
            "{asker_persona} asks to let {bound_persona} go from the model provider \
             {current_provider}. Its next turn would run on the machine's own provider, \
             with its conversation. Cloud speech: {speech}."
        )
    } else if !to.agy_provider.is_empty() || !to.agy_home.is_empty() {
        format!(
            "{asker_persona} asks to run {bound_persona} on the provider {} in the Antigravity \
             profile {}. Cloud speech: {speech}.",
            to.agy_provider, to.agy_home
        )
    } else {
        format!(
            "{asker_persona} asks to run {bound_persona} on the provider {} in the Codex home {}. \
             Cloud speech: {speech}.",
            to.codex_provider, to.codex_home
        )
    };
    json!({
        "session": asker_session,
        "title": title,
        "question": question,
        "context": "Yes changes it as asked; its conversation goes where its binding points. \
            Only your own answer counts: one given on your behalf by an agent is not taken.",
    })
}
