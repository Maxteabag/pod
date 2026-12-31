//! Two versions of an artifact that were made from the same one, put together into one.
//!
//! It is arithmetic: the same three always give the same answer, and no model reads or writes any
//! of it. The server puts together what two members changed at once, and a Host what its owner has
//! and the others do not see. Both have to come to the same, so `contract/org/fixtures/merge-v1`
//! says for each case what is right.
mod files;
mod page;
mod text;

pub use files::{each_text, files_in, ADDRESS};
pub use page::is_whole;
pub use text::lines;

use serde_json::{Map, Value};

/// What stands in a version of an artifact, whoever made it and whenever.
#[derive(Debug, Clone, PartialEq)]
pub struct Version {
    pub kind: Option<String>,
    pub title: String,
    pub summary: String,
    pub version_label: Option<String>,
    pub content_type: String,
    pub content: String,
    /// The file beside its text, or in place of one.
    pub file: Option<String>,
    /// Everything else that it holds: an object, or null.
    pub payload: Value,
}

/// What two versions came to.
#[derive(Debug, Clone, PartialEq)]
pub struct Merged {
    pub version: Version,
    /// Both had changed the files, and those of the version that stood gave way.
    pub replaced: bool,
}

/// What a version is and says, without its other parts.
type Said<'a> = (&'a Option<String>, &'a String, &'a String);

impl Version {
    /// Whether it is a text. One that has none is what its file is.
    fn is_text(&self) -> bool {
        let is_file = self.content.is_empty() && self.file.is_some();
        !is_file && is_of(&self.content_type, "text/")
    }

    fn has_files(&self) -> bool {
        let mut named = self.file.is_some();
        each_text(&self.payload, &mut |text| {
            named = named || files_in(text).next().is_some();
        });
        named
    }

    fn said(&self) -> Said<'_> {
        (&self.kind, &self.content_type, &self.content)
    }

    fn says(&mut self, (kind, content_type, content): Said<'_>) {
        self.kind.clone_from(kind);
        self.content_type.clone_from(content_type);
        self.content.clone_from(content);
    }

    /// The files with all that belongs to them. Where not every version is a text, what the
    /// artifact is belongs to its file too.
    fn files(&self, all_text: bool) -> (&Option<String>, &Value, Option<Said<'_>>) {
        let said = (!all_text).then(|| self.said());
        (&self.file, &self.payload, said)
    }
}

fn is_of(content_type: &str, begins: &str) -> bool {
    let start = content_type.trim_start().get(..begins.len());
    start.is_some_and(|start| start.eq_ignore_ascii_case(begins))
}

/// Leaves in `mine` what is to stand where only one of the two changed anything, or both the
/// same. Where each did in its own way, that is `mine`, and the answer is `false`.
fn settled<T: PartialEq + Clone>(base: &T, mine: &mut T, theirs: &T) -> bool {
    if mine == base {
        *mine = theirs.clone();
    }
    mine == theirs || theirs == base
}

/// Puts together what two made of `base`: `mine` is given now, and `theirs` is what stands.
///
/// A title, a summary and a label are one thing each. A text goes by its lines, and the payload by
/// its fields. Where there are files, the file and the payload are one thing, for chapters belong
/// to their recording: if both changed that, `mine` stands, and so it does for what else both
/// changed but the text. Of anything that both changed otherwise, each in its own way, nothing is
/// decided here, and `Err` says what it is.
pub fn versions(
    base: &Version,
    mine: &Version,
    theirs: &Version,
) -> Result<Merged, Vec<&'static str>> {
    let all = [base, mine, theirs];
    let has_files = all.iter().any(|version| version.has_files());
    let all_text = all.iter().all(|version| version.is_text());
    let mut version = mine.clone();

    let mut replaced = false;
    if has_files {
        let mut stands = mine.files(all_text);
        replaced = !settled(&base.files(all_text), &mut stands, &theirs.files(all_text));
        let (file, payload, said) = stands;
        version.file.clone_from(file);
        version.payload.clone_from(payload);
        if let Some(said) = said {
            version.says(said);
        }
    }

    let label = &mut version.version_label;
    let label = settled(&base.version_label, label, &theirs.version_label);
    let title = settled(&base.title, &mut version.title, &theirs.title);
    let summary = settled(&base.summary, &mut version.summary, &theirs.summary);
    let mut conflicts = Vec::new();
    for (name, is_settled) in [
        ("title", title),
        ("summary", summary),
        ("version_label", label),
    ] {
        if !is_settled && !replaced {
            conflicts.push(name);
        }
    }

    if all_text || !has_files {
        let mut said = mine.said();
        if settled(&base.said(), &mut said, &theirs.said()) {
            version.says(said);
        } else if let Some(content) = all_text.then(|| by_line(base, mine, theirs)).flatten() {
            version.content = content;
        } else {
            conflicts.push("content");
        }
    }

    if !has_files && !settled(&base.payload, &mut version.payload, &theirs.payload) {
        match by_field(&base.payload, &mine.payload, &theirs.payload) {
            Some(fields) => version.payload = Value::Object(fields),
            None => conflicts.push("payload"),
        }
    }
    if conflicts.is_empty() {
        Ok(Merged { version, replaced })
    } else {
        Err(conflicts)
    }
}

/// The text of both, where they changed different lines of the same kind of text.
fn by_line(base: &Version, mine: &Version, theirs: &Version) -> Option<String> {
    let form = |version: &Version| (version.kind.clone(), version.content_type.clone());
    if form(mine) != form(base) || form(theirs) != form(base) {
        return None;
    }
    let content = lines(&base.content, &mine.content, &theirs.content)?;
    // Line by line a page can come apart: one closes a box that the other moved.
    let comes_apart = is_of(&base.content_type, "text/html")
        && is_whole(&mine.content)
        && is_whole(&theirs.content)
        && !is_whole(&content);
    (!comes_apart).then_some(content)
}

/// The fields of both, each by itself.
fn by_field(base: &Value, mine: &Value, theirs: &Value) -> Option<Map<String, Value>> {
    let mut made = Map::new();
    let names = [mine, theirs].into_iter().filter_map(Value::as_object);
    for name in names.flat_map(Map::keys) {
        let mut value = mine.get(name);
        if !settled(&base.get(name), &mut value, &theirs.get(name)) {
            return None;
        }
        if let Some(value) = value {
            made.insert(name.clone(), value.clone());
        }
    }
    Some(made)
}
