//! A card in words of the Host's own, in both languages that it speaks.
//!
//! Its user reads it in the language of their app. What the agent that asked is told of it, with
//! the answer, is another text: the ids and the commands that it needs are no use to the user, and
//! a name on the user's side may be one that others chose.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Ask, CONTEXT_MOST, Decision, LABEL_MOST, QUESTION_MOST, decision_text};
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

/// What such a card says to its user where it is told elsewhere than on the card itself: in a
/// notification, aloud in a call, by a model that writes to them. That goes through somebody
/// else's service. It names people, and never how they are reached.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ByName {
    pub question: Said,
    pub context: Said,
}

/// What of such a card stays with the message that tells its agent how it was answered: what was
/// asked, for the one who was asked, as it is told elsewhere ([`ByName`]).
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

impl Decision {
    /// The question and what stood beside it, as the agent is told of them. What stands beside a
    /// question of the Host's own is for the user alone. Of one that came here with its agent the
    /// words for agents did not come along: it is told by its title.
    pub(super) fn as_told(&self) -> (&str, &str) {
        match (&self.for_agent, &self.said) {
            (Some(told), _) => (&told.question, &told.context),
            (None, Some(said)) => (&said.title.en, ""),
            (None, None) if self.by_host => (&self.question, ""),
            (None, None) => (&self.question, &self.context),
        }
    }

    /// What was asked in the Host's own words, and what stands beside it, as it is told elsewhere
    /// than on the card. One that came here with its agent does not say which of its words tell
    /// how somebody is reached: it is told by its title.
    pub fn told_by_name(&self) -> Option<ByName> {
        let said = self.said.as_ref()?;
        let (question, context) = match (&self.by_name, &self.for_agent) {
            (Some(told), _) => return Some(told.clone()),
            (None, Some(_)) => (&said.question, said.context.clone()),
            (None, None) => (&said.title, Said::default()),
        };
        Some(ByName {
            question: question.clone(),
            context,
        })
    }

    /// What was asked in the Host's own words, for the message that tells the agent of the answer
    /// by the ids: whoever answered reads there what they were asked.
    pub fn was_asked(&self) -> Option<Box<WasAsked>> {
        let said = self.said.as_ref()?;
        Some(Box::new(WasAsked {
            key: said.key.clone(),
            params: said.params.clone(),
            title: said.title.clone(),
            question: self.told_by_name()?.question,
        }))
    }

    /// The request as agents read it, where its user reads it in the Host's own words: those name
    /// people, and how each of them is reached. `None`: both read the same.
    pub(in crate::artifacts) fn for_agents(&self) -> Option<Self> {
        if self.for_agent.is_none() && self.said.is_none() && !self.by_host {
            return None;
        }
        let (question, context) = self.as_told();
        Some(Self {
            question: question.to_string(),
            context: context.to_string(),
            said: None,
            ..self.clone()
        })
    }

    /// The request as it is read by what tells its user of it. `None`: as it stands.
    pub(in crate::artifacts) fn for_narrators(&self) -> Option<Self> {
        let Some(told) = self.told_by_name() else {
            return self.for_agents();
        };
        Some(Self {
            question: told.question.en,
            context: told.context.en,
            said: None,
            ..self.clone()
        })
    }
}
