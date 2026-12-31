//! What of a personal artifact goes to an organization.
//!
//! It is what the artifact shows: its title, its summary, its text or its file, and the pictures
//! its text names. Who made it here, in which conversation and what else the row holds stays
//! here. Text is scrubbed, also the text of a file that is text; a picture, a recording or a PDF
//! goes as it is.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use clarp_kernel::artifacts::Artifact;
use clarp_kernel::media::{Asset, MediaBook};
use clarp_org::{scrub_egress, sha256_hex};
use clarp_ports::blobs::Blobs;
use serde_json::{Map, Value, json};

use crate::org::server::{MEDIA_MOST, OrgRefusal, Server, too_long};

const MARKDOWN: &str = "text/markdown";
/// How a text here names a picture, and the address a file is fetched by.
const NAMED_BY: [&str; 2] = ["clarp-media://asset/", "/media/"];
/// Kinds that ask the owner something, or work on this computer: nothing in them is for others
/// to read.
const NOT_FOR_OTHERS: [&str; 7] = [
    "decision",
    "question",
    "plan",
    "widget",
    clarp_kernel::artifacts::browser_handoffs::KIND,
    clarp_kernel::artifacts::render_spec::KIND,
    clarp_artifacts::native_ui::KIND,
];

/// What was taken out before anything left.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct TakenOut {
    pub count: usize,
    pub kinds: BTreeSet<String>,
}

impl TakenOut {
    pub(crate) fn scrub(&mut self, text: &str) -> String {
        let done = scrub_egress(text);
        self.count += done.redactions_count;
        self.kinds.extend(done.redacted_categories);
        done.scrubbed
    }

    pub(crate) fn row(&self) -> Value {
        json!({ "count": self.count, "kinds": self.kinds })
    }
}

/// An artifact as an organization gets it.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Outgoing {
    title: String,
    summary: String,
    content_type: String,
    content: Option<String>,
    /// The file it is of, where it is one's.
    file: Option<Asset>,
    /// The files its text shows.
    shown: Vec<Asset>,
    pub taken_out: TakenOut,
}

impl Outgoing {
    /// `page`: a report's page, which is kept beside the artifact. Only files the agent published
    /// itself go along: a text cannot fetch another's by naming it.
    pub(super) fn of(
        artifact: &Artifact,
        page: Option<String>,
        media: &MediaBook,
    ) -> Result<Self, OrgRefusal> {
        if NOT_FOR_OTHERS.contains(&artifact.kind.as_str()) {
            let why = format!(
                "An artifact of the kind {} cannot be shared with an organization: it asks the \
                 owner something, or works on this computer alone. Share a document, a report or \
                 a file.",
                artifact.kind
            );
            return Err(OrgRefusal::new(409, "not_shareable", why));
        }
        let payload = artifact.public_payload();
        let text = |key: &str| {
            let text = payload.get(key).and_then(Value::as_str);
            text.filter(|text| !text.trim().is_empty())
        };
        let file = text("url")
            .and_then(|url| url.strip_prefix("/media/"))
            .and_then(|id| media.own(id))
            .cloned();
        let written = page.or_else(|| text("content").map(str::to_string));
        let (content_type, content) = match (written, &file) {
            (Some(written), None) if artifact.kind == "html_form" => ("text/html", Some(written)),
            (Some(written), None) => (MARKDOWN, Some(written)),
            (written, Some(file)) => (file.mime_type.as_str(), written),
            (None, None) => (MARKDOWN, Some(in_words(&payload))),
        };
        let content_type = content_type.to_string();
        let mut taken_out = TakenOut::default();
        let content = content.map(|content| taken_out.scrub(&content));
        let shown = named_in(content.as_deref().unwrap_or_default())
            .into_iter()
            .filter_map(|id| media.own(&id).cloned())
            .collect();
        Ok(Self {
            title: taken_out.scrub(&artifact.title),
            summary: taken_out.scrub(&artifact.summary),
            content_type,
            content,
            file,
            shown,
            taken_out,
        })
    }

    /// What it says, as a digest: the same content is not sent twice. Files are known by what
    /// they are here, so nothing has to be uploaded to tell.
    pub(super) fn digest(&self) -> String {
        let file = |asset: &Asset| asset.sha256.clone();
        let said = json!([
            self.title,
            self.summary,
            self.content_type,
            self.content,
            self.file.as_ref().map(file),
            self.shown.iter().map(file).collect::<Vec<_>>(),
        ]);
        sha256_hex(said.to_string().as_bytes())
    }

    /// The fields the organization's server takes, with its files uploaded. `there` is what it
    /// has already, by the name each has here, and is added to. Blocks.
    pub(super) fn sent(
        &mut self,
        server: &Server,
        blobs: &dyn Blobs,
        there: &mut BTreeMap<String, String>,
    ) -> Result<Map<String, Value>, OrgRefusal> {
        let mut content = self.content.clone().unwrap_or_default();
        for asset in &self.shown {
            let media_id = uploaded(server, blobs, asset, there, &mut self.taken_out)?;
            for marker in NAMED_BY {
                let (here, named) = (
                    format!("{marker}{}", asset.asset_id),
                    format!("/v1/media/{media_id}"),
                );
                content = content.replace(&here, &named);
            }
        }
        let file = match &self.file {
            Some(asset) => Some(uploaded(server, blobs, asset, there, &mut self.taken_out)?),
            // A report with its pictures in it can be longer than any request may be. It is a
            // file there, and the artifact nothing but that file.
            None if too_long(&content) => {
                let text = std::mem::take(&mut content);
                Some(sent_up(server, &self.content_type, text.as_bytes())?)
            }
            None => None,
        };
        let mut fields = Map::new();
        fields.insert("title".into(), json!(self.title));
        fields.insert("summary".into(), json!(self.summary));
        fields.insert("content_type".into(), json!(self.content_type));
        fields.insert("content".into(), json!(content));
        if let Some(media_id) = file {
            fields.insert("media_id".into(), json!(media_id));
        }
        Ok(fields)
    }
}

/// Uploads a file the organization does not have yet. Answers what it is called there.
fn uploaded(
    server: &Server,
    blobs: &dyn Blobs,
    asset: &Asset,
    there: &mut BTreeMap<String, String>,
    taken_out: &mut TakenOut,
) -> Result<String, OrgRefusal> {
    if let Some(known) = there.get(&asset.asset_id) {
        return Ok(known.clone());
    }
    let size = usize::try_from(asset.bytes).unwrap_or(usize::MAX);
    fits(size, &format!("The file {}", asset.source_name))?;
    let gone = || {
        let why = format!(
            "The file {} is no longer on this computer.",
            asset.source_name
        );
        OrgRefusal::new(409, "file_gone", why)
    };
    let bytes = blobs.read(&asset.blob(), 0, size).map_err(|_| gone())?;
    if bytes.is_empty() || bytes.len() != size {
        return Err(gone());
    }
    let bytes = scrubbed(bytes, taken_out);
    let media_id = sent_up(server, &asset.mime_type, &bytes)?;
    there.insert(asset.asset_id.clone(), media_id.clone());
    Ok(media_id)
}

fn fits(size: usize, what: &str) -> Result<(), OrgRefusal> {
    if size <= MEDIA_MOST {
        return Ok(());
    }
    let most = MEDIA_MOST / (1024 * 1024);
    let why = format!("{what} is larger than an organization's server takes ({most} MiB).");
    Err(OrgRefusal::new(413, "media_too_large", why))
}

/// Uploads these bytes. Answers what they are called there.
fn sent_up(server: &Server, content_type: &str, bytes: &[u8]) -> Result<String, OrgRefusal> {
    fits(bytes.len(), "This artifact")?;
    let said = server.upload(content_type, bytes)?;
    let media_id = said["media_id"].as_str().unwrap_or_default().to_string();
    // It goes into an address and into the text.
    if clarp_org::artifact_id(&media_id).as_deref() != Some(media_id.as_str()) {
        return Err(OrgRefusal::unreadable(server.base()));
    }
    Ok(media_id)
}

/// A file as it leaves: one that is text is scrubbed like any text.
pub(super) fn scrubbed(bytes: Vec<u8>, taken_out: &mut TakenOut) -> Vec<u8> {
    match String::from_utf8(bytes) {
        Ok(text) => taken_out.scrub(&text).into_bytes(),
        Err(other) => other.into_bytes(),
    }
}

/// The files of this Host a text names, each once. A path that merely has `/media/` in it names
/// none: an id begins with `asset_`.
fn named_in(text: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for marker in NAMED_BY {
        for after in text.split(marker).skip(1) {
            let plain = |ch: &char| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-');
            let id: String = after.chars().take_while(plain).collect();
            if id.starts_with("asset_") && !found.contains(&id) {
                found.push(id);
            }
        }
    }
    // The longest first: no name is replaced inside another that begins with it.
    found.sort_by_key(|id| std::cmp::Reverse(id.len()));
    found
}

/// What has no text of its own, in words: a table as a table, and every other field by its name.
fn in_words(payload: &Map<String, Value>) -> String {
    let mut words = String::new();
    if let (Some(columns), Some(rows)) = (list(payload, "columns"), list(payload, "rows")) {
        table(&mut words, columns, rows);
    }
    for (key, value) in payload {
        if matches!(key.as_str(), "columns" | "rows" | "metadata") {
            continue;
        }
        let name = key.replace('_', " ");
        match value {
            Value::Null => {}
            Value::String(text) if text.trim().is_empty() => {}
            Value::String(text) if text.contains('\n') => {
                let _ = write!(words, "\n**{name}**\n\n{}\n", fenced(text));
            }
            Value::Array(_) | Value::Object(_) => {
                let written = serde_json::to_string_pretty(value).unwrap_or_default();
                let _ = write!(words, "\n**{name}**\n\n{}\n", fenced(&written));
            }
            _ => {
                let _ = writeln!(words, "- **{name}**: {}", plain(value));
            }
        }
    }
    words
}

fn list<'a>(payload: &'a Map<String, Value>, key: &str) -> Option<&'a Vec<Value>> {
    payload.get(key).and_then(Value::as_array)
}

/// A block no line of the text can close.
fn fenced(text: &str) -> String {
    let mut fence = "```".to_string();
    while text.contains(&fence) {
        fence.push('`');
    }
    format!("{fence}\n{}\n{fence}", text.trim_end())
}

fn plain(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// A table in Markdown: names of columns, and rows of as many cells.
fn table(words: &mut String, columns: &[Value], rows: &[Value]) {
    let cell = |value: &Value| plain(value).replace('|', "\\|").replace(['\r', '\n'], " ");
    let mut line = |cells: Vec<String>| {
        let _ = writeln!(words, "| {} |", cells.join(" | "));
    };
    line(columns.iter().map(cell).collect());
    line(columns.iter().map(|_| "---".to_string()).collect());
    for row in rows.iter().filter_map(Value::as_array) {
        line(row.iter().map(cell).collect());
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn artifact(kind: &str, payload: Value) -> Artifact {
        serde_json::from_value(json!({
            "artifact_id": "artifact-1", "agent_id": "id-agent-alice", "session": "agent-alice",
            "type": kind, "title": "Plan for alice@example.org", "summary": "", "status": "ready",
            "reference_id": "", "payload": payload, "created_at": 1, "updated_at": 1,
        }))
        .unwrap()
    }

    fn asset(id: &str, mime: &str) -> Asset {
        serde_json::from_value(json!({
            "asset_id": id, "session": "agent-alice", "source_name": "a.png", "sha256": id,
            "extension": ".png", "mime_type": mime, "bytes": 3, "width": null, "height": null,
            "caption": "", "created_by": "", "created_at": 1,
        }))
        .unwrap()
    }

    #[test]
    fn it_says_what_the_artifact_shows_and_nothing_of_where_it_was_made() {
        let mut media = MediaBook::new();
        media.apply(&asset("asset_ab", "image/png"));
        let text = "Ask alice@example.org. ![a](clarp-media://asset/asset_ab) \
                    ![b](/media/asset_of_another)";
        let made = Outgoing::of(
            &artifact("document", json!({ "content": text })),
            None,
            &media,
        );
        let made = made.unwrap();
        assert_eq!(made.title, "Plan for [REDACTED:EMAIL]");
        assert_eq!(made.content_type, MARKDOWN);
        assert_eq!(made.taken_out.count, 2);
        assert!(!made.content.as_deref().unwrap().contains("alice@"));
        let shown: Vec<_> = made
            .shown
            .iter()
            .map(|asset| asset.asset_id.as_str())
            .collect();
        assert_eq!(shown, ["asset_ab"], "only the agent's own file goes along");
        assert!(made.file.is_none());
    }

    #[test]
    fn the_digest_is_another_when_anything_shown_is() {
        let media = MediaBook::new();
        let of = |content: &str| {
            let made = artifact("document", json!({ "content": content }));
            Outgoing::of(&made, None, &media).unwrap().digest()
        };
        assert_eq!(of("one"), of("one"));
        assert_ne!(of("one"), of("two"));
    }

    #[test]
    fn what_asks_the_owner_or_works_on_this_computer_is_not_shared() {
        for kind in NOT_FOR_OTHERS {
            let refused = Outgoing::of(&artifact(kind, json!({})), None, &MediaBook::new());
            assert_eq!(refused.unwrap_err().code, "not_shareable", "{kind}");
        }
    }

    #[test]
    fn a_table_and_a_release_are_told_in_words() {
        let table = json!({
            "columns": ["Place", "Count"],
            "rows": [["North | East", 2], ["South", 3]],
        });
        assert_eq!(
            in_words(table.as_object().unwrap()),
            "| Place | Count |\n| --- | --- |\n| North \\| East | 2 |\n| South | 3 |\n"
        );
        let release = json!({ "version": "1.2", "notes": "One\n```\nTwo", "metadata": { "a": 1 } });
        assert_eq!(
            in_words(release.as_object().unwrap()),
            "- **version**: 1.2\n\n**notes**\n\n````\nOne\n```\nTwo\n````\n"
        );
    }

    #[test]
    fn a_file_that_is_text_is_scrubbed_and_any_other_is_left_as_it_is() {
        let mut taken_out = TakenOut::default();
        let text = b"write to bob@example.org".to_vec();
        assert_eq!(scrubbed(text, &mut taken_out), b"write to [REDACTED:EMAIL]");
        assert_eq!(taken_out.count, 1);
        let picture = vec![0x89, b'P', b'N', b'G', 0xff];
        assert_eq!(scrubbed(picture.clone(), &mut taken_out), picture);
    }
}
