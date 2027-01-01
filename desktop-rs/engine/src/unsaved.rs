//! What somebody wrote in an artifact's text and has not saved yet. It waits
//! where the drafts of messages do, so it is there again after a restart, and
//! nobody hears of it before it is saved.

use clarp_core::artifact_summary::sha256_hex;
use clarp_core::chat_key::UserId;
use clarp_core::org_client::{OrgKey, artifact_scope};
use clarp_core::settings::{text_draft_key, text_drafts_of};
use serde_json::{Value, json};

use crate::Engine;

/// The artifact that a text is of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextOf(String);

impl TextOf {
    /// One that the person's own `computer` keeps, by the name it has for
    /// itself.
    pub fn own(computer: &str, id: &str) -> Self {
        Self(text_draft_key(None, &sha256_hex(&json!([computer, id]).to_string())))
    }

    /// One that an organization keeps, for the member who signed in here.
    pub fn shared(org: &OrgKey, me: &UserId, id: &str) -> Self {
        Self(text_draft_key(Some(org), &sha256_hex(&artifact_scope(org, me, id))))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unsaved {
    pub text: String,
    /// The version that it was written on.
    pub base: u64,
    /// Somebody else changed the same words meanwhile, and the person has not
    /// chosen yet.
    pub clash: bool,
}

impl Unsaved {
    fn read(text: &str) -> Option<Self> {
        let kept: Value = serde_json::from_str(text).ok()?;
        Some(Self { text: kept["text"].as_str()?.to_owned(), base: kept["base"].as_u64()?, clash: kept["clash"] == true })
    }
}

impl Engine {
    /// The text of an artifact of the person's own. None for one that no
    /// computer has, or two have.
    pub fn own_text(&self, id: &str) -> Option<TextOf> {
        let (_, owner) = self.artifact_with_owner(id)?;
        let computer = if owner.server_id.is_empty() { &owner.base_url } else { &owner.server_id };
        Some(TextOf::own(computer, id))
    }

    pub fn unsaved_text(&self, of: &TextOf) -> Option<Unsaved> {
        match self.pending_drafts.get(&of.0) {
            Some(waiting) => Unsaved::read(waiting),
            None => Unsaved::read(self.settings.get(&of.0)?.as_str()?),
        }
    }

    /// None once it was saved or dropped.
    pub fn keep_unsaved_text(&mut self, of: &TextOf, text: Option<Unsaved>) {
        if text == self.unsaved_text(of) {
            return;
        }
        let kept = text.map(|Unsaved { text, base, clash }| json!({"text": text, "base": base, "clash": clash}).to_string());
        self.pending_drafts.insert(of.0.clone(), kept.unwrap_or_default());
        self.write_drafts_soon();
    }

    /// What was written in an organization's texts. The person signed out of
    /// it, and most of each text is what others wrote.
    pub fn forget_texts_of(&mut self, org: &OrgKey) {
        self.forget_drafts(text_drafts_of(org));
    }
}
