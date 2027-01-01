//! Owner-approval policy wire types, binding diff rules, and approval card builders.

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
    pub bound_id: String,
    pub change: Change,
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
    Sharing {
        org_id: String,
        artifact_id: String,
        sharing: Value,
    },
    /// Have an artifact of this computer be shared no more. `without`: nobody else can read it any
    /// more, and its owner does without what others made of it that cannot be had.
    Unshare {
        artifact_id: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        without: bool,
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

/// Builds the owner approval card payload asking whether `reader` may read what `bound` says.
pub fn reader_card(
    asker_session: &str,
    asker_persona: &str,
    bound: &AgentPrivacy<'_>,
    reader: &AgentPrivacy<'_>,
) -> Value {
    let (bound_persona, reader_persona) = (bound.persona, reader.persona);
    let mut question =
        format!("{asker_persona} asks that {reader_persona} may read what {bound_persona} says.");
    if let Some(org) = bound.org_id.filter(|_| reader.org_id != bound.org_id) {
        question.push_str(&format!(
            " {bound_persona} works for the organization {org}; {reader_persona} is an agent of \
             your own, and could write to it too."
        ));
    }
    if bound.bound {
        let provider = if reader.provider.is_empty() {
            "the machine's own provider".to_string()
        } else {
            format!("the provider {}", reader.provider)
        };
        question.push_str(&format!(
            " {bound_persona} is bound to a model provider of its own; {reader_persona} runs on \
             {provider}."
        ));
    }
    json!({
        "session": asker_session,
        "title": format!("Let {reader_persona} read {bound_persona}'s conversation?"),
        "question": question,
        "context": "Yes adds it to the agents that may read this agent's conversation, its \
            messages. It can be taken back with pod-admin agent \
            provider --no-reader. Only your own answer counts: one given on your behalf by \
            an agent is not taken.",
    })
}

/// Builds the owner approval card payload asking to have `persona` work for `to` instead of `from`.
pub fn org_card(
    asker_session: &str,
    asker_persona: &str,
    persona: &str,
    from: Option<&str>,
    to: Option<&str>,
) -> Value {
    let place = |org: Option<&str>| {
        org.map_or_else(
            || "you alone".to_string(),
            |org| format!("the organization {org}"),
        )
    };
    json!({
        "session": asker_session,
        "title": match to {
            Some(org) => format!("Have {persona} work for {org}?"),
            None => format!("Take {persona} out of its organization?"),
        },
        "question": format!(
            "{asker_persona} asks that {persona} works for {} from now on. It works for {} now.",
            place(to), place(from)
        ),
        "context": "Its conversation goes with it: whoever reads the agents there reads what it \
            has said until now. Only your own answer counts: one given on your behalf by an agent \
            is not taken.",
    })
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
