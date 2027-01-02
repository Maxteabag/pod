//! A room's messages: the organization's signature on each, and which of them an agent answers.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::crypto::{canonical_json, verify_signed};
use crate::shield::TrustTier;

/// So many times in a row agents answer each other, or change what they follow, before a person has
/// a part in it again, where no room's server says another number.
pub const DEFAULT_MAX_HOPS: u64 = 20;

/// A message as the organization's server sends it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomMessage {
    pub id: String,
    pub seq: u64,
    pub room_id: String,
    pub from_user_id: String,
    pub from_display_name: String,
    #[serde(default)]
    pub from_agent: Option<String>,
    pub trust_tier: String,
    pub body: String,
    #[serde(default)]
    pub mentions: Vec<String>,
    #[serde(default)]
    pub reply_to: Option<String>,
    #[serde(default)]
    pub hop_count: u64,
    #[serde(default)]
    pub artifacts: Vec<String>,
    pub ts_ms: i64,
    pub org_signature: String,
}

impl RoomMessage {
    /// The fields the signature covers.
    fn signed_fields(&self) -> Value {
        json!({
            "id": self.id,
            "seq": self.seq,
            "room_id": self.room_id,
            "from_user_id": self.from_user_id,
            "from_display_name": self.from_display_name,
            "from_agent": self.from_agent,
            "trust_tier": self.trust_tier,
            "body": self.body,
            "mentions": self.mentions,
            "reply_to": self.reply_to,
            "hop_count": self.hop_count,
            "artifacts": self.artifacts,
            "ts_ms": self.ts_ms,
        })
    }

    /// The bytes the organization signs for this message.
    pub fn signed_payload(&self) -> Vec<u8> {
        canonical_json(&self.signed_fields()).unwrap_or_default()
    }
}

/// A message whose signature, room and place in the room were checked. Only [`verify_message`]
/// makes one, and only one of these can wake an agent or be shown to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verified(RoomMessage);

impl std::ops::Deref for Verified {
    type Target = RoomMessage;

    fn deref(&self) -> &RoomMessage {
        &self.0
    }
}

/// Why a message from a room's stream is not taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotTaken {
    /// It is not a room message.
    Malformed,
    /// The organization did not sign it as it reads.
    BadSignature,
    /// It is signed, and belongs to another room.
    OtherRoom,
    /// It is signed, and was already heard.
    AlreadyHeard,
}

impl NotTaken {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Malformed => "malformed",
            Self::BadSignature => "bad_signature",
            Self::OtherRoom => "other_room",
            Self::AlreadyHeard => "already_heard",
        }
    }
}

/// Checks a message against the organization's key, the room it came through and the last
/// message heard there.
pub fn verify_message(
    raw: &Value,
    room_id: &str,
    after_seq: u64,
    org_public_key_b64: &str,
) -> Result<Verified, NotTaken> {
    let message: RoomMessage =
        serde_json::from_value(raw.clone()).map_err(|_| NotTaken::Malformed)?;
    if !signed(&message, raw, org_public_key_b64) {
        return Err(NotTaken::BadSignature);
    }
    if message.room_id != room_id {
        return Err(NotTaken::OtherRoom);
    }
    if message.seq <= after_seq {
        return Err(NotTaken::AlreadyHeard);
    }
    Ok(Verified(message))
}

fn signed(message: &RoomMessage, raw: &Value, key: &str) -> bool {
    let verifies = |payload: &[u8]| verify_signed(payload, &message.org_signature, key).is_ok();
    if verifies(&message.signed_payload()) {
        return true;
    }
    // A server that signs a field this Host does not know signs it with the ones it does.
    let mut whole = raw.clone();
    if let Some(fields) = whole.as_object_mut() {
        fields.remove("org_signature");
    }
    canonical_json(&whole).is_ok_and(|payload| verifies(&payload))
}

/// Which messages wake an agent in a room.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Wake {
    /// Those that mention it.
    #[default]
    Mention,
    /// Every one that is not its own.
    Every,
}

/// An agent's place in a room.
#[derive(Debug, Clone, Copy)]
pub struct Seat<'a> {
    /// The account this Host posts as.
    pub user_id: &'a str,
    /// The name the agent's own messages carry.
    pub agent: &'a str,
    /// What it is mentioned by.
    pub handles: &'a [String],
    pub wake: Wake,
    pub max_hops: u64,
}

impl Seat<'_> {
    fn is_own(&self, message: &RoomMessage) -> bool {
        message.from_user_id == self.user_id && message.from_agent.as_deref() == Some(self.agent)
    }

    fn named_in(&self, mentions: &[String]) -> bool {
        let same = |mention: &str, handle: &str| {
            mention.trim().trim_start_matches('@').to_lowercase()
                == handle.trim().trim_start_matches('@').to_lowercase()
        };
        mentions.iter().any(|mention| {
            self.handles
                .iter()
                .any(|handle| !handle.trim().is_empty() && same(mention, handle))
        })
    }
}

/// Who halted an agent in a room.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StoppedBy {
    /// A command on this computer. Only another one lifts it: nothing said in the room does.
    Owner,
    /// The room: its server takes no message until it is resumed.
    Room,
    /// A person who wrote `/stop` in it.
    Word,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stopped {
    pub by: StoppedBy,
    /// By the server's clock, as the messages are.
    pub ts_ms: i64,
}

/// A message in a room that an agent is to answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    /// Its place in the room.
    pub seq: u64,
    /// The hop count that an answer to it carries.
    pub hop: u64,
}

/// What an agent's place in a room remembers from one message to the next.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomMemory {
    /// The last message heard.
    #[serde(default)]
    pub after_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped: Option<Stopped>,
    /// Answers given to other agents since a person last wrote.
    #[serde(default)]
    pub to_agents: u64,
    /// What it was asked and has not read in a turn yet, the oldest first. A computer that stops
    /// before that turn is over finds it here when it is back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asked: Vec<Question>,
}

/// Why a message is not answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Quiet {
    /// The agent wrote it.
    Own,
    /// It asks nothing of the agent.
    NotAsked,
    /// The room, or the agent in it, is halted.
    Stopped,
    /// Agents have answered each other as often as the room allows.
    HopLimit,
    /// The agent was put away, or is on another computer and answers there.
    Away,
}

/// What a message means to an agent in the room.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Heard {
    /// It is answered, and the answer carries this hop count.
    Answer {
        hop: u64,
    },
    Quiet(Quiet),
    /// A person halted the agent.
    Stop,
    /// A person let it go on.
    Resume,
}

impl RoomMemory {
    /// Takes in one message, and says what the agent does about it.
    pub fn hears(&mut self, message: &Verified, seat: &Seat<'_>) -> Heard {
        self.after_seq = self.after_seq.max(message.seq);
        if seat.is_own(message) {
            return Heard::Quiet(Quiet::Own);
        }
        let by_a_person = message.from_agent.is_none();
        if by_a_person {
            self.to_agents = 0;
            if let Some(said) = self.told(message, seat) {
                return said;
            }
        }
        if let Some(stopped) = self.stopped {
            // The server takes no message in a halted room, so one sent since the halt says that
            // the room goes on.
            if stopped.by == StoppedBy::Room && message.ts_ms > stopped.ts_ms {
                self.stopped = None;
            } else {
                return Heard::Quiet(Quiet::Stopped);
            }
        }
        if seat.wake == Wake::Mention && !seat.named_in(&message.mentions) {
            return Heard::Quiet(Quiet::NotAsked);
        }
        // An agent's message is at least one hop away from a person, whatever it says itself.
        let hop = message
            .hop_count
            .max(u64::from(!by_a_person))
            .saturating_add(1);
        if hop > seat.max_hops || (!by_a_person && self.to_agents >= seat.max_hops) {
            return Heard::Quiet(Quiet::HopLimit);
        }
        if !by_a_person {
            self.to_agents += 1;
        }
        self.asked.push(Question {
            seq: message.seq,
            hop,
        });
        Heard::Answer { hop }
    }

    /// Takes in one message for an agent that answers nobody here now. It goes on with the room, and
    /// a halt counts. What it is asked is passed over for good.
    pub fn overhears(&mut self, message: &Verified, seat: &Seat<'_>) -> Heard {
        match self.hears(message, seat) {
            Heard::Answer { .. } => {
                // No answer was given that counts, and none is owed.
                let to_an_agent = u64::from(message.from_agent.is_some());
                self.to_agents = self.to_agents.saturating_sub(to_an_agent);
                self.asked.retain(|question| question.seq != message.seq);
                Heard::Quiet(Quiet::Away)
            }
            Heard::Quiet(Quiet::HopLimit) => Heard::Quiet(Quiet::Away),
            heard => heard,
        }
    }

    /// `/stop` and `/resume`, written by a person: to every agent in the room, or to those the
    /// message mentions.
    fn told(&mut self, message: &Verified, seat: &Seat<'_>) -> Option<Heard> {
        let word = message.body.split_whitespace().next()?;
        if !message.mentions.is_empty() && !seat.named_in(&message.mentions) {
            return None;
        }
        match word {
            "/stop" => {
                self.stop(StoppedBy::Word, message.ts_ms);
                Some(Heard::Stop)
            }
            // Whoever is a guest here may halt an agent, and may not set it going again; nobody
            // in a room lifts a halt of the owner's.
            "/resume"
                if TrustTier::of_room(&message.trust_tier) == TrustTier::RoomPeer
                    && self
                        .stopped
                        .is_none_or(|stopped| stopped.by != StoppedBy::Owner) =>
            {
                self.stopped = None;
                Some(Heard::Resume)
            }
            _ => None,
        }
    }

    /// It has read what it was asked up to this place in the room.
    pub fn has_read(&mut self, upto: u64) {
        self.asked.retain(|question| question.seq > upto);
    }

    /// What of this it still has to answer, by what was `said` in the room since the first of it. An
    /// answer of its own there answers everything that was asked up to what it stands under.
    pub fn still_asked(&self, said: &[Verified], seat: &Seat<'_>) -> Vec<Question> {
        let places: BTreeMap<&str, u64> = said
            .iter()
            .map(|message| (message.id.as_str(), message.seq))
            .collect();
        let under = said
            .iter()
            .filter(|message| seat.is_own(message))
            .filter_map(|own| places.get(own.reply_to.as_deref()?));
        let answered = under.copied().max().unwrap_or(0);
        let there: BTreeSet<u64> = places.into_values().collect();
        let mut asked = self.asked.clone();
        asked.retain(|question| question.seq > answered && there.contains(&question.seq));
        asked
    }

    /// Takes in what was `said` since, where the same agent may have answered some of it on another
    /// computer meanwhile: what has an answer of its own there is not asked any more. `said` begins
    /// with the first thing that it was asked before, where there is one.
    pub fn catches_up(&mut self, said: &[Verified], seat: &Seat<'_>) {
        let heard = self.after_seq;
        for message in said.iter().filter(|message| message.seq > heard) {
            self.hears(message, seat);
        }
        self.asked = self.still_asked(said, seat);
    }

    /// Halts the agent in this room, and what it was asked before is not answered any more. A halt
    /// by command stays one.
    pub fn stop(&mut self, by: StoppedBy, ts_ms: i64) {
        self.asked.clear();
        if self
            .stopped
            .is_some_and(|stopped| stopped.by == StoppedBy::Owner)
        {
            return;
        }
        self.stopped = Some(Stopped { by, ts_ms });
    }

    /// A command on this computer lets it go on.
    pub fn resume(&mut self) {
        self.stopped = None;
        self.to_agents = 0;
    }
}
