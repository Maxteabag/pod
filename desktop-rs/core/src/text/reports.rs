use std::borrow::Cow;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use super::starts_with_ignore_ascii_case;
use crate::json::Object;

/// True when an artifact body should be rendered as HTML rather than Markdown.
pub fn looks_like_html_report(content: &str) -> bool {
    static MARKUP: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)<(!doctype\s+html|html|head|body|div|table|h[1-6]|p|ul|ol|section|article|style)\b").expect("HTML report pattern")
    });
    MARKUP.is_match(content)
}

/// A picture that is written out as text.
pub fn starts_with_svg(text: &str) -> bool {
    text.as_bytes().get(..4).is_some_and(|start| start.eq_ignore_ascii_case(b"<svg"))
}

/// Whether an artifact is shown as a page of its own, in the web view or the
/// browser, with the text that its row holds.
pub fn opens_as_page(artifact: &Value) -> bool {
    let text = artifact["content"].as_str().unwrap_or_default().trim();
    match artifact["type"].as_str().unwrap_or_default() {
        "native_ui" => false,
        "html_form" | "html_report" => !text.is_empty(),
        "document" | "research" | "file" | "report" if looks_like_html_report(text) => true,
        _ => starts_with_svg(text),
    }
}

/// A resource may load only if it carries its own bytes or comes from the Host
/// the user is already authenticated against.
fn report_resource_allowed(reference: &str, host_origin: &str) -> bool {
    let mut reference = reference.trim();
    while reference.len() >= 2
        && ((reference.starts_with('"') && reference.ends_with('"'))
            || (reference.starts_with('\'') && reference.ends_with('\'')))
    {
        reference = reference[1..reference.len() - 1].trim();
    }
    if reference.is_empty() {
        return false;
    }
    if starts_with_ignore_ascii_case(reference, "data:") {
        return true;
    }
    if host_origin.is_empty() || !starts_with_ignore_ascii_case(reference, host_origin) {
        return false;
    }
    // A matching text prefix alone says nothing about the URL's authority.
    let (Ok(host), Ok(resource)) = (url::Url::parse(host_origin), url::Url::parse(reference)) else {
        return false;
    };
    matches!(host.scheme(), "https" | "http") && host.origin() == resource.origin()
}

/// Pages can embed megabytes of image data in one attribute. Match only the
/// attribute or CSS prefix, then skip to the terminator without capturing the
/// full resource in the regular expression engine.
pub fn sanitized_report_html(html: &str, host_origin: &str) -> String {
    static SCRIPTS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?is)<script\b[^>]*>.*?</script\s*>").expect("script pattern")
    });
    static CSS_IMPORT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?is)@import\s+[^;}]*;?").expect("import pattern")
    });
    static CSS_URL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)url\(").expect("resource pattern"));
    static RESOURCE_ATTRIBUTE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(?:src|background)\s*=\s*").expect("attribute pattern")
    });
    let scripts = SCRIPTS.replace_all(html, "");
    let imports = CSS_IMPORT.replace_all(&scripts, "");
    let css = filter_resources(&imports, &CSS_URL, host_origin, true);
    if let std::borrow::Cow::Owned(rewritten) =
        filter_resources(&css, &RESOURCE_ATTRIBUTE, host_origin, false)
    {
        return rewritten;
    }
    css.into_owned()
}

fn attribute_length(text: &str) -> usize {
    if let Some(&quote @ (b'"' | b'\'')) = text.as_bytes().first()
        && let Some(end) = text[1..].find(char::from(quote))
    {
        return end + 2;
    }
    text.find(|c: char| c == '>' || c.is_whitespace()).unwrap_or(text.len())
}

fn filter_resources<'a>(
    input: &'a str,
    pattern: &Regex,
    host_origin: &str,
    css: bool,
) -> std::borrow::Cow<'a, str> {
    let mut out = String::new();
    let mut copied = 0;
    let mut scanned = 0;
    while let Some(found) = pattern.find_at(input, scanned) {
        let rest = &input[found.end()..];
        let len = if css {
            let Some(end) = rest.find(')') else { break };
            end
        } else {
            attribute_length(rest)
        };
        scanned = found.end() + len + usize::from(css);
        if (!css && len == 0) || report_resource_allowed(&rest[..len], host_origin) {
            continue;
        }
        out.push_str(&input[copied..found.start()]);
        if css {
            out.push_str("none");
        } else {
            let name = found.as_str().split_once('=').map_or("", |(name, _)| name.trim_end());
            out.push_str(name);
            out.push_str("=\"\"");
        }
        copied = scanned;
    }
    if copied == 0 { return std::borrow::Cow::Borrowed(input); }
    out.push_str(&input[copied..]);
    std::borrow::Cow::Owned(out)
}

/// Split markdown into the blocks the transcript renders separately: blank
/// lines end a block, except inside a fence or between items of one list.
pub fn markdown_display_blocks(markdown: &str) -> Vec<String> {
    static ORDERED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\d+[.)]\s+\S").expect("ordered list pattern")
    });
    let list_kind = |line: &str| -> u8 {
        let text = line.trim_start();
        match text.as_bytes().first() {
            Some(b'-' | b'+' | b'*') if text[1..].starts_with(char::is_whitespace)
                && !text[1..].trim_start().is_empty() => 1,
            Some(b'0'..=b'9' | 128..=255) if ORDERED.is_match(text) => 2,
            _ => 0,
        }
    };

    let converted;
    let normalized = if markdown.contains('\r') {
        converted = markdown.replace("\r\n", "\n").replace('\r', "\n");
        &converted
    } else {
        markdown
    };
    let mut blocks = Vec::new();
    let mut current = String::new();
    let mut fence = "";
    let mut gap = false;
    let mut previous = "";
    let mut keep = 0;
    for line in normalized.split('\n') {
        let trimmed = line.trim();
        if fence.is_empty() && trimmed.is_empty() {
            // Defer the decision to the next line with content. Even a long
            // run of whitespace between list items has only one separator.
            gap = !current.is_empty();
            continue;
        }
        if gap {
            let kind = list_kind(previous);
            if kind != 0 && kind == list_kind(line) {
                current.push('\n');
            } else {
                blocks.push(std::mem::take(&mut current));
            }
            gap = false;
        }
        if !current.is_empty() {
            current.push('\n');
        }
        current.push_str(line);
        if !trimmed.is_empty() {
            keep = current.len();
            previous = line;
        }
        if !fence.is_empty() {
            if trimmed.starts_with(fence) { fence = ""; }
        } else if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            fence = &trimmed[..3];
        }
    }
    // A partial response may end inside an unfinished code fence.
    current.truncate(keep);
    if !current.is_empty() { blocks.push(current); }
    blocks
}

/// Report artifacts whose body the desktop shows itself.
pub fn report_type_has_body(kind: &str) -> bool {
    matches!(kind, "document" | "research" | "html_form" | "html_report" | "report" | "markdown")
}

pub fn artifact_is_viewable_report(artifact: &Object) -> bool {
    artifact.get("type").and_then(Value::as_str).is_some_and(report_type_has_body)
        && (artifact.get("content").and_then(Value::as_str).is_some_and(|s| !s.trim().is_empty())
            || body_omitted(artifact))
}

/// A summary row's html_form body: left out (read on opening), not empty.
fn body_omitted(artifact: &Object) -> bool {
    let marker = artifact.get("content").is_none().then(|| artifact.get("content_omitted")).flatten();
    marker.and_then(|m| m.get("reason")).and_then(serde_json::Value::as_str) == Some("summary")
        && marker.and_then(|m| m.get("bytes")).and_then(serde_json::Value::as_u64) != Some(0)
}

/// The text of an artifact as its viewer shows it: what was written, and below
/// it the file that an organization keeps beside it.
pub fn shown_text(artifact: &Object) -> Cow<'_, str> {
    let written = artifact.get("content").and_then(Value::as_str).unwrap_or_default();
    match artifact.get("beside").and_then(|beside| beside.get("link")).and_then(Value::as_str) {
        Some(link) => format!("{}\n\n{link}", written.trim_end()).into(),
        None => written.into(),
    }
}

/// What the report view shows for an artifact: HTML is sanitised against
/// the Host (only it can reference remote resources); Markdown goes to the
/// Markdown reader unchanged. None when it is not a viewable report.
pub fn report_for_artifact(artifacts: &[Value], artifact_id: &str, host_origin: &str) -> Option<Object> {
    let artifact = artifacts.iter().filter_map(Value::as_object)
        .find(|a| a.get("artifact_id").and_then(Value::as_str).unwrap_or_default() == artifact_id)?;
    if !artifact_is_viewable_report(artifact) {
        return None;
    }
    let content = artifact.get("content").and_then(Value::as_str).unwrap_or_default();
    let html = looks_like_html_report(content);
    let mut report = Object::new();
    report.insert("artifact_id".into(), Value::String(artifact_id.to_owned()));
    for field in ["title", "summary", "type", "session"] {
        report.insert(field.into(), artifact.get(field).cloned().unwrap_or(Value::Null));
    }
    report.insert("isHtml".into(), Value::Bool(html));
    let body = if html { sanitized_report_html(content, host_origin) } else { shown_text(artifact).into_owned() };
    if !html && body != content {
        report.insert("rawSource".into(), Value::String(content.to_owned()));
    }
    report.insert("body".into(), Value::String(body));
    Some(report)
}


/// Whether a message's text as written carried speech: it holds a `<speak>` block,
/// in any letter case (the Host's markup is matched that way), so the user heard it.
pub fn carries_speech(text: &str) -> bool {
    let bytes = text.as_bytes();
    const NEEDLE: &[u8] = b"<speak";
    if bytes.len() < NEEDLE.len() {
        return false;
    }
    let mut i = 0;
    while let Some(rel) = bytes[i..].iter().position(|&b| b == b'<') {
        let at = i + rel;
        if at + NEEDLE.len() <= bytes.len() && bytes[at..at + NEEDLE.len()].eq_ignore_ascii_case(NEEDLE) {
            return true;
        }
        i = at + 1;
    }
    false
}

/// Derives a clean, concise artifact title from a Markdown assistant answer.
pub fn derive_artifact_title(markdown: &str, fallback: &str) -> String {
    let first = markdown
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("```"))
        .unwrap_or_default();
    let stripped = first
        .trim_start_matches('#')
        .trim_start_matches(['-', '*', '+', '>'])
        .trim()
        .replace("**", "")
        .replace("__", "")
        .replace('`', "");
    let compact: String = stripped.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.is_empty() {
        return fallback.to_owned();
    }
    const MAX: usize = 80;
    if compact.chars().count() <= MAX {
        compact
    } else {
        let mut out: String = compact.chars().take(MAX - 1).collect();
        if let Some(space) = out.rfind(' ')
            && space >= 24
        {
            out.truncate(space);
        }
        out.push('…');
        out
    }
}

/// Derives a one-line plain summary from a Markdown assistant answer.
pub fn derive_artifact_summary(markdown: &str) -> String {
    let mut parts = Vec::new();
    let mut in_fence = false;
    for raw in markdown.lines() {
        let line = raw.trim();
        if line.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence || line.is_empty() {
            continue;
        }
        let clean = line
            .trim_start_matches('#')
            .trim_start_matches(['-', '*', '+', '>'])
            .trim()
            .replace("**", "")
            .replace("__", "")
            .replace('`', "");
        if !clean.is_empty() {
            parts.push(clean);
            if parts.iter().map(String::len).sum::<usize>() >= 180 {
                break;
            }
        }
    }
    let joined = parts.join(" ");
    let compact: String = joined.split_whitespace().collect::<Vec<_>>().join(" ");
    const MAX: usize = 160;
    if compact.chars().count() <= MAX {
        compact
    } else {
        let mut out: String = compact.chars().take(MAX - 1).collect();
        if let Some(space) = out.rfind(' ')
            && space >= 40
        {
            out.truncate(space);
        }
        out.push('…');
        out
    }
}

/// Builds the `POST /artifacts` request body to save an assistant answer as a
/// persistent `research` artifact (matching the iOS client payload).
pub fn save_answer_artifact_payload(session: &str, markdown: &str, fallback_title: &str) -> Value {
    let title = derive_artifact_title(markdown, fallback_title);
    let summary = derive_artifact_summary(markdown);
    serde_json::json!({
        "session": session,
        "type": "document",
        "title": title,
        "summary": summary,
        "status": "ready",
        "payload": {
            "content": markdown,
        }
    })
}

