//! An artifact as an organization's server takes it, and as it answers with it.

use serde_json::{Map, Value, json};

use super::files::{self, Named, files_in};
use super::{HTML, Incoming, MARKDOWN, PAGE, Said, words};

/// A file nobody said the type of.
const BYTES: &str = "application/octet-stream";
/// The kind of what is a file and nothing that is played or shown.
const FILE: &str = "file";

impl Said {
    /// The fields an organization's server takes. Whoever does not know the kind reads
    /// `content`, or opens the file `media_id` names.
    pub fn to_wire(&self) -> Map<String, Value> {
        let file = if self.text.is_some() {
            None
        } else {
            self.file_there()
        };
        let (content_type, content) = match (&self.text, file) {
            (Some(text), _) => (self.text_type(), text.clone()),
            (None, Some(_)) => {
                let told = self.payload.get("mime_type").and_then(Value::as_str);
                (told.unwrap_or(BYTES), String::new())
            }
            (None, None) => (MARKDOWN, words::of(&self.payload)),
        };
        let label = Some(&self.version_label).filter(|label| !label.is_empty());
        let mut fields = Map::new();
        for (name, value) in [
            ("artifact_kind", json!(self.kind)),
            ("title", json!(self.title)),
            ("summary", json!(self.summary)),
            ("version_label", json!(label)),
            ("content_type", json!(content_type)),
            ("content", json!(content)),
            ("media_id", json!(file)),
            ("payload", Value::Object(self.payload.clone())),
        ] {
            fields.insert(name.to_owned(), value);
        }
        fields
    }

    /// Reads an artifact as an organization's server answers with it. `None`: this is none.
    ///
    /// Everything in it was written by others. What nobody named a kind for is read by its type,
    /// and so is a text that lies in a file which is none.
    pub fn from_wire(there: &Value) -> Option<Incoming> {
        let field = |name: &str| there[name].as_str().filter(|text| !text.is_empty());
        let content_type = there["content_type"].as_str()?;
        let content = field("content");
        let file = field("media_id");
        let mut said = Self {
            kind: field("artifact_kind").unwrap_or_default().to_owned(),
            title: there["title"].as_str()?.to_owned(),
            summary: field("summary").unwrap_or_default().to_owned(),
            version_label: field("version_label").unwrap_or_default().to_owned(),
            payload: there["payload"].as_object().cloned().unwrap_or_default(),
            text: None,
        };
        let is_file = file.is_some() && !is_text(content_type);
        if said.kind.is_empty() || (said.is_text() && is_file && content.is_none()) {
            said.kind = said.by_type(content_type, is_file, content);
        }
        if let Some(file) = file.filter(|_| !said.is_text()) {
            said.is_the_file(file, content_type, &there["size_bytes"]);
        }
        let mut text_in = None;
        let elsewhere = said
            .payload
            .get("content")
            .is_some_and(|it| !it.is_string());
        if said.is_text() && !elsewhere {
            let within = said.payload.remove("content");
            let within = within.as_ref().and_then(Value::as_str);
            match (content, file) {
                (None, Some(file)) if within.is_none() => text_in = Some(file.to_owned()),
                _ => said.text = Some(content.or(within).unwrap_or_default().to_owned()),
            }
        }
        let otherwise = content.filter(|text| {
            let within = said.payload.get("content").and_then(Value::as_str);
            said.text.is_none() && within != Some(*text) && words::of(&said.payload) != **text
        });
        Some(Incoming {
            otherwise: otherwise.map(str::to_owned),
            said,
            text_in,
        })
    }

    /// The same where its text lies in a file that cannot be read here: it is that file, with
    /// everything else that it says. `there` is what was read.
    #[must_use]
    pub fn as_the_file(mut self, media_id: &str, there: &Value) -> Self {
        let mut give = |name: &str, value: Value| self.payload.insert(name.to_owned(), value);
        give("url", json!(format!("{}{media_id}", files::THERE)));
        let content_type = there["content_type"].as_str().unwrap_or(BYTES);
        give("mime_type", json!(plain(content_type)));
        if there["size_bytes"].is_u64() {
            give("size_bytes", there["size_bytes"].clone());
        }
        Self {
            kind: FILE.to_owned(),
            text: None,
            ..self
        }
    }

    /// The file this artifact is, where it is one: what it is called at the organization.
    fn file_there(&self) -> Option<&str> {
        match self.is_file()? {
            Named::There(id) => Some(id),
            Named::Here(_) | Named::Through { .. } => None,
        }
    }

    /// The file this artifact is, where it is no text but a file.
    pub(super) fn is_file(&self) -> Option<Named<'_>> {
        let url = self.payload.get("url").and_then(Value::as_str)?;
        match files_in(url).as_slice() {
            [(at, named)] if self.text.is_none() && *at == (0..url.len()) => Some(*named),
            _ => None,
        }
    }

    /// Which file it is, and of which type, is what its server says. Its fields may not name it at
    /// all, name one it was before, or leave out what type it has.
    fn is_the_file(&mut self, media_id: &str, content_type: &str, size: &Value) {
        let named = |file: &files::File| matches!(file, files::File::There(id) if id == media_id);
        let shown = self.files().iter().any(named);
        let url = format!("{}{media_id}", files::THERE);
        let is_it = self.payload.get("url").and_then(Value::as_str) == Some(url.as_str());
        let mut give = |name: &str, value: Value| self.payload.insert(name.to_owned(), value);
        if !shown {
            give("url", json!(url));
            give("mime_type", json!(plain(content_type)));
            if size.is_u64() {
                give("size_bytes", size.clone());
            }
        } else if is_it && plain(content_type) != BYTES {
            // It goes back with the type that stands in its fields.
            self.payload
                .entry("mime_type")
                .or_insert_with(|| json!(plain(content_type)));
        }
    }

    /// The kind of what was published without one, with the fields that kind has here.
    fn by_type(&mut self, content_type: &str, is_file: bool, content: Option<&str>) -> String {
        let mut give = |name: &str, value: Value| self.payload.insert(name.to_owned(), value);
        let kind = match plain(content_type).split('/').next() {
            _ if !is_file && plain(content_type) == HTML => {
                give("read_only", json!(true));
                give("version", json!("1"));
                PAGE
            }
            _ if !is_file => "document",
            Some("audio") => "audio",
            Some("video") => "video",
            _ => FILE,
        };
        if let Some(content) = content.filter(|_| is_file) {
            give("content", json!(content));
        }
        kind.to_owned()
    }
}

/// A type without what may stand after it, as its character set.
fn plain(content_type: &str) -> &str {
    content_type.split(';').next().unwrap_or_default().trim()
}

/// Whether what is of this type is shown as a text.
fn is_text(content_type: &str) -> bool {
    matches!(plain(content_type), MARKDOWN | HTML | "text/plain")
}
