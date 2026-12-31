//! The chapters of a recording: up to three layers of them, kept as one list in playing order.
//!
//! `chapters` holds only what plays, so its positions are what a player steps through, what a
//! saved place names and what the listening history counts. A heading with no audio of its own
//! ("Act I") stands in `chapter_sections`, beside the first chapter under it. A client that
//! knows neither layers nor headings therefore still plays the book from end to end, and a
//! heading added to a book moves nobody's place in it.
//!
//! What is sent may be a tree (`children`), a list with a `level` on each row and headings
//! marked `is_section`, or the kept form itself. All three are read into the same rows, and
//! what is kept reads back as itself.

use clarp_artifacts::model::{AUDIO_SECTIONS, MAX_AUDIO_CHAPTER_DEPTH};
use serde_json::{Map, Value, json};

use crate::media::MediaBook;

use super::validate::{is_named, is_org_media, media_id, require_published};
use super::{Refused, SAFE_INTEGER, Why, chapter_thumbnails};

pub(super) fn bad(message: impl Into<String>) -> Refused {
    Refused {
        why: Why::BadRequest,
        message: message.into(),
    }
}

fn invalid(path: &str, field: &str) -> Refused {
    bad(format!("invalid payload {path}.{field}"))
}

/// What the files that chapters name are held against.
#[derive(Clone, Copy)]
pub(super) enum Files<'a> {
    /// Those their agent published: chapters are made of nothing else.
    Published(&'a MediaBook),
    /// Those too, and the files of an organization that stand in the artifact already: others
    /// put them there, and who changes something else of it leaves them.
    Kept(&'a MediaBook, &'a Map<String, Value>),
    /// Nothing: they were held against them when they were published, and only how they are
    /// named is read again.
    Named,
}

impl Files<'_> {
    /// Whether this is a file of an organization that is there already.
    pub(super) fn has(self, url: &str) -> bool {
        match self {
            Files::Kept(_, there) => is_org_media(url) && there.values().any(|it| names(it, url)),
            _ => false,
        }
    }
}

/// Whether a value is this address, or has it somewhere in it.
fn names(value: &Value, url: &str) -> bool {
    match value {
        Value::String(text) => text == url,
        Value::Array(several) => several.iter().any(|one| names(one, url)),
        Value::Object(fields) => fields.values().any(|one| names(one, url)),
        _ => false,
    }
}

/// A chapter or a heading as it was sent, in the order of the whole book.
struct Row {
    /// Where it was sent, for the words of a refusal.
    path: String,
    /// Its position in the `chapters` that were sent; none for a child and a kept heading.
    sent: Option<usize>,
    level: usize,
    section: bool,
    fields: Map<String, Value>,
    /// Where the first chapter below it begins in the same file: its own audio ends there.
    ends_by: Option<i64>,
}

impl Row {
    fn url(&self) -> Option<&str> {
        self.fields
            .get("url")
            .and_then(Value::as_str)
            .filter(|url| !url.is_empty())
    }

    fn number(&self, field: &str) -> Option<i64> {
        self.fields.get(field).and_then(Value::as_i64)
    }

    /// The length it gives itself.
    fn length(&self) -> Option<i64> {
        self.number("duration_ms")
            .or_else(|| self.number("end_ms")?.checked_sub(self.number("start_ms")?))
    }

    fn title(&self) -> Result<String, Refused> {
        self.fields
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| invalid(&self.path, "title"))
    }
}

fn level_of(fields: &Map<String, Value>, path: &str) -> Result<Option<usize>, Refused> {
    match fields.get("level") {
        None | Some(Value::Null) => Ok(None),
        Some(level) => level
            .as_u64()
            .and_then(|level| usize::try_from(level).ok())
            .filter(|level| *level < MAX_AUDIO_CHAPTER_DEPTH)
            .map(Some)
            .ok_or_else(|| {
                bad(format!(
                    "payload {path}.level must be 0, 1 or 2: chapters have at most {MAX_AUDIO_CHAPTER_DEPTH} layers"
                ))
            }),
    }
}

/// Adds what was sent at `path` to the rows, and its children after it. `level` is where a
/// child stands; a row of the list itself says so with its own.
fn collect(
    value: Value,
    path: String,
    sent: Option<usize>,
    level: usize,
    rows: &mut Vec<Row>,
) -> Result<(), Refused> {
    let Value::Object(mut fields) = value else {
        return Err(bad(format!("payload {path} must be an object")));
    };
    if level >= MAX_AUDIO_CHAPTER_DEPTH {
        return Err(bad(format!(
            "payload {path} is nested too deep: chapters have at most {MAX_AUDIO_CHAPTER_DEPTH} layers"
        )));
    }
    let said = level_of(&fields, &path)?;
    let level = match sent {
        Some(_) => said.unwrap_or(0),
        None if said.is_some_and(|said| said != level) => return Err(invalid(&path, "level")),
        None => level,
    };
    let children = match fields.remove("children") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(children)) => children,
        Some(_) => return Err(invalid(&path, "children")),
    };
    let section = match fields.remove("is_section") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(section)) => section,
        Some(_) => return Err(invalid(&path, "is_section")),
    };
    rows.push(Row {
        path: path.clone(),
        sent,
        level,
        section,
        fields,
        ends_by: None,
    });
    for (at, child) in children.into_iter().enumerate() {
        let path = format!("{path}.children[{at}]");
        collect(child, path, None, level + 1, rows)?;
    }
    Ok(())
}

/// Puts kept headings back before the chapters they stand at.
fn with_sections(rows: Vec<Row>, sections: Vec<Value>) -> Result<Vec<Row>, Refused> {
    if sections.is_empty() {
        return Ok(rows);
    }
    if rows.iter().any(|row| row.section || row.sent.is_none()) {
        return Err(bad(format!(
            "send headings inside payload chapters (children or is_section) or as {AUDIO_SECTIONS}, not both"
        )));
    }
    let mut headings = Vec::with_capacity(sections.len());
    let mut before = 0;
    for (at, section) in sections.into_iter().enumerate() {
        let path = format!("{AUDIO_SECTIONS}[{at}]");
        let Value::Object(mut fields) = section else {
            return Err(bad(format!("payload {path} must be an object")));
        };
        let first = fields
            .get("first_chapter_index")
            .and_then(Value::as_u64)
            .and_then(|first| usize::try_from(first).ok())
            .filter(|first| (before..rows.len()).contains(first))
            .ok_or_else(|| invalid(&path, "first_chapter_index"))?;
        before = first;
        let level = level_of(&fields, &path)?.unwrap_or(0);
        // The rest is what the Host counts, and is counted anew.
        fields.retain(|field, _| field == "title" || field == chapter_thumbnails::FIELD);
        headings.push((
            first,
            Row {
                path,
                sent: None,
                level,
                section: true,
                fields,
                ends_by: None,
            },
        ));
    }
    let mut headings = headings.into_iter().peekable();
    let mut whole = Vec::new();
    for (at, row) in rows.into_iter().enumerate() {
        while let Some((_, heading)) = headings.next_if(|(first, _)| *first == at) {
            whole.push(heading);
        }
        whole.push(row);
    }
    Ok(whole)
}

/// The row each row stands under, when every level follows from the one before it.
fn parents(rows: &mut [Row]) -> Result<Vec<Option<usize>>, Refused> {
    let mut open: [Option<usize>; MAX_AUDIO_CHAPTER_DEPTH] = [None; MAX_AUDIO_CHAPTER_DEPTH];
    let mut parents = Vec::with_capacity(rows.len());
    let mut deepest = 0;
    for at in 0..rows.len() {
        let level = rows[at].level;
        if level > deepest {
            return Err(bad(format!(
                "payload {}.level is {level}, but no level {} chapter stands before it",
                rows[at].path,
                level - 1
            )));
        }
        let parent = level.checked_sub(1).and_then(|above| open[above]);
        let named = rows[at].fields.remove("parent_index");
        // The place of a child in a tree is said by the tree.
        if rows[at].sent.is_some()
            && let Some(named) = named.filter(|named| !named.is_null())
        {
            let stands = parent.and_then(|parent| rows[parent].sent);
            if stands.is_none() || named.as_u64() != stands.map(|sent| sent as u64) {
                return Err(bad(format!(
                    "payload {}.parent_index does not name the chapter it stands under",
                    rows[at].path
                )));
            }
        }
        open[level] = Some(at);
        deepest = level + 1;
        parents.push(parent);
    }
    Ok(parents)
}

/// Finds the headings: the rows marked so, and those with rows below them that have nothing
/// of their own to play.
fn find_sections(rows: &mut [Row], main: &str) -> Result<(), Refused> {
    let tracks = rows.iter().any(|row| row.url().is_some());
    // The first chapter after the row at hand: its file, and where it begins there.
    let mut next: Option<(String, Option<i64>)> = None;
    for at in (0..rows.len()).rev() {
        let above = rows
            .get(at + 1)
            .is_some_and(|below| below.level > rows[at].level);
        let row = &mut rows[at];
        let start = row.number("start_ms");
        let begins_with = next.as_ref().filter(|(file, _)| {
            above && start.is_some() && row.url().unwrap_or(main) == file.as_str()
        });
        let begins_with = begins_with.and_then(|(_, first)| *first);
        if row.section {
            if !above {
                return Err(bad(format!(
                    "payload {} is a section with no chapter under it",
                    row.path
                )));
            }
            if row.url().is_some() {
                return Err(bad(format!(
                    "payload {} is a section and cannot have a url",
                    row.path
                )));
            }
        } else if above {
            let length = row.length();
            let silent = row.url().is_none()
                && (!row.fields.contains_key("start_ms")
                    || length == Some(0)
                    || (tracks && length.is_none()));
            row.section = silent || (begins_with.is_some() && begins_with == start);
            row.ends_by = begins_with.filter(|first| start.is_some_and(|start| *first > start));
        }
        if !row.section {
            next = Some((row.url().unwrap_or(main).to_owned(), start));
        }
    }
    Ok(())
}

/// A chapter as it is kept, and its length where that is known.
fn chapter(row: &Row, files: Files<'_>) -> Result<(Map<String, Value>, Option<i64>), Refused> {
    let path = &row.path;
    let string = |field: &str| {
        row.fields
            .get(field)
            .map(|value| value.as_str().ok_or_else(|| invalid(path, field)))
            .transpose()
    };
    let integer = |field: &str, min: i64| {
        row.fields
            .get(field)
            .map(|value| {
                value
                    .as_i64()
                    .filter(|number| (min..=SAFE_INTEGER).contains(number))
                    .ok_or_else(|| invalid(path, field))
            })
            .transpose()
    };
    let title = row.title()?;
    let start = integer("start_ms", 0)?.ok_or_else(|| invalid(path, "start_ms"))?;
    let mut end = integer("end_ms", start)?;
    let mut duration = integer("duration_ms", 0)?.or_else(|| end.map(|end| end - start));
    let mime = string("mime_type")?;
    if mime.is_some_and(|mime| !mime.starts_with("audio/")) {
        return Err(invalid(path, "mime_type"));
    }
    let name = string("file_name")?;
    if name.is_some_and(|name| name.chars().count() > 260) {
        return Err(invalid(path, "file_name"));
    }
    if let Some(url) = string("url")?.filter(|url| !url.is_empty()) {
        match files {
            _ if files.has(url) => {}
            Files::Published(published) | Files::Kept(published, _) => {
                require_published("audio", url, mime, name, published)
                    .map_err(|why| bad(format!("payload {path}: {}", why.message)))?;
            }
            Files::Named if !is_named(url) => return Err(invalid(path, "url")),
            Files::Named => {}
        }
    }
    // A part is often given the length of all it holds. What is below it is counted there.
    if let Some(by) = row.ends_by {
        end = end.map(|end| end.min(by));
        duration = duration.map(|duration| duration.min(by - start));
    }
    let mut kept = row.fields.clone();
    for field in ["level", "parent_section_index", chapter_thumbnails::FIELD] {
        kept.remove(field);
    }
    kept.insert("title".into(), json!(title));
    if let Some(url) = chapter_thumbnails::of(&row.fields, path, files)? {
        kept.insert(chapter_thumbnails::FIELD.into(), json!(url));
    }
    for (field, value) in [("end_ms", end), ("duration_ms", duration)] {
        if let Some(value) = value {
            kept.insert(field.into(), json!(value));
        }
    }
    Ok((kept, duration))
}

/// Checks the chapters of an audio payload and makes them what is kept.
pub(super) fn normalize(
    kind: &str,
    payload: &mut Map<String, Value>,
    files: Files<'_>,
) -> Result<(), Refused> {
    match kind {
        "audio" => read(payload, files),
        _ => Ok(()),
    }
}

fn read(payload: &mut Map<String, Value>, files: Files<'_>) -> Result<(), Refused> {
    let sections = match payload.remove(AUDIO_SECTIONS) {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(sections)) => sections,
        Some(_) => {
            return Err(bad(format!("payload {AUDIO_SECTIONS} must be an array")));
        }
    };
    let Some(given) = payload.remove("chapters") else {
        return if sections.is_empty() {
            Ok(())
        } else {
            Err(bad(format!(
                "payload {AUDIO_SECTIONS} needs the chapters under them"
            )))
        };
    };
    let Value::Array(given) = given else {
        return Err(bad("payload chapters must be an array"));
    };
    let mut rows = Vec::with_capacity(given.len());
    for (at, value) in given.into_iter().enumerate() {
        collect(value, format!("chapters[{at}]"), Some(at), 0, &mut rows)?;
    }
    let mut rows = with_sections(rows, sections)?;
    let parents = parents(&mut rows)?;
    let main = payload.get("url").and_then(Value::as_str).unwrap_or("");
    find_sections(&mut rows, main)?;

    let layered = rows.iter().any(|row| row.level > 0);
    let tracks = rows.iter().any(|row| row.url().is_some());
    let mut chapters: Vec<Map<String, Value>> = Vec::new();
    let mut headings: Vec<Map<String, Value>> = Vec::new();
    // Of each row: its position among its own kind, and its length.
    let mut places = Vec::with_capacity(rows.len());
    for row in &rows {
        if row.section {
            let mut heading = Map::from_iter([
                ("title".to_owned(), json!(row.title()?)),
                ("first_chapter_index".to_owned(), json!(chapters.len())),
            ]);
            if let Some(url) = chapter_thumbnails::of(&row.fields, &row.path, files)? {
                heading.insert(chapter_thumbnails::FIELD.into(), json!(url));
            }
            places.push((headings.len(), None));
            headings.push(heading);
        } else {
            let (kept, duration) = chapter(row, files)?;
            places.push((chapters.len(), duration));
            chapters.push(kept);
        }
    }
    for (at, row) in rows.iter().enumerate() {
        let (place, _) = places[at];
        let kept = if row.section {
            &mut headings[place]
        } else {
            &mut chapters[place]
        };
        kept.insert("index".into(), json!(place));
        if layered {
            kept.insert("level".into(), json!(row.level));
        }
        if let Some(parent) = parents[at] {
            let field = if rows[parent].section {
                "parent_section_index"
            } else {
                "parent_index"
            };
            kept.insert(field.into(), json!(places[parent].0));
        }
        if row.section {
            let below = || {
                (at + 1..rows.len())
                    .take_while(|below| rows[*below].level > row.level)
                    .filter(|below| !rows[*below].section)
            };
            kept.insert("chapter_count".into(), json!(below().count()));
            let length: Option<i64> = below().map(|below| places[below].1).sum();
            if let Some(length) = length.filter(|length| *length <= SAFE_INTEGER) {
                kept.insert("duration_ms".into(), json!(length));
            }
        }
    }
    let total: Option<i64> = rows
        .iter()
        .zip(&places)
        .filter(|(row, _)| !row.section)
        .map(|(_, (_, duration))| *duration)
        .sum();
    if tracks
        && !payload.contains_key("duration_ms")
        && let Some(total) = total
    {
        if total > SAFE_INTEGER {
            return Err(bad("total chapter duration is outside the supported range"));
        }
        payload.insert("duration_ms".into(), json!(total));
    }
    payload.insert("chapters".into(), json!(chapters));
    if !headings.is_empty() {
        payload.insert(AUDIO_SECTIONS.into(), json!(headings));
    }
    Ok(())
}

/// Whether chapters that were published once can be shown: they read back as themselves, and
/// `here` knows every file they play, but for those of an organization. A picture that is gone by
/// now is no reason to hide them.
pub(super) fn hold(kind: &str, payload: &Map<String, Value>, here: &dyn Fn(&str) -> bool) -> bool {
    let Some(chapters) = payload.get("chapters").filter(|_| kind == "audio") else {
        return false;
    };
    let mut checked = payload.clone();
    let mut played = chapters
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|chapter| {
            let url = chapter["url"].as_str()?;
            (!url.is_empty()).then_some(url)
        });
    played.all(|url| is_org_media(url) || media_id(url).is_some_and(here))
        && read(&mut checked, Files::Named).is_ok()
        && &checked == payload
}

/// Takes a patch of the chapters: the headings that stood at the old ones go with them, and
/// come back with a patch that names them.
pub(super) fn before_patch(kind: &str, kept: &mut Map<String, Value>, patch: &Value) {
    if kind == "audio" && patch.get("chapters").is_some() {
        kept.remove(AUDIO_SECTIONS);
    }
}

/// Refuses a patch that would leave a chapter without its file in a book where each has its
/// own: it would play the first track there. A patch that names another file for the book itself
/// makes it a book of that one.
pub(super) fn keep_files(
    kind: &str,
    was: &Map<String, Value>,
    next: &Map<String, Value>,
    patch: &Map<String, Value>,
) -> Result<(), Refused> {
    let another = patch.get("url").filter(|url| was.get("url") != Some(*url));
    if kind != "audio" || another.is_some() {
        return Ok(());
    }
    let filed = |chapter: &Value| chapter["url"].as_str().is_some_and(|url| !url.is_empty());
    let chapters = |payload: &Map<String, Value>| {
        payload
            .get("chapters")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let was = chapters(was);
    if was.is_empty() || !was.iter().all(filed) {
        return Ok(());
    }
    match chapters(next).iter().position(|chapter| !filed(chapter)) {
        Some(at) => Err(bad(format!(
            "payload chapters[{at}] has no url: every chapter of this audiobook has a file of its own"
        ))),
        None => Ok(()),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    /// A book in one file, as it is kept.
    fn kept(chapters: Value) -> Result<Map<String, Value>, String> {
        let mut payload = Map::new();
        payload.insert("url".into(), json!("/media/book"));
        payload.insert("chapters".into(), chapters);
        again(payload)
    }

    fn again(mut payload: Map<String, Value>) -> Result<Map<String, Value>, String> {
        normalize(
            "audio",
            &mut payload,
            Files::Published(&MediaBook::default()),
        )
        .map_err(|why| {
            assert_eq!(why.why, Why::BadRequest);
            why.message
        })?;
        Ok(payload)
    }

    #[test]
    fn a_tree_and_a_levelled_list_are_kept_as_the_same_list() {
        let tree = kept(json!([
            {"title": "Part II", "start_ms": 0, "duration_ms": 3_000, "children": [
                {"title": "1. Embrace Reality", "start_ms": 3_000, "duration_ms": 125_000, "children": [
                    {"title": "1.1", "start_ms": 128_000}, {"title": "1.2", "start_ms": 320_000}
                ]},
                {"title": "2.", "start_ms": 358_000}
            ]},
            {"title": "Part III", "start_ms": 400_000}
        ]))
        .unwrap();
        let shape: Vec<_> = tree["chapters"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| {
                (
                    c["index"].clone(),
                    c["level"].clone(),
                    c.get("parent_index").cloned(),
                )
            })
            .collect();
        assert_eq!(
            json!(shape),
            json!([
                [0, 0, null],
                [1, 1, 0],
                [2, 2, 1],
                [3, 2, 1],
                [4, 1, 0],
                [5, 0, null]
            ])
        );
        assert!(tree["chapters"][0].get("children").is_none());
        assert!(!tree.contains_key(AUDIO_SECTIONS));
        let flat = kept(json!([
            {"title": "Part II", "start_ms": 0, "duration_ms": 3_000},
            {"title": "1. Embrace Reality", "start_ms": 3_000, "duration_ms": 125_000, "level": 1},
            {"title": "1.1", "start_ms": 128_000, "level": 2, "parent_index": 1},
            {"title": "1.2", "start_ms": 320_000, "level": 2},
            {"title": "2.", "start_ms": 358_000, "level": 1, "parent_index": 0},
            {"title": "Part III", "start_ms": 400_000, "level": 0, "parent_index": null}
        ]))
        .unwrap();
        assert_eq!(flat, tree);
        assert_eq!(again(tree.clone()).unwrap(), tree);
        // A book without layers says nothing of them.
        let plain = kept(json!([{"title": "One", "start_ms": 0, "level": 0}])).unwrap();
        assert_eq!(
            plain["chapters"],
            json!([{"index": 0, "title": "One", "start_ms": 0}])
        );
    }

    #[test]
    fn headings_stand_beside_the_chapters_and_come_back_as_sent() {
        let play = json!([
            {"title": "Act I", "children": [
                {"title": "Scene 1", "is_section": true, "children": [
                    {"title": "Part 1", "start_ms": 0, "duration_ms": 1_000},
                    {"title": "Part 2", "start_ms": 1_000, "duration_ms": 500}
                ]},
                {"title": "Scene 2", "start_ms": 1_500, "duration_ms": 700}
            ]},
            {"title": "Act II", "start_ms": 2_200, "end_ms": 9_000, "children": [
                {"title": "Scene 1", "start_ms": 2_200}
            ]}
        ]);
        let play = kept(play).unwrap();
        assert_eq!(
            play[AUDIO_SECTIONS],
            json!([
                {"index": 0, "title": "Act I", "level": 0, "first_chapter_index": 0,
                 "chapter_count": 3, "duration_ms": 2_200},
                {"index": 1, "title": "Scene 1", "level": 1, "parent_section_index": 0,
                 "first_chapter_index": 0, "chapter_count": 2, "duration_ms": 1_500},
                {"index": 2, "title": "Act II", "level": 0, "first_chapter_index": 3, "chapter_count": 1}
            ])
        );
        assert_eq!(play["chapters"].as_array().unwrap().len(), 4);
        assert_eq!(
            play["chapters"][2],
            json!({"index": 2, "title": "Scene 2", "level": 1, "parent_section_index": 0,
                "start_ms": 1_500, "duration_ms": 700})
        );
        assert_eq!(again(play.clone()).unwrap(), play);
        let flat = kept(json!([
            {"title": "Act I", "is_section": true},
            {"title": "Scene 1", "level": 1, "is_section": true, "parent_index": 0},
            {"title": "Part 1", "level": 2, "start_ms": 0, "duration_ms": 1_000, "parent_index": 1},
            {"title": "Part 2", "level": 2, "start_ms": 1_000, "duration_ms": 500},
            {"title": "Scene 2", "level": 1, "start_ms": 1_500, "duration_ms": 700},
            {"title": "Act II", "start_ms": 0, "duration_ms": 0},
            {"title": "Scene 1", "level": 1, "start_ms": 2_200}
        ]))
        .unwrap();
        assert_eq!(flat, play);
    }

    #[test]
    fn a_chapter_given_the_length_of_all_below_it_keeps_its_own_part() {
        let book = kept(json!([
            {"title": "Part", "start_ms": 0, "end_ms": 60_000, "children": [
                {"title": "One", "start_ms": 5_000, "duration_ms": 55_000}
            ]}
        ]))
        .unwrap();
        assert_eq!(book["chapters"][0]["duration_ms"], 5_000);
        assert_eq!(book["chapters"][0]["end_ms"], 5_000);
        assert_eq!(again(book.clone()).unwrap(), book);
    }

    #[test]
    fn layers_that_do_not_follow_are_refused() {
        let one = |level: Value| json!({"title": "A", "start_ms": 0, "level": level});
        let leaf = json!({"title": "A", "start_ms": 0});
        let under = |child: Value| json!({"title": "A", "start_ms": 0, "children": [child]});
        for (chapters, says) in [
            (json!([one(json!(3))]), "at most 3 layers"),
            (json!([one(json!(-1))]), "level must be 0, 1 or 2"),
            (json!([one(json!("1"))]), "level must be 0, 1 or 2"),
            (
                json!([one(json!(1))]),
                "chapters[0].level is 1, but no level 0",
            ),
            (
                json!([one(json!(0)), one(json!(2))]),
                "chapters[1].level is 2, but no level 1",
            ),
            (
                json!([under(under(under(leaf.clone())))]),
                "at most 3 layers",
            ),
            (
                json!([under(one(json!(0)))]),
                "chapters[0].children[0].level",
            ),
            (
                json!([under(json!({"title": "", "start_ms": 0}))]),
                "chapters[0].children[0].title",
            ),
            (
                json!([{"title": "A", "start_ms": 0, "children": {}}]),
                "children",
            ),
            (
                json!([{"title": "A", "is_section": true}]),
                "no chapter under it",
            ),
            (json!([{"title": "A", "is_section": 1}]), "is_section"),
            (
                json!([{"title": "A", "is_section": true, "url": "/media/a", "children": [leaf]}]),
                "cannot have a url",
            ),
            (
                json!([leaf, {"title": "B", "start_ms": 1, "level": 1, "parent_index": 1}]),
                "parent_index",
            ),
            (
                json!([leaf, {"title": "B", "start_ms": 1, "parent_index": 0}]),
                "parent_index",
            ),
        ] {
            let why = kept(chapters.clone()).expect_err(&chapters.to_string());
            assert!(why.contains(says), "{why:?} does not say {says:?}");
        }
        // As many as the book has, each under its whole title.
        let title = "é".repeat(1_000);
        let many = vec![json!({"title": title, "start_ms": 0}); 1_200];
        let whole = kept(json!(many)).unwrap();
        let rows = whole["chapters"].as_array().unwrap();
        assert_eq!((rows.len(), &rows[1_199]["title"]), (1_200, &json!(title)));
        for (sections, says) in [
            (json!({}), "must be an array"),
            (
                json!([{"title": "A", "first_chapter_index": 1}]),
                "first_chapter_index",
            ),
            (
                json!([{"title": "A", "first_chapter_index": 0}]),
                "no chapter under it",
            ),
        ] {
            let mut payload = Map::new();
            payload.insert("chapters".into(), json!([leaf]));
            payload.insert(AUDIO_SECTIONS.into(), sections);
            let why = again(payload).unwrap_err();
            assert!(why.contains(says), "{why:?} does not say {says:?}");
        }
    }
}
