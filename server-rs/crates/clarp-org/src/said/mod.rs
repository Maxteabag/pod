//! What an artifact says, on its way to an organization and back.
//!
//! [`Said`] is an artifact without anything of the computer it was made on: its kind, its title,
//! its summary, the label of its version, its text where it is one, and its other fields. It goes
//! out as [`Said::to_wire`], and [`Said::from_wire`] is the way back. The text stands apart from
//! the fields, because it is merged by line and they are not.
//!
//! A file is a string that names it, wherever it stands ([`files_in`]). What is taken out of the
//! texts before they leave is [`Said::scrubbed`], and [`Said::followed`] brings what others made
//! of a scrubbed text to the owner's own, which has everything in it.

mod again;
mod files;
mod followed;
mod html;
mod marks;
mod together;
mod told;
mod wire;
mod words;

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::{Map, Value, json};

use crate::crypto::sha256_hex;
use crate::egress::{self, EgressDlpResult, Scrub, scrub_egress};

pub use files::{File, Named, files_in, renamed};
pub use followed::Followed;

const MARKDOWN: &str = "text/markdown";
const HTML: &str = "text/html";
/// The kind of a page. It is shown in a window of its own and asks nobody for more than it says.
const PAGE: &str = "html_form";
/// The kinds that are a text: the field it stands in here is `content`.
const TEXTS: [&str; 3] = ["document", "research", PAGE];
/// Fields that say where something was made: in which conversation, by which session, in which
/// folder, and what a file or an artifact is called on the computer it was made on.
const OF_THE_MAKER: [&str; 16] = [
    "agent_id",
    "artifact_ids",
    "asset_id",
    "asset_ids",
    "conversation_id",
    "cwd",
    "library_id",
    "library_ids",
    "library_name",
    "library_revision",
    "session",
    "session_id",
    "source_message_id",
    "source_session",
    "source_trace_id",
    "trace_id",
];

/// An artifact, as anybody could have made it anywhere.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Said {
    pub kind: String,
    pub title: String,
    pub summary: String,
    /// What its version is called, as "v2". It is no part of the title.
    pub version_label: String,
    /// The text of a kind that is one. `None`: it is no text, or its text lies in a file.
    pub text: Option<String>,
    /// Everything else it holds.
    pub payload: Map<String, Value>,
}

/// An artifact as it came from an organization.
#[derive(Debug, Clone, PartialEq)]
pub struct Incoming {
    pub said: Said,
    /// The file its text lies in, where it was too long to be sent as one.
    pub text_in: Option<String>,
    /// What it says to whoever does not know its kind, where that is no text here and its fields
    /// do not say the same.
    pub otherwise: Option<String>,
}

/// What was taken out before something left.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TakenOut {
    pub count: usize,
    /// Of which kinds, and how many of each. What was written down before that was counted names
    /// a kind without a number.
    pub kinds: BTreeMap<String, usize>,
}

impl TakenOut {
    /// Takes out of a text everything that is known here.
    pub fn scrub(&mut self, text: &str) -> String {
        self.note(scrub_egress(text))
    }

    pub fn note(&mut self, done: EgressDlpResult) -> String {
        self.count += done.redactions_count;
        self.adds(&done.by_category);
        done.scrubbed
    }

    fn adds(&mut self, kinds: &BTreeMap<String, usize>) {
        for (kind, count) in kinds {
            *self.kinds.entry(kind.clone()).or_default() += count;
        }
    }

    /// What was taken out of something else that goes with it.
    pub fn and(&mut self, other: &Self) {
        self.count += other.count;
        self.adds(&other.kinds);
    }

    /// As it is told: how many, of which kinds, and how many of each where that is known of all.
    pub fn row(&self) -> Value {
        let kinds: Vec<&String> = self.kinds.keys().collect();
        let mut row = json!({ "count": self.count, "kinds": kinds });
        if self.kinds.values().sum::<usize>() == self.count {
            row["by_kind"] = json!(self.kinds);
        }
        row
    }

    /// What [`TakenOut::row`] told.
    pub fn read(row: &Value) -> Self {
        let number =
            |told: &Value| usize::try_from(told.as_u64().unwrap_or_default()).unwrap_or(usize::MAX);
        let kinds = row["kinds"].as_array().into_iter().flatten();
        let kinds = kinds.filter_map(Value::as_str);
        Self {
            count: number(&row["count"]),
            kinds: kinds
                .map(|kind| (kind.to_owned(), number(&row["by_kind"][kind])))
                .collect(),
        }
    }
}

impl Said {
    /// `page`: the page of a kind that has one, where it is kept beside the other fields.
    pub fn new(
        kind: &str,
        title: &str,
        summary: &str,
        version_label: &str,
        mut payload: Map<String, Value>,
        page: Option<String>,
    ) -> Self {
        let within = match payload.get("content") {
            Some(Value::String(_)) if TEXTS.contains(&kind) => payload.remove("content"),
            _ => None,
        };
        let within = within.and_then(|text| match text {
            Value::String(text) => Some(text),
            _ => None,
        });
        Self {
            kind: kind.to_owned(),
            title: title.to_owned(),
            summary: summary.to_owned(),
            version_label: version_label.to_owned(),
            text: page.or(within),
            payload,
        }
    }

    /// Whether this kind is a text.
    pub fn is_text(&self) -> bool {
        TEXTS.contains(&self.kind.as_str())
    }

    /// The type of its text.
    pub fn text_type(&self) -> &'static str {
        if self.kind == PAGE { HTML } else { MARKDOWN }
    }

    /// The same with every text in it as `write` has it, the names of its fields as well. The
    /// texts of the payload are all its strings, at any depth.
    pub fn rewritten(&self, write: &mut dyn FnMut(&str) -> String) -> Self {
        Self {
            kind: self.kind.clone(),
            title: write(&self.title),
            summary: write(&self.summary),
            version_label: write(&self.version_label),
            text: self.text.as_deref().map(&mut *write),
            payload: fields_rewritten(&self.payload, write),
        }
    }

    /// Every text in it, the names of its fields as well.
    pub fn each_text(&self, see: &mut dyn FnMut(&str)) {
        see(&self.title);
        see(&self.summary);
        see(&self.version_label);
        see(self.text.as_deref().unwrap_or_default());
        fields_seen(&self.payload, see);
    }

    /// The files it names, each once, in the order they stand in it.
    pub fn files(&self) -> Vec<File> {
        let mut found = Vec::new();
        let mut known = BTreeSet::new();
        self.each_text(&mut |text| {
            for (_, named) in files_in(text) {
                if known.insert(named.to_owned()) {
                    found.push(named.to_owned());
                }
            }
        });
        found
    }

    /// Whether any of its fields names a file.
    fn holds_files(&self) -> bool {
        let mut any = false;
        fields_seen(&self.payload, &mut |text| any |= !files_in(text).is_empty());
        any
    }

    /// The same with its files by the names `name` gives them. `None`: that one keeps its own.
    pub fn with_files(&self, name: &mut dyn FnMut(Named<'_>) -> Option<String>) -> Self {
        self.rewritten(&mut |text| renamed(text, name))
    }

    /// The same without what must not leave, and what that was. `there`: contact details the
    /// others can read already.
    pub fn scrubbed(&self, how: Scrub, there: &dyn Fn(&str) -> bool) -> (Self, TakenOut) {
        let mut taken_out = TakenOut::default();
        let said = self.rewritten(&mut |text| match is_a_file(text) {
            true => text.to_owned(),
            false => taken_out.note(how.done_but_for(text, there)),
        });
        (said, taken_out)
    }

    /// The same as a Host from before this one had it, which took out more. Nothing is sent by
    /// this: it is for knowing again what that Host sent.
    #[must_use]
    pub fn scrubbed_before(&self) -> Self {
        self.rewritten(&mut |text| match is_a_file(text) {
            true => text.to_owned(),
            false => egress::scrubbed_before(text),
        })
    }

    /// The same as something every computer can show, where this one does not know its kind or it
    /// is not what its kind has to be: a page as one that is only read, and anything else as a
    /// document of its fields in words.
    #[must_use]
    pub fn plainly(&self) -> Self {
        let (kind, payload, text) = match &self.text {
            Some(text) if self.kind == PAGE => {
                let page = [
                    ("read_only".to_owned(), json!(true)),
                    ("version".to_owned(), json!("1")),
                ];
                (PAGE, Map::from_iter(page), text.clone())
            }
            Some(text) => ("document", Map::new(), text.clone()),
            None => ("document", Map::new(), words::of(&self.payload)),
        };
        Self {
            kind: kind.to_owned(),
            text: Some(text),
            payload,
            ..self.clone()
        }
    }

    /// The same without what tells where it was made.
    #[must_use]
    pub fn for_others(mut self) -> Self {
        self.payload
            .retain(|name, _| !OF_THE_MAKER.contains(&name.as_str()));
        if let Some(Value::Object(more)) = self.payload.get_mut("metadata") {
            more.retain(|name, _| !OF_THE_MAKER.contains(&name.as_str()));
        }
        without_bare_names(&mut self.payload);
        self
    }

    /// The same with what [`Said::for_others`] left out of it, as `own` has it. What was said of
    /// another file than the one it is now is left out.
    #[must_use]
    pub fn with_makers(mut self, own: &Self) -> Self {
        if self.payload.get("url") != own.payload.get("url") {
            return self;
        }
        let makers = |fields: &Map<String, Value>| {
            let known = fields
                .iter()
                .filter(|(name, _)| OF_THE_MAKER.contains(&name.as_str()));
            known
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect::<Vec<_>>()
        };
        for (name, value) in makers(&own.payload) {
            self.payload.entry(name).or_insert(value);
        }
        if let (Some(Value::Object(more)), Some(Value::Object(owns))) = (
            self.payload.get_mut("metadata"),
            own.payload.get("metadata"),
        ) {
            for (name, value) in makers(owns) {
                more.entry(name).or_insert(value);
            }
        }
        self
    }

    /// The same for two that say the same, in whatever order their fields came.
    pub fn digest(&self) -> String {
        let whole = json!([
            self.kind,
            self.title,
            self.summary,
            self.version_label,
            self.text,
            canonical(&Value::Object(self.payload.clone())),
        ]);
        sha256_hex(whole.to_string().as_bytes())
    }
}

/// Whether this is the address of a file and nothing else.
fn is_a_file(text: &str) -> bool {
    matches!(files_in(text).as_slice(), [(at, _)] if *at == (0..text.len()))
}

/// A file by its bare name leads nowhere from another computer.
fn without_bare_names(fields: &mut Map<String, Value>) {
    let bare = |value: &Value| value.as_str().is_some_and(files::is_bare);
    fields.retain(|_, value| match value {
        Value::Array(several) => several.is_empty() || !several.iter().all(bare),
        value => !bare(value),
    });
    for value in fields.values_mut() {
        deeper(value);
    }
}

fn deeper(value: &mut Value) {
    match value {
        Value::Object(fields) => without_bare_names(fields),
        Value::Array(several) => several.iter_mut().for_each(deeper),
        _ => {}
    }
}

fn fields_seen(fields: &Map<String, Value>, see: &mut dyn FnMut(&str)) {
    for (name, value) in fields {
        see(name);
        value_seen(value, see);
    }
}

fn value_seen(value: &Value, see: &mut dyn FnMut(&str)) {
    match value {
        Value::String(text) => see(text),
        Value::Array(several) => several.iter().for_each(|one| value_seen(one, see)),
        Value::Object(fields) => fields_seen(fields, see),
        _ => {}
    }
}

/// Two fields may be called the same once something was taken out of their names. Both stay, and
/// the later ones are counted.
fn fields_rewritten(
    fields: &Map<String, Value>,
    write: &mut dyn FnMut(&str) -> String,
) -> Map<String, Value> {
    let mut there = Map::new();
    let mut alike: HashMap<String, usize> = HashMap::new();
    for (name, value) in fields {
        let mut name = write(name);
        if there.contains_key(&name) {
            let nth = alike.entry(name.clone()).or_insert(1);
            name = loop {
                *nth += 1;
                let next = format!("{name} ({nth})");
                if !there.contains_key(&next) {
                    break next;
                }
            };
        }
        there.insert(name, value_rewritten(value, write));
    }
    there
}

/// A value with every text in it written anew, the names of its fields among them.
pub fn value_rewritten(value: &Value, write: &mut dyn FnMut(&str) -> String) -> Value {
    match value {
        Value::String(text) => Value::String(write(text)),
        Value::Array(several) => Value::Array(
            several
                .iter()
                .map(|one| value_rewritten(one, write))
                .collect(),
        ),
        Value::Object(fields) => Value::Object(fields_rewritten(fields, write)),
        other => other.clone(),
    }
}

/// A value as a text that is the same whatever order its fields came in.
fn canonical(value: &Value) -> String {
    match value {
        Value::Object(fields) => {
            let mut parts: Vec<String> = fields
                .iter()
                .map(|(name, value)| format!("{}:{}", json!(name), canonical(value)))
                .collect();
            parts.sort_unstable();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(several) => {
            let parts: Vec<String> = several.iter().map(canonical).collect();
            format!("[{}]", parts.join(","))
        }
        other => other.to_string(),
    }
}
