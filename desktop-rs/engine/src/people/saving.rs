//! What stands in a chat is kept as an artifact of the member's own. It is a
//! copy: nobody else can read it until the member says who, and it says
//! nothing of the chat that it came from.

use clarp_core::chat_key::ChatKey;
use clarp_core::org_client::OrgPublishArtifact;
use clarp_core::text::{derive_artifact_summary, derive_artifact_title};
use clarp_core::tr;

use super::account::nothing_to_change;
use super::{People, PeopleChange};

// i18n-screen: chat

/// What became of words that the member wanted to keep.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedWords {
    pub chat: ChatKey,
    pub row: String,
    /// The artifact's ID in the chat's organization, or why there is none.
    pub artifact: Result<String, String>,
}

pub(super) fn another() -> String {
    uuid::Uuid::new_v4().to_string()
}

impl People {
    /// Whether the organization of the chat keeps copies that the member can
    /// share later. Until it has said what it can do, it is asked.
    pub fn keeps_copies(&self, chat: &ChatKey) -> bool {
        self.find(chat).is_some_and(|(at, _)| !self.orgs[at].told || self.orgs[at].abilities.artifact_refs)
    }

    /// Keeps `text`, which stands in `row` of the chat or was made of that.
    /// What becomes of it arrives as [`PeopleChange::Saved`].
    pub fn save_words(&mut self, chat: &ChatKey, row: &str, text: &str) {
        let Some((at, _)) = self.find(chat).filter(|_| !text.trim().is_empty()) else { return };
        let copy = OrgPublishArtifact {
            // i18n: fallback title when saving a teammate's message as an artifact
            title: derive_artifact_title(text, &tr!("Saved message")),
            summary: derive_artifact_summary(text),
            kind: "document".into(),
            content_type: "text/markdown".into(),
            content: text.to_owned(),
            scope: "private".into(),
            turn: self.keeping.clone(),
            ..OrgPublishArtifact::default()
        };
        let saved = {
            let (chat, row) = (chat.clone(), row.to_owned());
            move |artifact| PeopleChange::Saved(SavedWords { chat: chat.clone(), row: row.clone(), artifact })
        };
        let told = saved.clone();
        let asked = self.ask(at, |client| async move { client.make_artifact(&copy).await }, move |people, _, answer| {
            if answer.is_ok() {
                people.keeping = another();
            }
            people.tell(told(answer.map_err(|failure| failure.sentence())));
        });
        if !asked {
            self.tell(saved(Err(nothing_to_change(self.orgs[at].link))));
        }
    }
}
