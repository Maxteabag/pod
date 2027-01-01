// i18n-screen: artifacts

use std::sync::OnceLock;

use clarp_core::tr;
use serde_json::Value;

pub fn text(value: &Value, key: &str) -> String {
    match value.get(key) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        _ => String::new(),
    }
}

/// Whether two lines say the same, however they are spaced.
pub(crate) fn same_words(a: &str, b: &str) -> bool {
    a.split_whitespace().eq(b.split_whitespace())
}

/// Borrow large bodies and patches while keeping the number-to-text fallback.
pub(super) fn body_text<'a>(artifact: &'a Value, key: &str) -> std::borrow::Cow<'a, str> {
    match artifact.get(key) {
        Some(Value::String(s)) => std::borrow::Cow::Borrowed(s),
        Some(Value::Number(n)) => std::borrow::Cow::Owned(n.to_string()),
        _ => std::borrow::Cow::Borrowed(""),
    }
}

pub fn number(value: &Value, key: &str) -> i64 {
    value
        .get(key)
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
        .unwrap_or(0)
}

/// The epoch second `ArtifactBridge.now` counts from: small integers Slint holds exactly.
pub fn epoch() -> i64 {
    static START: OnceLock<i64> = OnceLock::new();
    *START.get_or_init(|| chrono::Utc::now().timestamp())
}

/// Seconds on the cards' clock now.
pub fn clock_now() -> i32 {
    (chrono::Utc::now().timestamp() - epoch()) as i32
}

/// A directory's path stays under its root: relative, no "..".
pub fn relative_ok(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.starts_with('~')
        && std::path::Path::new(path)
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
}

pub fn host_path(url: &str) -> Option<&str> {
    (url.starts_with('/') && !url.starts_with("//")).then_some(url)
}

/// A render_spec row drawn natively for this client.
pub fn is_drawn_render_spec(artifact: &Value) -> bool {
    artifact.get("type").and_then(Value::as_str) == Some("render_spec")
        && (artifact.get("content_omitted").is_some() || artifact.get("catalog").is_some())
}

/// Before the target the time remaining, for a minute after it "Now", then the time since.
pub fn countdown(target: i64, now: i64) -> (String, String) {
    let delta = target - now;
    let clock = |seconds: i64| {
        let (days, rest) = (seconds / 86_400, seconds % 86_400);
        let hms = format!("{:02}:{:02}:{:02}", rest / 3600, rest % 3600 / 60, rest % 60);
        if days > 0 {
            let tag = clarp_core::i18n::current();
            let days = clarp_core::i18n::format::span(
                tag,
                clarp_core::i18n::format::Span::Days,
                &clarp_core::i18n::format::number(tag, days),
                "",
            );
            format!("{days} {hms}")
        } else {
            hms
        }
    };
    if delta > 0 {
        // i18n: countdown card, label above the time left
        (tr!("Remaining"), clock(delta))
    } else if delta > -60 {
        // i18n: countdown card, label once the target time is reached; with "Now" under it
        let label = tr!("Target reached");
        // i18n: countdown card, shown in place of the time for the first minute after the target (adverb)
        (label, tr!("countdown" => "Now"))
    } else {
        // i18n: countdown card, label above the time passed since the target
        (tr!("Since target"), clock(-delta))
    }
}

/// The status worth a badge (draft, failed, cancelled, expired).
pub fn badge(status: &str) -> String {
    match status {
        // i18n: artifact card, status badge (adjective)
        "draft" => tr!("badge" => "Draft"),
        // i18n: artifact card, status badge (past participle)
        "failed" => tr!("badge" => "Failed"),
        // i18n: artifact card, status badge (past participle)
        "cancelled" => tr!("badge" => "Cancelled"),
        // i18n: artifact card, status badge (past participle)
        "expired" => tr!("badge" => "Expired"),
        _ => String::new(),
    }
}

/// How large a file is ("12.5 KB"), and nothing where that is not known.
pub fn file_size(bytes: i64) -> String {
    let decimal = |value| clarp_core::i18n::format::decimal(clarp_core::i18n::current(), value, 1);
    match bytes {
        ..=0 => String::new(),
        // i18n: file card, the size of a very small file; {n} is how many bytes
        1..1024 => tr!("{n} byte" | "{n} bytes" % bytes),
        // i18n: file card, the file's size in kilobytes; {} is the number ("12.5")
        1024..0x10_0000 => tr!("{} KB", decimal(bytes as f64 / 1024.0)),
        // i18n: file card, the file's size in megabytes; {} is the number ("1.5")
        _ => tr!("{} MB", decimal(bytes as f64 / f64::from(1 << 20))),
    }
}

/// The label over a card: its kind ("Code change"), in the app's language.
pub fn card_label(kind: &str) -> String {
    match kind {
        // i18n: artifact card kind label: a story
        "story" => tr!("Story"),
        // i18n: artifact card kind label: a plan
        "plan" => tr!("Plan"),
        // i18n: artifact card kind label: a CI workflow run
        "workflow_run" => tr!("Workflow run"),
        // i18n: artifact card kind label: a software release (noun)
        "release" => tr!("Release"),
        // i18n: artifact card kind label: a file (noun)
        "file" => tr!("File"),
        // i18n: artifact card kind label: a video
        "video" => tr!("Video"),
        // i18n: artifact card kind label: a picture
        "image" => tr!("Image"),
        // i18n: artifact card kind label: an audio recording
        "audio" => tr!("Audio"),
        // i18n: artifact card kind label: a table or chart (noun)
        "data" => tr!("Data"),
        // i18n: artifact card kind label: a change to code
        "code_change" => tr!("Code change"),
        // i18n: artifact card kind label: a document
        "document" => tr!("Document"),
        // i18n: artifact card kind label: a research brief (noun)
        "research" => tr!("Research"),
        // i18n: artifact card kind label: a form to fill in (noun)
        "native_ui" => tr!("Form"),
        // i18n: Native artifact view. Form badge.
        "render_spec" | "html_form" => tr!("Form"),
        // i18n: artifact card kind label: a report (noun)
        "report" => tr!("Report"),
        // i18n: artifact card kind label: a countdown to a time
        "countdown" => tr!("Countdown"),
        // i18n: artifact card kind label: the browser an agent has open, handed to the user (noun)
        "browser_handoff" => tr!("Live browser"),
        // i18n: artifact card kind label: a decision to make (noun)
        "decision" => tr!("Decision"),
        // i18n: artifact card kind label: a question to answer (noun)
        "question" => tr!("Question"),
        // i18n: artifact card kind label: a folder
        "directory" => tr!("Directory"),
        // i18n: artifact card kind label: a web address (noun)
        "link" => tr!("Link"),
        // i18n: artifact card kind label: anything else (noun)
        "item" => tr!("Item"),
        other => clarp_core::text::sentence_case(&other.replace('_', " ")),
    }
}

/// Read-only HTML artifact, or an answer schema that asks nothing.
pub fn is_report(artifact: &Value) -> bool {
    if artifact.get("read_only").and_then(Value::as_bool) == Some(true) {
        return true;
    }
    let schema = artifact.get("answer_schema").unwrap_or(&Value::Null);
    let fields = schema
        .get("properties")
        .and_then(Value::as_object)
        .map(|p| p.len());
    fields == Some(0)
        || (fields.is_none() && schema.get("additionalProperties") == Some(&Value::Bool(false)))
}

/// A body's first lines as plain text: blocks separated by " · ", code omitted.
pub fn preview_text(markdown: &str) -> String {
    preview_prefix(markdown, usize::MAX)
}

/// Finish each Markdown block before clipping. A link or emphasis can span
/// lines, and the separator itself may straddle the card's character limit.
pub(super) fn preview_prefix(markdown: &str, mut remaining: usize) -> String {
    let mut fenced = false;
    let visible = markdown.lines().filter(|line| {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            return false;
        }
        !fenced
    });
    let mut out = String::new();
    let mut current = Vec::<&str>::new();
    for line in visible.chain(std::iter::once("")) {
        let trimmed = line.trim_start();
        let starts = trimmed.starts_with('#') || trimmed.starts_with("- ") || trimmed.starts_with("* ");
        if (trimmed.is_empty() || starts) && !current.is_empty() {
            let plain = match current.as_slice() {
                [single] => clarp_core::text::plain_preview_text(single),
                lines => clarp_core::text::plain_preview_text(&lines.join("\n")),
            };
            current.clear();
            if !plain.is_empty() {
                let separator = if out.is_empty() { "" } else { ", " };
                for part in [separator, plain.as_str()] {
                    if part.len() > remaining
                        && let Some((end, _)) = part.char_indices().nth(remaining)
                    {
                        out.push_str(&part[..end]);
                        return out;
                    }
                    out.push_str(part);
                    remaining -= part.chars().count();
                    if remaining == 0 {
                        return out;
                    }
                }
            }
        }
        if !trimmed.is_empty() {
            current.push(line);
        }
    }
    out
}

/// Scalar table cell formatting: true -> Yes, false -> No, null -> —.
pub fn scalar(value: &Value) -> String {
    match value {
        Value::Null => "—".into(),
        // i18n: table card, a yes/no cell
        Value::Bool(true) => tr!("answer" => "Yes"),
        // i18n: table card, a yes/no cell
        Value::Bool(false) => tr!("answer" => "No"),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// A data artifact's columns and rows as text, when it has columns.
pub fn table(artifact: &Value) -> Option<(Vec<String>, Vec<Vec<String>>)> {
    table_prefix(artifact, usize::MAX)
}

/// Format only the rows the caller will show. Row counts use the full array.
pub(super) fn table_prefix(artifact: &Value, limit: usize) -> Option<(Vec<String>, Vec<Vec<String>>)> {
    let columns: Vec<String> = artifact.get("columns")?.as_array()?.iter().map(scalar).collect();
    if columns.is_empty() {
        return None;
    }
    let rows = artifact
        .get("rows")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .take(limit)
                .map(|r| {
                    r.as_array()
                        .map(|cells| cells.iter().map(scalar).collect())
                        .unwrap_or_default()
                })
                .collect()
        })
        .unwrap_or_default();
    Some((columns, rows))
}

/// At most seven cells: six and what is left.
pub fn clipped_cells(cells: &[String], rest: impl Fn(usize) -> String) -> Vec<String> {
    if cells.len() <= 7 {
        return cells.to_vec();
    }
    cells[..6]
        .iter()
        .cloned()
        .chain(std::iter::once(rest(cells.len() - 6)))
        .collect()
}

/// A Markdown table of `rows` under `head`.
pub fn markdown_table(head: &[String], rows: &[Vec<String>]) -> String {
    let cell = |t: &str| t.replace('|', "\\|").replace('\n', " ");
    let line = |cells: &[String]| {
        format!(
            "| {} |",
            cells.iter().map(|c| cell(c)).collect::<Vec<_>>().join(" | ")
        )
    };
    let mut lines = vec![
        line(head),
        format!("|{}|", vec!["---"; head.len()].join("|")),
    ];
    lines.extend(rows.iter().map(|r| line(r)));
    lines.join("\n")
}

/// A plan's items and subtasks, depth first.
pub fn plan_items(plan: &Value) -> Vec<(usize, Value)> {
    fn walk(items: &Value, depth: usize, out: &mut Vec<(usize, Value)>) {
        for item in items.as_array().into_iter().flatten() {
            out.push((depth, item.clone()));
            walk(item.get("subtasks").unwrap_or(&Value::Null), depth + 1, out);
        }
    }
    let mut out = Vec::new();
    walk(plan.get("items").unwrap_or(&Value::Null), 0, &mut out);
    out
}

/// A research artifact's titled https links.
pub fn https_sources(artifact: &Value) -> Vec<(String, String)> {
    artifact
        .get("sources")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|s| (text(s, "title"), text(s, "url")))
        .filter(|(_, url)| url.starts_with("https://"))
        .map(|(title, url)| (if title.is_empty() { url.clone() } else { title }, url))
        .collect()
}

/// Formats a `plan` artifact's items as editable Markdown checklist lines.
pub fn plan_steps_markdown(artifact: &Value) -> String {
    let Some(plan) = artifact.get("plan").filter(|p| p.is_object()) else {
        return String::new();
    };
    let mut lines = Vec::new();
    for (depth, item) in plan_items(plan) {
        let indent = "  ".repeat(depth);
        let mark = match text(&item, "status").as_str() {
            "completed" => "x",
            "in_progress" => "~",
            "blocked" | "failed" => "!",
            _ => " ",
        };
        let title = text(&item, "title");
        if !title.is_empty() {
            lines.push(format!("{indent}- [{mark}] {title}"));
        }
    }
    lines.join("\n")
}

