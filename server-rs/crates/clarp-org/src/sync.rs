//! A personal artifact that is kept up to date in an organization.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Where a personal artifact is shared, and what was last sent there.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrgSync {
    pub org_id: String,
    pub org_artifact_id: String,
    /// Whether each new revision of the personal artifact is sent on its own.
    pub auto_push: bool,
    /// The organization's revision this computer last sent. The next one is sent on top of it,
    /// and refused by the server where somebody there has written another since.
    pub last_pushed_revision: u64,
    /// SHA-256 of what was last sent, after scrubbing: the same content is not sent twice.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub last_pushed_sha256: String,
    /// Set while somebody in the organization has changed the artifact since the last push.
    /// Nothing is sent over their change until the owner says so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict: Option<Conflict>,
    /// Why the last push did not go through, where it was not a conflict.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<String>,
    /// The files of it the organization has, by the id each has here: none is uploaded twice.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub media: BTreeMap<String, String>,
}

/// A change made in the organization since the last push.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conflict {
    /// The revision the organization has now.
    pub org_revision: u64,
}

/// What a new revision of a personal artifact leads to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Push {
    /// Send it, expecting the organization to still have this revision.
    Send { expected_revision: u64 },
    /// The organization has this content already.
    Unchanged,
    /// It is not sent on its own.
    Held(Held),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Held {
    /// The owner sends it by hand.
    ByHand,
    /// Somebody there changed it.
    Conflict,
}

/// How a push was asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asking {
    /// By a new revision of the personal artifact.
    Itself,
    /// By the owner or an agent.
    ByHand,
    /// By the owner or an agent, over what was changed in the organization.
    Over,
}

impl OrgSync {
    /// What to do with content of this digest.
    pub fn push(&self, sha256: &str, asking: Asking) -> Push {
        match (asking, self.conflict) {
            (Asking::Over, Some(conflict)) => {
                return Push::Send {
                    expected_revision: conflict.org_revision,
                };
            }
            (Asking::Itself, _) if !self.auto_push => return Push::Held(Held::ByHand),
            (_, Some(_)) => return Push::Held(Held::Conflict),
            _ => {}
        }
        if !sha256.is_empty() && sha256 == self.last_pushed_sha256 {
            return Push::Unchanged;
        }
        Push::Send {
            expected_revision: self.last_pushed_revision,
        }
    }

    /// The organization took it as this revision.
    pub fn pushed(&mut self, revision: u64, sha256: &str) {
        self.last_pushed_revision = revision;
        self.last_pushed_sha256 = sha256.to_string();
        self.conflict = None;
        self.failed = None;
    }

    /// The organization has another revision than the one expected.
    pub fn conflicted(&mut self, org_revision: u64) {
        self.conflict = Some(Conflict { org_revision });
        self.failed = None;
    }
}
