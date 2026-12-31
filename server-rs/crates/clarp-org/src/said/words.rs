//! What has no text of its own, in words: for whoever does not know its kind.

use std::fmt::Write as _;

use serde_json::{Map, Value};

/// A table as a table, and every other field by its name.
pub(super) fn of(payload: &Map<String, Value>) -> String {
    let mut words = String::new();
    let list = |name: &str| payload.get(name).and_then(Value::as_array);
    if let (Some(columns), Some(rows)) = (list("columns"), list("rows")) {
        table(&mut words, columns, rows);
    }
    for (name, value) in payload {
        if matches!(name.as_str(), "columns" | "rows" | "metadata") {
            continue;
        }
        let name = name.replace('_', " ");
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

/// A block no line of the text can close.
fn fenced(text: &str) -> String {
    let mut fence = "```".to_owned();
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
    line(columns.iter().map(|_| "---".to_owned()).collect());
    for row in rows.iter().filter_map(Value::as_array) {
        line(row.iter().map(cell).collect());
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_table_and_a_release_are_told_in_words() {
        let table = json!({
            "columns": ["Place", "Count"],
            "rows": [["North | East", 2], ["South", 3]],
        });
        assert_eq!(
            of(table.as_object().unwrap()),
            "| Place | Count |\n| --- | --- |\n| North \\| East | 2 |\n| South | 3 |\n"
        );
        let release = json!({ "version": "1.2", "notes": "One\n```\nTwo", "metadata": { "a": 1 } });
        assert_eq!(
            of(release.as_object().unwrap()),
            "- **version**: 1.2\n\n**notes**\n\n````\nOne\n```\nTwo\n````\n"
        );
    }
}
