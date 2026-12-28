//! What the Host's checks told the user in this chat, or changed in a reply, until the agent itself
//! knows it too.
//!
//! The checks run outside the tool's session, so its own record has none of what they said. Each is
//! written down as unseen in the append that puts it in the chat. The next turn that takes a prompt
//! is told all of them at the head of its own words ([`told::afterthoughts`]), whoever asked for it.
//! They count as seen once that turn's tool has started; a turn whose tool never ran leaves them to
//! the next one, and another attempt of the same turn is told the same again. All of it is in the
//! agent's log, so a Host that starts again tells nothing twice and forgets nothing.

use clarp_kernel::told::Afterthought;
use serde::{Deserialize, Serialize};

use super::*;

/// A tap of the Host's checks on its way into the chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tap {
    /// The row it is written under, once.
    pub id: String,
    /// The check that found it, by its word.
    pub by: String,
    pub text: String,
    /// What only the agent is told, with the tap: in no row, line or notice.
    pub for_agent: String,
    /// It does not go ahead of an answer that is on its way.
    pub waits_for_the_answer: bool,
    /// The call it is said aloud in, in the agent's voice, besides being written.
    pub aloud_in: Option<String>,
    /// The language it is written in, as it is then said (`no`). None: it is not known.
    pub lang: Option<String>,
}

/// What became of a [`Tap`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tapped {
    Written,
    /// The chat has it already, or it has no words.
    Again,
    /// The agent answers the user now ([`Actor::answers_the_user`]). Nothing was written.
    Answering,
}

/// One thing the agent has not been told: the key of its item, the check that wrote it, where
/// that is a row of its own, and what that told the agent alone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct One {
    key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    by: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    for_agent: String,
}

/// What a turn's prompt was given.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Given {
    turn: u64,
    items: Vec<One>,
    /// The turn's tool started with it.
    #[serde(default)]
    ran: bool,
}

/// What the agent has not been told, as the log has it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Unseen {
    waiting: Vec<One>,
    #[serde(skip_serializing_if = "Option::is_none")]
    given: Option<Given>,
}

impl Unseen {
    /// The same with one more. A reply that was edited twice is told once, as it reads now.
    pub(super) fn with(&self, key: &str, by: Option<&str>, for_agent: &str) -> Self {
        let mut next = self.clone();
        next.waiting.retain(|one| one.key != key);
        next.waiting.push(One {
            key: key.to_owned(),
            by: by.map(str::to_owned),
            for_agent: for_agent.trim().to_owned(),
        });
        next
    }

    /// The same once the prompt of this turn holds all there is to tell it.
    fn given_to(&self, turn: TurnId) -> Self {
        let mut items = match &self.given {
            Some(given) if given.turn == turn.0 || !given.ran => given.items.clone(),
            _ => Vec::new(),
        };
        items.retain(|one| self.waiting.iter().all(|newer| newer.key != one.key));
        items.extend(self.waiting.iter().cloned());
        let ran = matches!(&self.given, Some(given) if given.turn == turn.0 && given.ran)
            && self.waiting.is_empty();
        Self {
            waiting: Vec::new(),
            given: (!items.is_empty()).then_some(Given {
                turn: turn.0,
                items,
                ran,
            }),
        }
    }

    /// The tool of this turn started: what its prompt held is seen. The item goes into the append
    /// that says the turn started.
    pub(super) fn ran(&mut self, turn: TurnId, t: i64) -> Result<Option<NewItem>, ActorError> {
        let Some(given) = self
            .given
            .as_mut()
            .filter(|given| given.turn == turn.0 && !given.ran)
        else {
            return Ok(None);
        };
        given.ran = true;
        self.item(t).map(Some)
    }

    pub(super) fn item(&self, now_ms: i64) -> Result<NewItem, ActorError> {
        let key = kind::AFTERTHOUGHTS_KEY.to_owned();
        record_item(kind::AFTERTHOUGHTS, key, self, now_ms)
    }
}

impl Actor {
    /// Takes up what the agent was not told yet, when the actor is opened.
    pub(super) fn read_afterthoughts(&mut self) -> Result<(), ActorError> {
        if let Some(item) = self.recorder.log().find(kind::AFTERTHOUGHTS_KEY)? {
            self.afterthoughts = serde_json::from_slice(&item.body)
                .map_err(|error| ActorError::Corrupt(format!("log item {}: {error}", item.seq)))?;
        }
        Ok(())
    }

    /// Whether an answer to the user is on its way: a turn that is theirs runs or waits for its next
    /// attempt, their message waits behind another's turn, or the front desk is about to answer them. A turn that works
    /// for another agent, unseen in the chat, is none.
    pub fn answers_the_user(&self) -> Result<bool, ActorError> {
        if !self.undecided.is_empty() {
            return Ok(true);
        }
        let agent = self.recorder.agent();
        let Some(live) = agent.live() else {
            return Ok(false);
        };
        let waits = agent.waiting().any(|queued| queued.origin.is_user_send());
        Ok(waits || self.audience_of(live.id())? == clarp_kernel::coordination::USER)
    }

    /// Writes a tap into the conversation as a quiet row of the Host's, once under its id, and
    /// remembers that the agent is to be told. Whether it may go ahead is looked at here, where no
    /// turn can begin in between.
    pub fn tap(&mut self, tap: &Tap, now_ms: i64) -> Result<(Tapped, Outputs), ActorError> {
        if self.row(&tap.id)?.is_some() {
            return Ok((Tapped::Again, Outputs::default()));
        }
        if tap.waits_for_the_answer && self.answers_the_user()? {
            return Ok((Tapped::Answering, Outputs::default()));
        }
        let unseen = self
            .afterthoughts
            .with(&tap.id, Some(&tap.by), &tap.for_agent);
        // The lines go into the same append as the row: a tap that is in the chat is said, and one
        // that is said is in the chat. They come after the lines that wait, and one is spoken at a
        // time, so none is said over another.
        let mut lines = Vec::new();
        if let Some(call_id) = &tap.aloud_in {
            lines = lines_of_written(&tap.id, 0, &tap.text, None, now_ms);
            for line in &mut lines {
                line.call_id = Some(call_id.clone());
                line.lang.clone_from(&tap.lang);
            }
        }
        let mut with = vec![unseen.item(now_ms)?];
        for line in &lines {
            with.push(record_item(kind::LINE, line.id.clone(), line, now_ms)?);
        }
        let (written, mut out) = self.note_with(&tap.id, &tap.text, with, now_ms)?;
        if !written {
            return Ok((Tapped::Again, out));
        }
        self.afterthoughts = unseen;
        for line in &lines {
            self.speech.apply(line);
        }
        out.changed.speech = !lines.is_empty();
        Ok((Tapped::Written, out))
    }

    /// The prompt of a turn after what its agent was not told yet. The words before it in the tool's
    /// session, and its standing instruction, stay as they were: only the new turn's own prompt grows.
    pub(super) fn with_the_afterthoughts(
        &mut self,
        turn: TurnId,
        prompt: String,
        now_ms: i64,
    ) -> Result<String, ActorError> {
        // A tool reads a prompt that begins so as a command of its own, which it is only as the
        // whole prompt: the next turn is told instead.
        if prompt.trim_start().starts_with('/') {
            return Ok(prompt);
        }
        let next = self.afterthoughts.given_to(turn);
        let mut told = Vec::new();
        // A turn that ran before this one has what it was given, and is no turn of now.
        for one in next.given.iter().flat_map(|given| &given.items) {
            told.extend(self.afterthought(one)?);
        }
        let Some(block) = told::afterthoughts(told, now_ms) else {
            return Ok(prompt);
        };
        if next != self.afterthoughts {
            let mut batch = self.recorder.batch();
            batch.item(next.item(now_ms)?);
            batch.commit()?;
            self.afterthoughts = next;
        }
        Ok(clarp_kernel::chat_view::prompt_with_reminder(
            &prompt, &block,
        ))
    }

    /// One afterthought as the user reads it now. What was said before the agent was last started
    /// again is of a conversation that is over.
    fn afterthought(&self, one: &One) -> Result<Option<Afterthought>, ActorError> {
        let Some(item) = self.recorder.log().find(&one.key)? else {
            return Ok(None);
        };
        if item.seq <= self.recorder.floor() {
            return Ok(None);
        }
        let entry = Entry::from_item(&item)
            .map_err(|error| ActorError::Corrupt(format!("log item {}: {error}", item.seq)))?;
        Ok(match entry {
            Some(Entry::Notice(notice)) => Some(Afterthought::Said {
                at_ms: item.ts_ms,
                by: one.by.clone().unwrap_or_default(),
                text: notice.text,
                for_agent: one.for_agent.clone(),
            }),
            Some(Entry::Edit(edit)) => Some(Afterthought::Edited {
                at_ms: edit.edited_at_ms,
                reason: edit
                    .history
                    .last()
                    .map(|was| was.reason.clone())
                    .unwrap_or_default(),
                text: edit.text,
                for_agent: one.for_agent.clone(),
            }),
            _ => None,
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn told(unseen: &Unseen) -> Vec<&str> {
        let given = unseen.given.iter().flat_map(|given| &given.items);
        given.map(|one| one.key.as_str()).collect()
    }

    /// Told until a tool has started with it, and never after.
    #[test]
    fn what_a_turn_was_given_is_seen_once_its_tool_started_and_no_sooner() {
        let mut unseen = Unseen::default().with("a", Some("second_thought"), "");
        unseen = unseen.with("b", None, "");
        // Its tool never started: the next turn is told, with what came since.
        unseen = unseen.given_to(TurnId(2)).with("c", None, "");
        assert_eq!(told(&unseen), ["a", "b"]);
        unseen = unseen.given_to(TurnId(3));
        assert_eq!(told(&unseen), ["a", "b", "c"]);
        assert!(unseen.ran(TurnId(2), 1).unwrap().is_none());
        assert!(unseen.ran(TurnId(3), 1).unwrap().is_some());
        assert!(unseen.ran(TurnId(3), 2).unwrap().is_none());
        // Another attempt of that turn is told the same; the turn after it nothing.
        assert_eq!(unseen.given_to(TurnId(3)), unseen);
        assert_eq!(unseen.given_to(TurnId(4)), Unseen::default());
    }

    /// The record is read back as it was written, also by a Host that knows more of it.
    #[test]
    fn the_record_outlives_the_process_and_a_newer_host() {
        let unseen = Unseen::default().with("a", Some("lingering"), "see /srv/a");
        let unseen = unseen.given_to(TurnId(2)).with("b", None, "");
        let item = unseen.item(5).unwrap();
        assert_eq!(
            serde_json::from_slice::<Unseen>(&item.body).unwrap(),
            unseen
        );
        let newer = br#"{"waiting": [{"key": "a", "since": 1}], "more": {}}"#;
        let read: Unseen = serde_json::from_slice(newer).unwrap();
        assert_eq!(read, Unseen::default().with("a", None, ""));
    }

    /// A reply that was edited twice is told once.
    #[test]
    fn the_same_row_is_told_once() {
        let unseen = Unseen::default().with("a", None, "").with("b", None, "");
        let unseen = unseen.given_to(TurnId(2)).with("a", None, "");
        assert_eq!(told(&unseen.given_to(TurnId(3))), ["b", "a"]);
    }
}
