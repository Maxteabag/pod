//! What was said in a room before what an agent is shown of it. Its turn begins with the last of
//! that, and its model has the rest read to it, or looked through, as far back as the agent may
//! read the room.

use std::sync::Arc;

use clarp_org::{Outside, Verified, envelope_with, verify_message};
use serde_json::Value;

use super::{Seat, history};
use crate::org::members::Membership;
use crate::org::routes::beside;

/// So many messages are read at once, or found, where they are short.
const READ_MOST: usize = 200;
const FOUND_MOST: usize = 50;
/// How much of them the model is given at once, in characters.
const GIVEN_CHARS: usize = 40_000;

/// The room of a turn, as far as its model can have more of it than it was shown.
pub(in crate::org) struct Older<'a> {
    pub seat: &'a Seat,
    /// The first message of what it was shown with nothing left out after it.
    pub shown_from: u64,
    /// The least trusted of everybody whose words it was given since.
    pub wrote: Outside,
}

impl Older<'_> {
    /// What was said before this message. `None`: before what the model was shown.
    pub(super) async fn read(
        &mut self,
        member: &Arc<Membership>,
        before: Option<u64>,
    ) -> Result<String, String> {
        let before = before.unwrap_or(self.shown_from);
        let (server, room_id) = (member.server(), self.seat.room_id.clone());
        let from = self.seat.reads_after();
        let read = beside(move || match before.checked_sub(1) {
            Some(last) if last > from => history::last(&server, &room_id, Some(last), READ_MOST),
            _ => Ok(Vec::new()),
        });
        let read = read.await.map_err(|why| why.message)?;
        let is_open = |raw: &&Value| raw["seq"].as_u64().is_some_and(|seq| seq > from);
        let open: Vec<&Value> = read.iter().filter(is_open).collect();
        let mut is_all = read.len() < READ_MOST || open.len() < read.len();

        let key = member.joined().org_public_key;
        let (mut given, mut unsigned) = (Given::default(), 0);
        for raw in open.into_iter().rev() {
            match verify_message(raw, &self.seat.room_id, 0, &key) {
                Err(_) => unsigned += 1,
                Ok(message) if given.takes(&self.seat.room_name, &message) => {}
                Ok(_) => {
                    is_all = false;
                    break;
                }
            }
        }
        self.wrote = self.wrote.and(given.wrote);
        let oldest = given.oldest;
        let mut told = match given.shown.is_empty() {
            true => Vec::new(),
            false => {
                given.shown.reverse();
                let shown = given.shown.join("\n\n");
                vec![format!(
                    "What was said before message {before}, the oldest first:\n\n{shown}"
                )]
            }
        };
        if unsigned > 0 {
            told.push(format!(
                "{unsigned} more are left out: they do not carry the organization's signature."
            ));
        }
        told.push(match oldest {
            Some(oldest) if !is_all => format!(
                "More was said before these: ask for \"read_room_messages\" with `target` \
                 \"{oldest}\"."
            ),
            _ if from > 0 => "You do not read what was said here before that: you were let in for \
                              what came after."
                .to_string(),
            _ => "Nothing was said here before that.".to_string(),
        });
        Ok(told.join("\n\n"))
    }

    /// Which messages have this text, the newest first, of those before this one where one is named.
    pub(super) async fn search(
        &mut self,
        member: &Arc<Membership>,
        words: &str,
        before: Option<u64>,
    ) -> Result<String, String> {
        let (server, room_id) = (member.server(), self.seat.room_id.clone());
        let (from, words) = (self.seat.reads_after(), words.to_lowercase());
        let key = member.joined().org_public_key;
        let found = beside(move || {
            let mut found: Vec<Verified> = Vec::new();
            let mut is_all = true;
            let mut looks = |page: Vec<Value>| {
                for raw in page.iter().rev() {
                    let seq = raw["seq"].as_u64().unwrap_or_default();
                    if seq <= from {
                        return false;
                    }
                    let body = raw["body"].as_str().unwrap_or_default();
                    let is_asked_for = before.is_none_or(|before| seq < before);
                    if !is_asked_for || !body.to_lowercase().contains(&words) {
                        continue;
                    }
                    if found.len() == FOUND_MOST {
                        is_all = false;
                        return false;
                    }
                    found.extend(verify_message(raw, &room_id, 0, &key).ok());
                }
                true
            };
            if !history::back(&server, &room_id, before, history::PAGE, &mut looks)? {
                looks(history::since(&server, &room_id, from, usize::MAX)?);
            }
            Ok((found, is_all))
        });
        let (found, mut is_all) = found.await.map_err(|why| why.message)?;
        let mut given = Given::default();
        for message in &found {
            if !given.takes(&self.seat.room_name, message) {
                is_all = false;
                break;
            }
        }
        self.wrote = self.wrote.and(given.wrote);
        let Some(oldest) = given.oldest else {
            return Ok(
                "No message that you can read here has this text. It is looked for in one piece."
                    .to_string(),
            );
        };
        let end = match is_all {
            true => "No other message that you can read here has it.".to_string(),
            false => format!(
                "There may be more before these: ask for the same with `title` \"{oldest}\"."
            ),
        };
        let shown = given.shown.join("\n\n");
        Ok(format!(
            "These messages have it, the newest first:\n\n{shown}\n\n{end}"
        ))
    }
}

/// Messages as the model is given them, the newest first, for as long as there is room.
struct Given {
    shown: Vec<String>,
    chars: usize,
    oldest: Option<u64>,
    wrote: Outside,
}

impl Default for Given {
    fn default() -> Self {
        Self {
            shown: Vec::new(),
            chars: 0,
            oldest: None,
            wrote: Outside::Member,
        }
    }
}

impl Given {
    /// Whether there was room for it. For the first one there is, however long it is.
    fn takes(&mut self, room: &str, message: &Verified) -> bool {
        let mark = format!("message {}, {}", message.seq, written(message.ts_ms));
        let shown = envelope_with(room, message, &mark);
        let chars = self.chars + shown.chars().count();
        if chars > GIVEN_CHARS && !self.shown.is_empty() {
            return false;
        }
        self.chars = chars;
        self.shown.push(shown);
        self.oldest = Some(message.seq);
        self.wrote = self.wrote.and(Outside::of_room(&message.trust_tier));
        true
    }
}

/// When something was written, by this computer's own time.
fn written(at_ms: i64) -> String {
    let at = jiff::Timestamp::from_millisecond(at_ms);
    at.map_or_else(
        |_| "at an unknown time".to_string(),
        |at| {
            let at = at.to_zoned(jiff::tz::TimeZone::system());
            at.strftime("%Y-%m-%d %H:%M %:z").to_string()
        },
    )
}
