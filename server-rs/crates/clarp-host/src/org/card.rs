//! A card in an agent's chat that is for its owner to read.
//!
//! What others in an organization wrote, and what came of it, is told to no agent as a word of its
//! own. So such a card has two sides, like any artifact that others had a part in
//! ([`clarp_kernel::artifacts::shared`]): the owner reads what it is about, and the agent in whose
//! chat it is reads that there is such a card, in words of this computer's own.

use clarp_kernel::artifacts::history::Author;
use clarp_kernel::artifacts::shared::{Arrival, Linked, Says};
use clarp_kernel::artifacts::{New, Why};
use serde_json::Value;

use crate::agent::Unavailable;
use crate::fleet::Member;
use crate::library::Want;

pub(super) struct Card {
    /// What the agent reads.
    pub neutral: Says,
    /// What its owner reads.
    pub owners: Says,
    /// Who wrote what the owner reads.
    pub by: Author,
    /// What is told once, however often that is tried, is known by this name. Empty: it has none.
    pub once: String,
}

impl Card {
    /// Puts it into this agent's chat, where it is not there yet.
    pub(super) async fn put(self, agent: &Member) -> Result<(), String> {
        let asked = |why: Unavailable| why.0;
        let new = New {
            kind: self.neutral.kind.clone(),
            title: self.neutral.title.clone(),
            summary: self.neutral.summary.clone(),
            status: "ready".to_owned(),
            reference_id: self.once.clone(),
            payload: Some(Value::Object(self.neutral.payload.clone())),
            ..New::default()
        };
        let want = Want::Create {
            new,
            by: self.by.clone(),
            taken_elsewhere: false,
            live_elsewhere: false,
        };
        let made = agent.agent.artifact(want).await.map_err(asked)?;
        let artifact_id = match made {
            Ok(made) => made.artifact["artifact_id"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            // It was told before. Where the Host was stopped in the middle of that, its owner has
            // nothing to read on it yet.
            Err(why) if why.why == Why::Integrity => match self.half_told(agent) {
                Some(artifact_id) => artifact_id,
                None => return Ok(()),
            },
            Err(why) => return Err(why.message),
        };
        let owners = Arrival {
            says: self.owners,
            org: None,
            others: true,
            author: self.by,
            made_at: None,
            restored_from: None,
        };
        let linked = Linked {
            arrivals: vec![owners],
            ..Linked::default()
        };
        let want = Want::Linked {
            artifact_id,
            linked: Box::new(linked),
            texts: Vec::new(),
        };
        let shown = agent.agent.artifact(want).await.map_err(asked)?;
        shown.map(|_| ()).map_err(|why| why.message)
    }

    fn half_told(&self, agent: &Member) -> Option<String> {
        let view = agent.agent.view();
        let mut all = view.books.artifacts.artifacts();
        let told = all.find(|known| {
            known.reference_id == self.once
                && known.kind == self.neutral.kind
                && known.deleted_at.is_none()
        });
        told.filter(|known| known.there.is_none())
            .map(|known| known.artifact_id.clone())
    }
}
