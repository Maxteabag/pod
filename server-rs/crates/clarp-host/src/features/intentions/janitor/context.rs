use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::{Row, clip, shown};

fn upload(word: &str) -> Option<&Path> {
    let token = word.trim_matches(['(', ')', '[', ']', '<', '>', '"', '\'', '`', ',', ';']);
    let path = Path::new(token.strip_prefix("file://").unwrap_or(token));
    (path.is_absolute() && token.contains("/uploads/")).then_some(path)
}

pub(super) fn images(rows: &[Row]) -> Vec<PathBuf> {
    let mut seen = std::collections::HashSet::new();
    let mut paths = Vec::new();
    for row in rows.iter().filter(|r| r.user) {
        let visible = clip(&row.text, 16000);
        let complete = if visible.len() < row.text.len() {
            visible
                .rsplit_once(char::is_whitespace)
                .map_or("", |(head, _)| head)
        } else {
            visible
        };
        for path in complete.split_whitespace().filter_map(upload) {
            if seen.insert(path) {
                paths.push(path.to_owned());
            }
        }
    }
    paths
}

pub(super) fn prompt(text: &str, chars: usize) -> String {
    let mut cleaned = String::new();
    for piece in text.split_inclusive(char::is_whitespace) {
        let word = piece.trim_end();
        if upload(word).is_some() {
            cleaned.push_str("[attachment]");
            cleaned.push_str(&piece[word.len()..]);
        } else {
            cleaned.push_str(piece);
        }
    }
    shown(&cleaned, chars).into_owned()
}

pub(super) fn messages(rows: &[Row]) -> Vec<Value> {
    rows.iter()
        .map(|r| {
            if r.user {
                json!({
                    "id": r.id,
                    "role": "user",
                    "at_ms": r.at_ms,
                    "text": prompt(&r.text, 16000),
                })
            } else if r.is_note {
                json!({
                    "id": r.id,
                    "role": "assistant",
                    "type": "note",
                    "at_ms": r.at_ms,
                    "text": shown(&r.text, 16000),
                })
            } else {
                json!({
                    "id": r.id,
                    "role": "assistant",
                    "at_ms": r.at_ms,
                    "text": shown(&r.text, 16000),
                })
            }
        })
        .collect()
}
