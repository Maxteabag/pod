//! What the Host's checks told the user in this chat, or changed in a reply, until the agent itself
//! knows it too.
//!
//! The checks run outside the tool's session, so its own record has none of what they said. Each is
//! written down as unseen in the append that puts it in the chat. The next turn that takes a prompt
//! is told all of them at the head of its own words ([`told::afterthoughts`]), whoever asked for it.
//! They count as seen once that turn's tool has started; a turn whose tool never ran leaves them to
//! the next one, and another attempt of the same turn is told the same again. All of it is in the
//! agent's log, so a Host that starts again tells nothing twice and forgets nothing.
//!
//! A tap may also be left for the agent to say in its next answer. Then it is in no row: only the
//! agent is told of it, and it can be taken back for as long as it was not.

use clarp_kernel::spoken::{Aloud, OFFERED_AGAIN_WITHIN_MS, latest_saying};
use clarp_kernel::told::{Afterthought, Reached};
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
    pub way: Way,
    /// The language it is written in, as it is said aloud (`no`). None: it is not known.
    pub lang: Option<String>,
}

/// How a [`Tap`] is to reach the user.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Way {
    /// As a row of the chat.
    #[default]
    Chat,
    /// As a row, and said aloud in this call in the agent's voice. `again` counts the times it was
    /// said there before without being heard: then its row stands, and only the saying is new.
    Aloud { call_id: String, again: u32 },
    /// As a row, while the voice that holds a live call is given the words to say.
    Voice,
    /// In the agent's own next answer. Nothing is written in the chat.
    NextAnswer,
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
    /// The voice of a live call was given it to say.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    voice: bool,
    /// Set where it is left for the agent to say, and has no row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    left: Option<Left>,
}

/// What the agent is to say in its own answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Left {
    text: String,
    at_ms: i64,
    /// Where the log stood when the agent was last started anew: what was left before that is of a
    /// conversation that is over.
    floor: u64,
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
        self.with_one(One {
            key: key.to_owned(),
            by: by.map(str::to_owned),
            for_agent: for_agent.trim().to_owned(),
            voice: false,
            left: None,
        })
    }

    fn with_one(&self, one: One) -> Self {
        let mut next = self.clone();
        next.waiting.retain(|known| known.key != one.key);
        next.waiting.push(one);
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

    /// Brings a tap to the user the way it is to go: as a quiet row of the Host's, once under its
    /// id, or left for the agent's next answer; and remembers that the agent is to be told. Whether
    /// it may go ahead is looked at here, where no turn can begin in between.
    pub fn tap(&mut self, tap: &Tap, now_ms: i64) -> Result<(Tapped, Outputs), ActorError> {
        let stands = self.row(&tap.id)?.is_some();
        // The lines go into the same append as the row: a tap that is in the chat is said, and one
        // that is said is in the chat. They come after the lines that wait, and one is spoken at a
        // time, so none is said over another.
        let lines = self.lines_of_the_tap(tap, now_ms);
        let said_before = lines
            .first()
            .is_none_or(|line| self.speech.get(&line.id).is_some());
        if tap.way != Way::NextAnswer && stands && said_before {
            return Ok((Tapped::Again, Outputs::default()));
        }
        if tap.waits_for_the_answer && self.answers_the_user()? {
            return Ok((Tapped::Answering, Outputs::default()));
        }
        let left = (tap.way == Way::NextAnswer && !stands).then(|| Left {
            text: tap.text.clone(),
            at_ms: now_ms,
            floor: self.recorder.floor(),
        });
        let unseen = self.afterthoughts.with_one(One {
            key: tap.id.clone(),
            by: Some(tap.by.clone()),
            for_agent: tap.for_agent.trim().to_owned(),
            voice: tap.way == Way::Voice,
            left,
        });
        let mut with = vec![unseen.item(now_ms)?];
        for line in &lines {
            with.push(record_item(kind::LINE, line.id.clone(), line, now_ms)?);
        }
        let mut out = Outputs::default();
        if stands || tap.way == Way::NextAnswer {
            let mut batch = self.recorder.batch();
            for item in with {
                batch.item(item);
            }
            batch.commit()?;
        } else {
            let (written, noted) = self.note_with(&tap.id, (&tap.text, None), with, now_ms)?;
            if !written {
                return Ok((Tapped::Again, noted));
            }
            out = noted;
        }
        self.afterthoughts = unseen;
        for line in &lines {
            self.speech.apply(line);
        }
        out.changed.speech = !lines.is_empty();
        Ok((Tapped::Written, out))
    }

    /// What of a tap is said aloud in its call. Each saying has names of its own.
    fn lines_of_the_tap(&self, tap: &Tap, now_ms: i64) -> Vec<Spoken> {
        let Way::Aloud { call_id, again } = &tap.way else {
            return Vec::new();
        };
        let mut lines = lines_of_written(&tap.id, 0, &tap.text, None, now_ms);
        for line in &mut lines {
            line.call_id = Some(call_id.clone());
            line.lang.clone_from(&tap.lang);
            if *again > 0 {
                line.id = format!("{}-again-{again}", line.id);
            }
        }
        lines
    }

    /// Takes back what was left for the agent to say, where no turn was given it. Answers whether
    /// it was.
    pub fn take_back_tap(&mut self, id: &str, now_ms: i64) -> Result<(bool, Outputs), ActorError> {
        let mut unseen = self.afterthoughts.clone();
        let left = |one: &One| one.key == id && one.left.is_some();
        unseen.waiting.retain(|one| !left(one));
        if unseen == self.afterthoughts {
            return Ok((false, Outputs::default()));
        }
        let mut batch = self.recorder.batch();
        batch.item(unseen.item(now_ms)?);
        batch.commit()?;
        self.afterthoughts = unseen;
        Ok((true, Outputs::default()))
    }

    /// The prompt of a turn after what its agent was not told yet. The words before it in the tool's
    /// session, and its standing instruction, stay as they were: only the new turn's own prompt grows.
    pub(super) fn with_the_afterthoughts(
        &mut self,
        turn: TurnId,
        prompt: String,
        asked: &[&Message],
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
            told.extend(self.afterthought(one, asked, now_ms)?);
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
    /// again is of a conversation that is over. `asked` are the user's words the turn is for: said in
    /// a call, they bring what the phone measured of the clips before them.
    fn afterthought(
        &self,
        one: &One,
        asked: &[&Message],
        now_ms: i64,
    ) -> Result<Option<Afterthought>, ActorError> {
        if let Some(left) = &one.left {
            return Ok(
                (left.floor == self.recorder.floor()).then(|| Afterthought::Said {
                    at_ms: left.at_ms,
                    by: one.by.clone().unwrap_or_default(),
                    text: left.text.clone(),
                    reached: Reached::LeftToSay,
                    for_agent: one.for_agent.clone(),
                }),
            );
        }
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
                reached: self.reached(one, asked, now_ms),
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

    /// How a tap that has a row reached the user, by the receipts of its clips and by what the
    /// phone measured of them.
    fn reached(&self, one: &One, asked: &[&Message], now_ms: i64) -> Reached {
        let lines: Vec<&Spoken> = self.speech.of_reply(&one.key).collect();
        let measured: Vec<&clarp_kernel::fluid::Heard> = asked
            .iter()
            .filter_map(|message| message.fluid.as_ref())
            .flat_map(|fluid| &fluid.heard)
            .collect();
        let mut parts = Vec::new();
        let heard = Aloud::of_all(latest_saying(&lines).into_iter().map(|line| {
            let clip = measured
                .iter()
                .find(|clip| clip.clip_id.is_some() && clip.clip_id == line.clip_id);
            let Some(clip) = clip else {
                // One no app said anything of for so long is offered to none again: it is gone.
                let made_ms = line.claimed_at_ms.unwrap_or(line.queued_at_ms);
                return match Aloud::of(line) {
                    Aloud::Waiting if now_ms - made_ms > OFFERED_AGAIN_WITHIN_MS => Aloud::Cut,
                    known => known,
                };
            };
            parts.push(clip.written());
            match (clip.completed, clip.played_ms) {
                (true, _) => Aloud::Heard,
                (false, 0) => Aloud::NotPlayed,
                (false, _) => Aloud::Cut,
            }
        }));
        match heard {
            Some(heard) => Reached::Call { heard, parts },
            None if one.voice => Reached::Voice,
            None => Reached::Chat,
        }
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
