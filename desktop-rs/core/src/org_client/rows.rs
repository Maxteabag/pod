//! An organization's artifact as a row: what this app's cards, viewers and
//! players read, whoever keeps the artifact.
//!
//! Everything in it was written by somebody else, and a row decides what a
//! viewer does: which file it fetches, what it opens, whom it answers. So a
//! row is made of the fields that its kind is known to have, one by one, and
//! each holds what such a field may hold. A file is only ever one that the
//! organization keeps, and an address is only ever encrypted.

use serde_json::{Map, Value, json};

use super::{OrgArtifactSummary, OrgKey, media_id};
use crate::artifact_summary::sha256_hex;
use crate::attachments::{file_name, plain_type};
use crate::chat_key::UserId;

/// What a field may hold.
#[derive(Clone, Copy)]
enum Holds {
    Text,
    Number,
    /// The path of a file of the organization.
    File,
    /// An address that a person opens by pressing a button.
    Link,
    /// Plain values, as the names of columns.
    Cells,
    /// Lines of plain values.
    Lines,
    /// Rows of their own, those that are of use.
    Rows(&'static [Field], fn(&Map<String, Value>, &Map<String, Value>) -> bool),
    /// One row of its own.
    One(&'static [Field]),
}

type Field = (&'static str, Holds);

use Holds::{Cells, File, Lines, Link, Number, One, Rows, Text};

const CHAPTER: &[Field] = &[
    ("title", Text), ("level", Number), ("start_ms", Number), ("end_ms", Number), ("duration_ms", Number),
    ("url", File), ("thumbnail_url", File), ("file_name", Text), ("mime_type", Text),
];
const SOURCE: &[Field] = &[("title", Text), ("url", Link)];
const CHART: &[Field] = &[("kind", Text), ("category_column", Text), ("value_column", Text)];

/// Without a file of its own, a chapter plays the recording from where it
/// begins. One whose file can't be taken would play something else from there.
fn plays(from: &Map<String, Value>, chapter: &Map<String, Value>) -> bool {
    chapter.contains_key("url") || from.get("url").and_then(Value::as_str).unwrap_or_default().is_empty()
}

/// A source without an address leads nowhere.
fn leads(_: &Map<String, Value>, source: &Map<String, Value>) -> bool {
    source.contains_key("url")
}

/// The kinds that a computer shares, and what each of them shows.
const KINDS: &[(&str, &[Field])] = &[
    ("audio", &[
        ("url", File), ("mime_type", Text), ("file_name", Text), ("size_bytes", Number), ("duration_ms", Number),
        ("thumbnail_url", File), ("poster_url", File), ("author", Text), ("chapters", Rows(CHAPTER, plays)),
        ("chapter_sections", Rows(CHAPTER, plays)),
    ]),
    ("code_change", &[
        ("repository", Text), ("branch", Text), ("commit", Text), ("files_changed", Number), ("additions", Number), ("deletions", Number),
        ("diff", Text), ("source_url", Link),
    ]),
    ("countdown", &[("target_at", Text), ("time_zone", Text), ("content", Text), ("status", Text)]),
    ("data", &[("columns", Cells), ("rows", Lines), ("chart", One(CHART))]),
    // The folder itself is on the computer it was shared from.
    ("directory", &[("relative_path", Text)]),
    ("document", &[]),
    ("file", &[
        ("url", File), ("mime_type", Text), ("file_name", Text), ("size_bytes", Number), ("thumbnail_url", File), ("content", Text),
    ]),
    ("html_form", &[("mode", Text)]),
    ("release", &[
        ("version", Text), ("build", Text), ("commit", Text), ("repository", Text), ("source_url", Link), ("content", Text), ("status", Text),
    ]),
    ("research", &[("sources", Rows(SOURCE, leads))]),
    ("video", &[
        ("url", File), ("mime_type", Text), ("file_name", Text), ("size_bytes", Number), ("duration_ms", Number), ("width", Number),
        ("height", Number), ("thumbnail_url", File), ("poster_url", File),
    ]),
    ("workflow_run", &[
        ("workflow_name", Text), ("run_id", Text), ("run_url", Link), ("current_step", Text), ("conclusion", Text), ("total_steps", Number),
        ("completed_steps", Number), ("status", Text),
    ]),
];

/// What an agent shows of its day, for the strip beside the chats of its own
/// computer. Somebody else gets the picture or the film in it, or its words.
const STORY: &str = "story";

/// What came as its content says in words what its fields say.
fn is_known(kind: &str) -> bool {
    kind == STORY || KINDS.iter().any(|(known, _)| *known == kind)
}

/// The kinds that are a text.
fn is_text(kind: &str) -> bool {
    matches!(kind, "document" | "research" | "html_form")
}

/// The kinds that are a file.
fn is_file(kind: &str) -> bool {
    matches!(kind, "audio" | "video" | "file")
}

/// What this is to this app: what its maker says, where that is known here,
/// else what it holds.
fn shown_as(artifact: &OrgArtifactSummary, content: Option<&str>) -> (&'static str, &'static [Field]) {
    let known = |kind: &str| KINDS.iter().find(|(known, _)| *known == kind).copied();
    if let Some(found) = known(&artifact.kind) {
        return found;
    }
    let plain = plain_type(&artifact.content_type);
    let words = is_words(&plain);
    let told = !artifact.kind.is_empty() && artifact.kind != STORY && content.is_some_and(|text| !text.trim().is_empty());
    let kind = match plain.split_once('/') {
        _ if plain == "text/html" => "html_form",
        Some(("audio", _)) if artifact.media_id.is_some() => "audio",
        Some(("video", _)) if artifact.media_id.is_some() => "video",
        _ if words || told || artifact.media_id.is_none() => "document",
        _ => "file",
    };
    known(kind).unwrap_or(("document", &[]))
}

/// The types that a text is written in.
fn is_words(plain: &str) -> bool {
    matches!(plain, "text/markdown" | "text/html" | "text/plain")
}

/// The file that the text of this artifact lies in, where it was too long to
/// be sent as one. `content` is what came with it.
pub fn text_in<'a>(artifact: &'a OrgArtifactSummary, content: &str) -> Option<&'a str> {
    let file = artifact.media_id.as_deref().filter(|_| content.is_empty() && within(artifact).is_none())?;
    is_text(shown_as(artifact, Some(content)).0).then_some(file)
}

/// The text that stands among the fields.
fn within(artifact: &OrgArtifactSummary) -> Option<&str> {
    artifact.payload.get("content").and_then(Value::as_str).filter(|text| !text.is_empty())
}

/// Another file than its text, which lies beside that, and how its viewer
/// shows it: a picture is seen, any other file is saved by its link.
fn beside(artifact: &OrgArtifactSummary, file: &str) -> (Value, String) {
    let path = format!("/v1/media/{file}");
    let told = |field: &str| artifact.payload.get(field).and_then(Value::as_str).filter(|told| !told.trim().is_empty());
    let of_the_text = is_words(&plain_type(&artifact.content_type));
    let mime = plain_type(told("mime_type").unwrap_or(if of_the_text { "" } else { &artifact.content_type }));
    let name = told("file_name").map_or_else(|| file_name(&artifact.title, &mime), str::to_owned);
    // One made of shapes can name files of its own.
    let seen = mime.starts_with("image/") && mime != "image/svg+xml";
    let mut words = String::new();
    for letter in if seen { &artifact.title } else { &name }.chars() {
        if matches!(letter, '\\' | '[' | ']' | '*' | '_' | '`' | '<' | '~') {
            words.push('\\');
        }
        words.push(letter);
    }
    let mark = if seen { "!" } else { "" };
    (json!({"url": path, "file_name": name}), format!("{mark}[{words}]({path})"))
}

/// Names an artifact of `org` for good, for what this computer keeps about
/// it, such as how far somebody heard it. It is another one for each member
/// who signs in here, and says nothing to whoever reads it.
pub fn artifact_scope(org: &OrgKey, me: &UserId, id: &str) -> String {
    let made = json!(["organization", org.org_id, org.origin, me.wire(), id]);
    format!("organization:{}", sha256_hex(&made.to_string()))
}

/// The row of an artifact that this window calls `name`. `content` is None
/// where only a list told of it so far.
pub fn artifact_row(name: &str, artifact: &OrgArtifactSummary, content: Option<&str>) -> Value {
    let (kind, fields) = shown_as(artifact, content);
    let mut row = taken(&artifact.payload, fields);
    let mut set = |field: &str, value: Value| row.insert(field.to_owned(), value);
    set("artifact_id", json!(name));
    // No computer has a chat of this name, so none is ever asked about it.
    set("session", json!(name));
    set("type", json!(kind));
    set("title", json!(artifact.title));
    set("summary", json!(artifact.summary));
    set("version_label", json!(artifact.version_label));
    set("revision", json!(artifact.revision));
    set("created_at", json!(artifact.created_at));
    set("updated_at", json!(artifact.updated_at));
    set("sha256", json!(artifact.sha256));
    if kind == "html_form" {
        set("read_only", json!(true));
        set("version", json!("1"));
    }
    if is_file(kind) {
        if let Some(file) = &artifact.media_id {
            set("url", json!(format!("/v1/media/{file}")));
        }
        if let Some(size) = artifact.size_bytes {
            set("size_bytes", json!(size));
        }
        let told = row.get("mime_type").and_then(Value::as_str).is_some_and(|told| !told.is_empty());
        if !told && !artifact.content_type.is_empty() {
            row.insert("mime_type".to_owned(), json!(artifact.content_type));
        }
    }
    // A recording is played, so what was said about one stands in its summary,
    // unless its kind is known: then it only says its fields in words.
    let recording = matches!(kind, "audio" | "video");
    if recording && !is_known(&artifact.kind) {
        let mut told: Vec<&str> = [artifact.summary.trim(), content.unwrap_or_default().trim()].into();
        told.dedup();
        told.retain(|told| !told.is_empty());
        row.insert("summary".to_owned(), json!(told.join("\n\n")));
    }
    // What came as its text is a text, or says in words what the fields of
    // its kind say, for an app that does not know the kind.
    let text = content.filter(|text| is_text(kind) || (artifact.kind.is_empty() && !recording && !text.is_empty()));
    if let Some(text) = text.map(|text| if text.is_empty() { within(artifact).unwrap_or_default() } else { text }) {
        // Without a word of its own, its text is in the file.
        if let Some(file) = artifact.media_id.as_deref().filter(|_| is_text(kind) && !text.is_empty()) {
            let (mut beside, link) = beside(artifact, file);
            // Nobody wrote the link, so it stands apart from what was written.
            if kind != "html_form" && !text.contains(&format!("](/v1/media/{file}")) {
                beside["link"] = json!(link);
            }
            row.insert("beside".to_owned(), beside);
        }
        let text = if artifact.kind == TRANSCRIPT { with_times(text) } else { text.to_owned() };
        row.insert("content".to_owned(), json!(text));
        if artifact.text_file.is_some() {
            // Too long to be sent, so nobody here writes in it.
            row.insert("text_file".to_owned(), json!(true));
        }
    }
    // It stays when the text was read, so that a card knows its page again.
    if is_text(kind) {
        row.insert("content_omitted".to_owned(), json!({"reason": "summary", "bytes": artifact.size_bytes}));
    }
    let known = |status: &str| matches!(status, "active" | "ready" | "completed" | "failed" | "cancelled");
    if !row.get("status").and_then(Value::as_str).is_some_and(known) {
        row.insert("status".to_owned(), json!("ready"));
    }
    Value::Object(row)
}

/// What was said in a call.
const TRANSCRIPT: &str = "call_transcript";
/// How much of a call stands under one heading.
const PART_MS: i64 = 5 * 60_000;

/// When a line of a transcript was said, such as `**alice** 00:03  Hello`.
fn said_at(line: &str) -> Option<i64> {
    let clock = line.strip_prefix("**")?.split_once("** ")?.1.split(' ').next()?;
    let parts: Vec<i64> = clock.split(':').map(|part| part.parse().ok().filter(|_| part.len() <= 2)).collect::<Option<_>>()?;
    matches!(parts.len(), 2 | 3).then(|| parts.iter().fold(0, |all, part| all * 60 + part) * 1_000)
}

/// A long call has a heading every few minutes, so that the outline beside it
/// leads to a time.
fn with_times(text: &str) -> String {
    let (mut all, mut part) = (String::with_capacity(text.len() + 64), 0);
    for line in text.split_inclusive('\n') {
        if let Some(now) = said_at(line).map(|at| at / PART_MS).filter(|now| *now > part) {
            part = now;
            let minutes = part * PART_MS / 60_000;
            let clock = if minutes < 60 { format!("{minutes:02}:00") } else { format!("{}:{:02}:00", minutes / 60, minutes % 60) };
            all.push_str(&format!("\n## {clock}\n\n"));
        }
        all.push_str(line);
    }
    all
}

/// These fields, where they hold what they may hold.
fn taken(from: &Map<String, Value>, fields: &[Field]) -> Map<String, Value> {
    fields.iter().filter_map(|(name, holds)| Some(((*name).to_owned(), held(from.get(*name)?, *holds)?))).collect()
}

fn held(value: &Value, holds: Holds) -> Option<Value> {
    let plain = |value: &Value| match value {
        Value::Array(_) | Value::Object(_) => json!(""),
        value => value.clone(),
    };
    match holds {
        Text => value.is_string().then(|| value.clone()),
        Number => value.is_number().then(|| value.clone()),
        File => media_id(value.as_str()?).map(|_| value.clone()),
        Link => value.as_str()?.starts_with("https://").then(|| value.clone()),
        Cells => Some(value.as_array()?.iter().map(plain).collect()),
        Lines => Some(value.as_array()?.iter().filter_map(Value::as_array).map(|line| line.iter().map(plain).collect::<Value>()).collect()),
        One(fields) => Some(Value::Object(taken(value.as_object()?, fields))),
        Rows(fields, of_use) => {
            let rows = value.as_array()?.iter().filter_map(Value::as_object).map(|from| (from, taken(from, fields)));
            Some(rows.filter(|(from, row)| of_use(from, row)).map(|(_, row)| Value::Object(row)).collect())
        }
    }
}
