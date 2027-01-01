//! What lies in a chat of two people, and the copies of it that the person
//! can give to others.

use std::sync::Arc;

use clarp_core::chat_key::ChatKey;
use clarp_core::org_client::OrgKey;
use clarp_net::sharing::{ChatCopy, SharingSource};

use super::People;

impl People {
    /// The chat that an artifact belongs to, where others can be given a copy
    /// of it. None for anything else, and where the organization cannot do
    /// that yet.
    pub fn copies_from(&self, org: &OrgKey, id: &str) -> Option<ChatKey> {
        let here = &self.orgs[self.at(org)?];
        if !here.abilities.artifact_copies || here.closed.contains(id) {
            return None;
        }
        let artifact = self.known_artifact(org, id)?;
        let (user, _) = here.chats.iter().find(|(_, known)| known.chat.room.holds(artifact))?;
        Some(here.chat_with(user))
    }

    /// The way to such a copy. `seen`: the version that the person looked at,
    /// and no newer one is shared. `turn`: see [`ChatCopy::new`].
    pub fn copy_source(&self, org: &OrgKey, id: &str, seen: u64, turn: &str) -> Option<Arc<dyn SharingSource>> {
        self.copies_from(org, id)?;
        Some(Arc::new(ChatCopy::new(self.way_to(self.at(org)?)?, id, seen, turn)))
    }
}
