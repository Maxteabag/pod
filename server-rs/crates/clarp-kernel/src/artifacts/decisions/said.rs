//! A card in words of the Host's own, in both languages that it speaks.
//!
//! Its user reads it in the language of their app. What the agent that asked is told of it, with
//! the answer, is another text: the ids and the commands that it needs are no use to the user, and
//! a name on the user's side may be one that others chose.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Ask, CONTEXT_MOST, LABEL_MOST, QUESTION_MOST, decision_text};
use crate::artifacts::Refused;
use crate::turn_error::Said;

/// What stands on the card.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CardSaid {
    /// What kind of a card it is, for an app that has words of its own for that.
    pub key: String,
    /// What is filled into those: names alone.
    pub params: Value,
    pub title: Said,
    pub question: Said,
    pub context: Said,
    pub yes_label: Said,
    pub no_label: Said,
}

/// The same for the agent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForAgent {
    pub question: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub context: String,
}

/// What of such a card stays with the message that tells its agent how it was answered: what was
/// asked, for the one who was asked. It names people, and never how they are reached.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WasAsked {
    pub key: String,
    pub params: Value,
    pub title: Said,
    pub question: Said,
}

impl CardSaid {
    /// The request that is made with this card. An app that knows nothing of `said` shows the
    /// English of it.
    pub fn ask(self, for_agent: ForAgent) -> Ask {
        Ask {
            title: self.title.en.clone(),
            question: json!(self.question.en),
            context: json!(self.context.en),
            yes_label: json!(self.yes_label.en),
            no_label: json!(self.no_label.en),
            said: Some(self),
            for_agent: Some(for_agent),
            ..Ask::default()
        }
    }

    /// Every text of it as a card carries one, in either language.
    pub(super) fn checked(&self) -> Result<Self, Refused> {
        let text = |said: &Said, field: &str, limit: usize, required: bool| {
            let checked = |text: &str| decision_text(&json!(text), field, limit, required);
            Ok::<_, Refused>(Said::new(checked(&said.en)?, checked(&said.nb)?))
        };
        Ok(Self {
            key: self.key.clone(),
            params: self.params.clone(),
            title: text(&self.title, "decision title", QUESTION_MOST, true)?,
            question: text(&self.question, "decision question", QUESTION_MOST, true)?,
            context: text(&self.context, "decision context", CONTEXT_MOST, false)?,
            yes_label: text(&self.yes_label, "decision label", LABEL_MOST, true)?,
            no_label: text(&self.no_label, "decision label", LABEL_MOST, true)?,
        })
    }
}
