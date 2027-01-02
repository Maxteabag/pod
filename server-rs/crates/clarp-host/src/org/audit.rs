//! What was tried in an organization's rooms, and in what the agents of this computer follow there,
//! and what this computer did about it, for the owner to read. Nothing is allowed or refused by
//! it, and no words of a room or of an artifact are kept in it.

use clarp_org::{NotTaken, TrustTier, Verified, audit_signals};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::agent::Unavailable;
use crate::edge::App;

/// The kind the record is kept under, one for each organization.
const LOG: &str = "org-shield-log";
/// How many entries of an organization are kept.
const MOST: usize = 200;
/// The longest what is told beside an entry is.
const DETAIL_CHARS: usize = 300;

/// What the shield keeps, declared once (`kept.rs`).
pub(crate) const KEPT: &[crate::kept::Kind] = &[crate::kept::Kind::book(
    LOG,
    crate::kept::Key::Plain,
    crate::kept::fits::<Vec<Entry>>,
)
.when_read()];

/// One thing that happened.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Entry {
    #[serde(default)]
    pub at_ms: i64,
    /// `answered`, `said_nothing`, `asked_owner`, `not_taken`, `hop_limit`, `too_many`, `stopped`,
    /// `resumed` or `failed`.
    pub kind: String,
    /// The room it was in, or whose artifact it was about. Empty where it was in none.
    pub room_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub message_id: String,
    /// The artifact whose change it was about, where it was about one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub artifact_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub from: String,
    /// The tier the turn ran in.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tier: String,
    /// What the message looked like ([`audit_signals`]). Many attacks look like nothing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub signals: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    /// How often it happened in a row, where more than once.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub again: u64,
    /// When what it is about was written or made, by the clock of the organization's server, where
    /// it is about such a thing. An agent that reads a chat from where it was let in is told of
    /// what came since. Nobody is told this itself ([`Entry::told`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub made_at_ms: Option<i64>,
}

fn is_zero(count: &u64) -> bool {
    *count == 0
}

impl Entry {
    pub(crate) fn of(kind: &str, room_id: &str, message: &Verified) -> Self {
        let signals = audit_signals(&message.body);
        Self {
            kind: kind.to_string(),
            room_id: room_id.to_string(),
            message_id: message.id.clone(),
            from: clarp_org::who(message),
            tier: TrustTier::of_room(&message.trust_tier).as_str().to_string(),
            signals: signals.into_iter().map(str::to_string).collect(),
            made_at_ms: Some(message.ts_ms),
            ..Self::default()
        }
    }

    /// The same of several that one person or agent wrote, told as one: by the last of them, with how
    /// many came before. `None` where there are none.
    pub(crate) fn of_all(kind: &str, room_id: &str, messages: &[&Verified]) -> Option<Self> {
        let (last, before) = messages.split_last()?;
        let mut entry = Self::of(kind, room_id, last);
        for message in before {
            entry.again += 1;
            for signal in audit_signals(&message.body) {
                if !entry.signals.iter().any(|known| known == signal) {
                    entry.signals.push(signal.to_string());
                }
            }
        }
        Some(entry)
    }

    /// A room was halted, or let go on, by something else than a message in it.
    pub(crate) fn by_hand(kind: &str, room_id: &str, how: &str) -> Self {
        Self {
            kind: kind.to_string(),
            room_id: room_id.to_string(),
            detail: how.to_string(),
            ..Self::default()
        }
    }

    /// A message that is none of the room's. Whom it says it is from is not told: that is what
    /// could not be verified.
    pub(crate) fn not_taken(room_id: &str, raw: &Value, why: NotTaken) -> Self {
        let id = raw["id"].as_str().and_then(clarp_org::artifact_id);
        Self {
            kind: "not_taken".to_string(),
            room_id: room_id.to_string(),
            message_id: id.unwrap_or_default(),
            detail: why.as_str().to_string(),
            ..Self::default()
        }
    }

    pub(crate) fn agent(mut self, agent_id: &str) -> Self {
        self.agent_id = agent_id.to_string();
        self
    }

    pub(crate) fn tier(mut self, tier: TrustTier) -> Self {
        self.tier = tier.as_str().to_string();
        self
    }

    pub(crate) fn detail(mut self, detail: &str) -> Self {
        self.detail = detail.chars().take(DETAIL_CHARS).collect();
        self
    }

    fn same(&self, other: &Self) -> bool {
        let of = |entry: &Self| Self {
            at_ms: 0,
            again: 0,
            made_at_ms: None,
            ..entry.clone()
        };
        of(self) == of(other)
    }

    /// When it was, for whoever reads what came since some moment.
    pub(crate) fn was_at(&self) -> i64 {
        self.made_at_ms.unwrap_or(self.at_ms)
    }

    /// It as it is told.
    pub(crate) fn told(self) -> Self {
        Self {
            made_at_ms: None,
            ..self
        }
    }
}

/// Adds to an organization's record. That it could not be kept is said, and stops nothing.
pub(crate) async fn note(app: &App, org_id: &str, mut entry: Entry) {
    entry.at_ms = app.clock.now_ms();
    let _one = app.org.rooms().noting.lock().await;
    let added = match read(app, org_id).await {
        Ok(mut log) => {
            match log.last_mut().filter(|last| last.same(&entry)) {
                Some(last) => {
                    last.at_ms = entry.at_ms;
                    last.made_at_ms = entry.made_at_ms;
                    last.again += 1 + entry.again;
                }
                None => log.push(entry),
            }
            let over = log.len().saturating_sub(MOST);
            log.drain(..over);
            let bytes = serde_json::to_vec(&log).unwrap_or_default();
            app.fleet.keep(LOG, org_id.to_string(), Some(bytes)).await
        }
        Err(why) => Err(why),
    };
    if let Err(why) = added {
        app.fleet.unkept(LOG, &why.0);
    }
}

/// An organization's record, the oldest first.
pub(crate) async fn read(app: &App, org_id: &str) -> Result<Vec<Entry>, Unavailable> {
    let kept = app.fleet.kept_book(LOG, org_id.to_string()).await?;
    Ok(kept
        .and_then(|kept| serde_json::from_slice(&kept).ok())
        .unwrap_or_default())
}

/// The organization was left, and its record goes with it.
pub(crate) async fn forget(app: &App, org_id: &str) -> Result<(), Unavailable> {
    app.fleet.keep(LOG, org_id.to_string(), None).await
}
