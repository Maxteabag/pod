//! On legacy threads codex exec can recover the last message again at turn
//! completion. Its item_N is new even though the rollout has only one native
//! message. Only the terminal item is suspect. Keep the first answer immediate.
//!
//! In 0.180.0 and 0.181.0-alpha.34, exec's recover_final_message compares
//! the live message ID with a reconstructed ID from legacy thread/read.
//! Retire this check when all supported versions preserve that native ID
//! and replaying the synthetic response through exec --json resume on a
//! legacy thread yields one completed item per final, including two equal finals.
use serde_json::Value;
use sha2::{Digest, Sha256};

#[derive(Default)]
pub(super) struct Finals {
    started: Option<i64>,
    printed: Vec<[u8; 32]>,
    last: Option<u64>,
    pending: Option<Value>,
}

impl Finals {
    /// One exec process may carry a goal across several turns.
    pub fn begin(&mut self, at: i64) {
        *self = Self {
            started: Some(at),
            ..Self::default()
        };
    }

    /// Hold at most one numbered exec final until the very next event.
    pub fn hold(&mut self, item: &Value) -> bool {
        let Some(n) = item["id"]
            .as_str()
            .and_then(|id| id.strip_prefix("item_")?.parse::<u64>().ok())
        else {
            return false;
        };
        let Some(text) = item["text"].as_str() else {
            return false;
        };
        if item["type"] != "agent_message" || item["phase"] != "final_answer" || text.is_empty() {
            return false;
        }
        let digest = Sha256::digest(text).into();
        let repeat = self.last.and_then(|i| i.checked_add(1)) == Some(n)
            && self.printed.last() == Some(&digest);
        self.last = Some(n);
        self.printed.push(digest);
        if repeat {
            self.pending = Some(item.clone());
        }
        repeat
    }

    pub fn take(&mut self) -> Option<Value> {
        self.pending.take()
    }

    pub fn check(&self, end: i64) -> Option<Check<'_>> {
        Some(Check {
            start: self.started?,
            end,
            text: self.pending.as_ref()?["text"].as_str()?,
            remaining: self.printed.split_last()?.1,
            ..Check::default()
        })
    }
}

/// Read backwards with the existing model/usage lookup. Require the entire
/// earlier sequence of finals to match native messages of this completed turn.
/// Missing, stale or ambiguous evidence always leaves the extra message intact.
#[derive(Default)]
pub(super) struct Check<'a> {
    start: i64,
    end: i64,
    text: &'a str,
    remaining: &'a [[u8; 32]],
    turn: Option<String>,
    // Only legacy history pairs the native response with an agent_message event.
    awaiting_event: Option<[u8; 32]>,
    invalid: bool,
    recovered: bool,
}

impl Check<'_> {
    pub fn recovered(self) -> bool {
        let recovered = !self.invalid && self.recovered;
        if self.turn.is_none() {
            // Missing or unflushed rollout. Log once per Host, without chat data.
            static WARN: std::sync::Once = std::sync::Once::new();
            WARN.call_once(|| {
                eprintln!("codexFinalUnconfirmed keeping both replies without a matching rollout completion");
            });
        } else if !recovered {
            // Intentional equal answers can also reach this path.
            static UNCONFIRMED: std::sync::Once = std::sync::Once::new();
            UNCONFIRMED.call_once(|| {
                eprintln!("codexFinalUnconfirmed rollout completion found, duplicate unconfirmed, keeping both replies");
            });
        }
        recovered
    }

    pub fn observe(&mut self, line: &[u8]) {
        if !self.invalid && self.read(line).is_none() {
            self.invalid = true;
        }
    }

    fn read(&mut self, line: &[u8]) -> Option<()> {
        let line = std::str::from_utf8(line).ok()?;
        if !line.contains("\"task_complete\"")
            && !line.contains("\"turn_context\"")
            && !line.contains("\"final_answer\"")
        {
            return Some(());
        }
        let row: Value = serde_json::from_str(line).ok()?;
        let p = &row["payload"];
        match row["type"].as_str()? {
            "event_msg" if p["type"] == "task_complete" => {
                let at = row["timestamp"]
                    .as_str()?
                    .parse::<jiff::Timestamp>()
                    .ok()?
                    .as_millisecond();
                if self.turn.is_some()
                    || !(self.start..=self.end).contains(&at)
                    || p["last_agent_message"] != self.text
                {
                    return None;
                }
                self.turn = Some(
                    p["turn_id"]
                        .as_str()
                        .filter(|id| !id.is_empty())?
                        .to_owned(),
                );
            }
            "event_msg" if p["type"] == "agent_message" && p["phase"] == "final_answer" => {
                if Sha256::digest(p["message"].as_str()?)[..] != self.awaiting_event.take()? {
                    return None;
                }
            }
            "response_item"
                if p["type"] == "message"
                    && p["role"] == "assistant"
                    && p["phase"] == "final_answer" =>
            {
                let source = &row["metadata"]["retained_source"]["id"];
                if source["turn_id"] != self.turn.as_deref()? || source["message_id"] != p["id"] {
                    return None;
                }
                let (expected, rest) = self.remaining.split_last()?;
                let [part] = p["content"].as_array()?.as_slice() else {
                    return None;
                };
                if p["id"].as_str()?.is_empty()
                    || part["type"] != "output_text"
                    || Sha256::digest(part["text"].as_str()?)[..] != *expected
                {
                    return None;
                }
                if self.awaiting_event.replace(*expected).is_some() {
                    return None;
                }
                self.remaining = rest;
            }
            "turn_context" => {
                self.recovered = self.awaiting_event.is_none()
                    && self.remaining.is_empty()
                    && self.turn.as_deref()? == p["turn_id"].as_str()?;
            }
            _ => {}
        }
        Some(())
    }
}
