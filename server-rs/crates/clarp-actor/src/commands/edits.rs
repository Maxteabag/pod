//! The agent's last reply, corrected in place before its user saw it.
//!
//! Whether the user may know a reply already is asked in two places, and either can say so. Here
//! is what this agent's own log knows: a newer message, words that were said aloud, a call. What
//! was opened on a screen is the Host's to say. All of it is looked at again as the edit is
//! written, so nothing that came meanwhile is missed.

use clarp_kernel::conversation::{Edit, Replaced};

use super::super::*;

/// A reply that can still be corrected in place, as far as the agent's own log knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Correctable {
    pub id: String,
    /// The reply as it reads now.
    pub text: String,
    /// When it was written.
    pub written_at_ms: i64,
}

/// How a reply is to read instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Correction {
    /// The reply it was made for.
    pub reply: String,
    pub text: String,
    /// Why, in short: kept with the version it replaces.
    pub reason: String,
}

impl Actor {
    /// The reply the turn ended with, while the conversation still stands at it and nothing here
    /// says that its user may know it. Whatever is not known counts as known to the user: `None`.
    pub fn correctable(&self, turn: TurnId) -> Result<Option<Correctable>, ActorError> {
        let agent = self.recorder.agent();
        let Some(last) = agent.last().filter(|last| last.id == turn) else {
            return Ok(None);
        };
        // What the user asked the Oracle is answered aloud by its voice.
        if last.outcome != Outcome::Completed || !last.origin.is_user() {
            return Ok(None);
        }
        let busy = agent.live().is_some() || agent.waiting().next().is_some();
        if busy || self.fork_runs() || self.lingers() || self.require_here().is_err() {
            return Ok(None);
        }
        if self.message_of(last)?.in_call() {
            return Ok(None);
        }
        let Some(end) = self.turn_end(turn.0)? else {
            return Ok(None);
        };
        let Some(written) = self.recorder.log().find(&end.closes)? else {
            return Ok(None);
        };
        let Some(row) = self.row(&end.closes)? else {
            return Ok(None);
        };
        let written_at_ms = row.ts_ms;
        let Entry::Reply(reply) = row.entry else {
            return Ok(None);
        };
        if row.commentary || row.coordination.is_some() || reply.text.trim().is_empty() {
            return Ok(None);
        }
        // A line that was spoken may have been heard, also where no app said so, and its clip
        // would go on saying the first version.
        let spoken = |line: &Spoken| line.state != LineState::Dropped;
        if self.speech.of_reply(&reply.id).any(spoken)
            || self.chat_went_on_after(written.seq * REVISION_STEP)?
        {
            return Ok(None);
        }
        Ok(Some(Correctable {
            id: reply.id,
            text: reply.text,
            written_at_ms,
        }))
    }

    /// Lets the reply the turn ended with read otherwise, while it is [`Actor::correctable`].
    /// The version it had is kept with the reason, and the reply's own item is not touched.
    /// Answers whether it was written.
    pub fn edit_reply(
        &mut self,
        turn: TurnId,
        correction: &Correction,
        now_ms: i64,
    ) -> Result<(bool, Outputs), ActorError> {
        let text = correction.text.trim();
        let before = self
            .correctable(turn)?
            .filter(|before| before.id == correction.reply)
            .filter(|before| !text.is_empty() && before.text.trim() != text);
        let Some(before) = before else {
            return Ok((false, Outputs::default()));
        };
        let mut history = self
            .edit_of(&before.id)?
            .map(|edit| edit.history)
            .unwrap_or_default();
        history.push(Replaced {
            text: before.text,
            edited_at_ms: now_ms,
            reason: correction.reason.trim().to_string(),
        });
        let edit = Entry::Edit(Edit {
            id: Edit::id_of(&before.id),
            turn: turn.0,
            reply: before.id,
            text: text.to_string(),
            edited_at_ms: now_ms,
            history,
        });
        let mut batch = self.recorder.batch();
        batch.item(written(&edit, now_ms)?);
        batch.commit()?;
        self.unstored_changes = 0;
        let out = Outputs {
            changed: Changed {
                conversation: true,
                ..Changed::default()
            },
            ..Outputs::default()
        };
        Ok((true, out))
    }

    fn edit_of(&self, reply: &str) -> Result<Option<Edit>, ActorError> {
        let Some(stored) = self.recorder.log().find(&Edit::id_of(reply))? else {
            return Ok(None);
        };
        match Entry::from_item(&stored) {
            Ok(Some(Entry::Edit(edit))) => Ok(Some(edit)),
            Ok(_) => Ok(None),
            Err(error) => Err(ActorError::Corrupt(format!(
                "the edit of {reply} cannot be read: {error}"
            ))),
        }
    }

    /// The prompt of a turn that follows a reply that was edited, with what its user reads: the
    /// tool's own record has only the words it wrote. An edit is only written while its turn is
    /// the last one, so the turn right after is the one to tell, whoever asked for it.
    pub(crate) fn told_of_an_edit(&self, prompt: String) -> Result<String, ActorError> {
        let Some(last) = self.recorder.agent().last() else {
            return Ok(prompt);
        };
        let Some(end) = self.turn_end(last.id.0)? else {
            return Ok(prompt);
        };
        Ok(match self.edit_of(&end.closes)? {
            Some(edit) => {
                let why = edit.history.last().map_or("", |was| was.reason.as_str());
                told::edited(&prompt, &edit.text, why)
            }
            None => prompt,
        })
    }
}
