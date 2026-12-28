//! Conversation anchors for immutable history brought over from another Host.

use std::cell::OnceCell;
use std::collections::HashMap;
use std::fmt;

use clarp_kernel::artifacts::forms::is_answer_row;
use clarp_kernel::chat_view::imported_is_conversation;
use clarp_kernel::conversation::Imported;
use clarp_kernel::coordination::NOTE_KIND;
use clarp_kernel::journal::kind;
use clarp_ports::log::AgentLog;
use serde::Deserialize;
use serde::de::{Deserializer, Error, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};

use super::{CHUNK, corrupt};
use crate::ActorError;

/// Derive once per actor, on the first read that reaches an imported row. The
/// imported log prefix is immutable, including after the agent starts new turns.
#[derive(Default)]
pub(crate) struct ImportedAnchors(OnceCell<HashMap<String, usize>>);

impl ImportedAnchors {
    pub(super) fn count(
        &self,
        log: &dyn AgentLog,
        row: &Imported,
    ) -> Result<Option<usize>, ActorError> {
        if trace_of(row).is_none() || !row.row["session_rows"].is_null() {
            return Ok(None);
        }
        let anchors = match self.0.get() {
            Some(anchors) => anchors,
            None => {
                let anchors = collect(log)?;
                self.0.get_or_init(|| anchors)
            }
        };
        Ok(anchors.get(&row.id).copied())
    }
}

#[derive(Default)]
struct Turn {
    settled: bool,
    stamped: bool,
    reply: Option<String>,
    fallback: Option<String>,
    session_rows: usize,
}

impl Turn {
    fn add(&mut self, imported: Imported) {
        let Imported { id, row } = imported;
        if let Some(status) = row["turn"]["status"]
            .as_str()
            .filter(|value| !value.is_empty())
        {
            self.settled = status != "replaced";
        }
        self.stamped |= !row["session_rows"].is_null();
        if is_answer_row(&id) {
            return;
        }
        if imported_is_conversation(&row) {
            if row["role"] == "user" || row["kind"] == NOTE_KIND {
                self.fallback = Some(id);
            }
        } else {
            self.session_rows += 1;
            if row["role"] == "assistant"
                && row["kind"] != NOTE_KIND
                && row["origin"] != "system"
                && row["tool_name"].as_str().unwrap_or_default().is_empty()
                && row["text"]
                    .as_str()
                    .is_some_and(|text| !text.trim().is_empty())
            {
                self.reply = Some(id);
            }
        }
    }

    fn anchor(self) -> Option<(String, usize)> {
        if !self.settled || self.stamped {
            return None;
        }
        if let Some(reply) = self.reply {
            Some((reply, self.session_rows - 1))
        } else {
            self.fallback.map(|id| (id, self.session_rows))
        }
    }
}

fn trace_of(row: &Imported) -> Option<&str> {
    row.row["trace_id"]
        .as_str()
        .filter(|value| !value.is_empty())
}

/// The fields of a row its turn's anchor is decided by, [`imported_is_conversation`]'s included.
const DECIDING: [&str; 10] = [
    "id",
    "role",
    "kind",
    "origin",
    "phase",
    "text",
    "tool_name",
    "trace_id",
    "session_rows",
    "turn",
];

/// An [`Imported`] row with nothing in it but [`DECIDING`]: the whole of a chat is walked, and
/// most of it is what tools printed.
#[derive(Deserialize)]
struct Deciding {
    id: String,
    #[serde(deserialize_with = "deciding")]
    row: Value,
}

fn deciding<'de, D: Deserializer<'de>>(from: D) -> Result<Value, D::Error> {
    struct Fields;
    impl<'de> Visitor<'de> for Fields {
        type Value = Value;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a row")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut row: A) -> Result<Value, A::Error> {
            let mut kept = Map::new();
            while let Some(name) = row.next_key::<String>()? {
                if DECIDING.contains(&name.as_str()) {
                    kept.insert(name, row.next_value()?);
                } else {
                    row.next_value::<IgnoredAny>()?;
                }
            }
            Ok(Value::Object(kept))
        }

        // What is no object has none of the fields.
        fn visit_seq<A: SeqAccess<'de>>(self, mut row: A) -> Result<Value, A::Error> {
            while row.next_element::<IgnoredAny>()?.is_some() {}
            Ok(Value::Null)
        }
        fn visit_str<E: Error>(self, _: &str) -> Result<Value, E> {
            Ok(Value::Null)
        }
        fn visit_bool<E: Error>(self, _: bool) -> Result<Value, E> {
            Ok(Value::Null)
        }
        fn visit_i64<E: Error>(self, _: i64) -> Result<Value, E> {
            Ok(Value::Null)
        }
        fn visit_u64<E: Error>(self, _: u64) -> Result<Value, E> {
            Ok(Value::Null)
        }
        fn visit_f64<E: Error>(self, _: f64) -> Result<Value, E> {
            Ok(Value::Null)
        }
        fn visit_unit<E: Error>(self) -> Result<Value, E> {
            Ok(Value::Null)
        }
    }
    from.deserialize_any(Fields)
}

fn collect(log: &dyn AgentLog) -> Result<HashMap<String, usize>, ActorError> {
    let mut turns: HashMap<String, Turn> = HashMap::new();
    let mut after = 0;
    'prefix: loop {
        let items = log.read_after(after, kind::ROWS, CHUNK)?;
        let whole = items.len() == CHUNK;
        for item in items {
            if item.kind != kind::IMPORTED {
                break 'prefix;
            }
            after = item.seq;
            let Deciding { id, row } =
                serde_json::from_slice(&item.body).map_err(|why| corrupt(&item, why))?;
            let row = Imported { id, row };
            if let Some(trace) = trace_of(&row) {
                turns.entry(trace.to_owned()).or_default().add(row);
            }
        }
        if !whole {
            break;
        }
    }
    Ok(turns.into_values().filter_map(Turn::anchor).collect())
}
