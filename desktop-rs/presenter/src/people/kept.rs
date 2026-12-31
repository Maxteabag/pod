//! What only this computer knows of a teammate's chat: whether it is pinned,
//! and until when it is put off. An agent's are kept beside its Host's name.

use std::collections::BTreeMap;

use clarp_core::chat_key::ChatKey;
use serde_json::{Map, Value, json};

/// Until when a chat is put off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PutOff {
    /// Epoch milliseconds, or 0 for the next message.
    pub until: i64,
    /// The newest message when it was put off.
    pub seq: i64,
}

impl PutOff {
    /// Whether it still is, with `seq` as the newest message.
    pub fn holds(self, seq: i64, now_ms: i64) -> bool {
        if self.until > 0 { now_ms < self.until } else { seq <= self.seq }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Entry {
    pinned: bool,
    put_off: Option<PutOff>,
}

/// By a name that says neither the organization nor the person.
#[derive(Debug, Default)]
pub struct Kept {
    chats: BTreeMap<String, Entry>,
}

impl Kept {
    /// Under this name in the settings.
    pub const SETTING: &str = "sidebar/teammates";

    pub fn read(saved: Option<&Value>) -> Self {
        let chats = saved.and_then(Value::as_object).into_iter().flatten().map(|(name, value)| {
            let number = |key: &str| value.get(key).and_then(Value::as_i64);
            let put_off = number("seq").map(|seq| PutOff { until: number("until").unwrap_or(0), seq });
            (name.clone(), Entry { pinned: value["pinned"] == true, put_off })
        });
        Self { chats: chats.filter(|(_, entry)| *entry != Entry::default()).collect() }
    }

    pub fn save(&self) -> Value {
        let chats = self.chats.iter().map(|(name, entry)| {
            let mut value = Map::new();
            if entry.pinned {
                value.insert("pinned".into(), json!(true));
            }
            if let Some(put_off) = entry.put_off {
                value.insert("until".into(), json!(put_off.until));
                value.insert("seq".into(), json!(put_off.seq));
            }
            (name.clone(), Value::Object(value))
        });
        Value::Object(chats.collect())
    }

    fn entry(&self, chat: &ChatKey) -> Entry {
        chat.local_name().and_then(|name| self.chats.get(&name)).copied().unwrap_or_default()
    }

    fn change(&mut self, chat: &ChatKey, change: impl FnOnce(&mut Entry)) {
        let Some(name) = chat.local_name() else { return };
        let mut entry = self.entry(chat);
        change(&mut entry);
        if entry == Entry::default() {
            self.chats.remove(&name);
        } else {
            self.chats.insert(name, entry);
        }
    }

    pub fn pinned(&self, chat: &ChatKey) -> bool {
        self.entry(chat).pinned
    }

    pub fn pin(&mut self, chat: &ChatKey, pinned: bool) {
        self.change(chat, |entry| entry.pinned = pinned);
    }

    /// None ends it.
    pub fn put_off(&mut self, chat: &ChatKey, put_off: Option<PutOff>) {
        self.change(chat, |entry| entry.put_off = put_off);
    }

    /// Until when the chat is put off, if it still is.
    pub fn put_off_until(&self, chat: &ChatKey, seq: i64, now_ms: i64) -> Option<PutOff> {
        self.entry(chat).put_off.filter(|put_off| put_off.holds(seq, now_ms))
    }

    /// Forgets that the chat was put off once that is over. True when it did.
    pub fn wake(&mut self, chat: &ChatKey, seq: i64, now_ms: i64) -> bool {
        let over = self.entry(chat).put_off.is_some_and(|put_off| !put_off.holds(seq, now_ms));
        if over {
            self.put_off(chat, None);
        }
        over
    }
}
