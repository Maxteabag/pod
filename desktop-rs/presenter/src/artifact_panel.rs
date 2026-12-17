//! Pure headless presenter for the Artifacts Side Panel: routing, list
//! projection, fingerprinting, zoom math, inline citation extraction, and
//! Living Canvas unified diff / steering / export formatting.

use std::collections::HashSet;
use std::path::PathBuf;

use serde_json::Value;

pub const ZOOM_MIN: f32 = 0.5;
pub const ZOOM_MAX: f32 = 3.0;
pub const ZOOM_STEP: f32 = 0.1;

/// How an artifact item should open when selected inside `ArtifactSidePanel`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelRoute {
    Report,
    Pdf,
    ImageFile,
    Summary,
}

/// One extracted citation reference (web URL or local `file://` line range)
/// collected from an assistant reply for inline chips and the Sources drawer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Citation {
    pub kind: String,
    pub label: String,
    pub title: String,
    pub snippet: String,
    pub target: String,
}

/// One revision snapshot tracked inside the Living Canvas version history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CanvasRevision {
    pub version: i32,
    pub label: String,
    pub summary: String,
    pub stamp: String,
    pub text: String,
}

/// One line in a unified diff comparing two Living Canvas revisions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: &'static str,
    pub line_no: String,
    pub text: String,
}

/// Pure view-model for one row in the side panel's chat artifacts switcher.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PanelArtifactItemVm {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub summary: String,
    pub stamp: String,
    pub active: bool,
}

/// Projected chat-artifacts list with ordered IDs and active index.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PanelArtifactListVm {
    pub ids: Vec<String>,
    pub items: Vec<PanelArtifactItemVm>,
    pub current_index: i32,
}

pub fn one_line(text: &str) -> String {
    clarp_core::text::simplified(text)
}

fn ends_with_ignore_ascii_case(s: &str, suffix: &str) -> bool {
    s.as_bytes()[s.len().saturating_sub(suffix.len())..].eq_ignore_ascii_case(suffix.as_bytes())
}

// The switcher checks suffixes on every refresh, including very long URLs.
// Scan whole blocks without short-circuiting so the compiler can vectorize
// the search. Only the first matching block or the tail needs a byte index.
// A '?' is ASCII, so the resulting slice always ends on a UTF-8 boundary.
#[inline]
fn before_query(s: &str) -> &str {
    const BLOCK: usize = 128;
    if s.len() < BLOCK {
        return s.split_once('?').map_or(s, |(path, _)| path);
    }
    let bytes = s.as_bytes();
    let (blocks, _) = bytes.as_chunks::<BLOCK>();
    let block = blocks
        .iter()
        .position(|chunk| chunk.iter().fold(false, |found, &b| found | (b == b'?')))
        .unwrap_or(blocks.len());
    // A block can start in a multibyte character. The preceding bytes
    // were already checked and cannot contain a query delimiter.
    let start = s.floor_char_boundary(block * BLOCK);
    s[start..].find('?').map_or(s, |i| &s[..start + i])
}

// The panel prefers PDF in a conflict, but callers also ask about each
// format independently. Keep those checks lazy even on a very long URL.
#[derive(Clone, Copy, PartialEq)]
enum FileCheck {
    Pdf,
    Image,
    Panel,
}

#[inline]
fn file_route(artifact: &Value, check: FileCheck) -> Option<PanelRoute> {
    if artifact.get("type").and_then(Value::as_str) != Some("file") {
        return None;
    }
    let mime = artifact.get("mime_type").and_then(Value::as_str).unwrap_or_default();
    if check != FileCheck::Image && ends_with_ignore_ascii_case(mime, "/pdf") {
        return Some(PanelRoute::Pdf);
    }
    let mut image = check != FileCheck::Pdf
        && mime.get(..6).is_some_and(|s| s.eq_ignore_ascii_case("image/"))
        && !mime.eq_ignore_ascii_case("image/svg+xml");
    for key in ["file_name", "url"] {
        if image && check == FileCheck::Image {
            return Some(PanelRoute::ImageFile);
        }
        if let Some(path) = artifact.get(key).and_then(Value::as_str).map(before_query) {
            if check != FileCheck::Image && ends_with_ignore_ascii_case(path.trim_end(), ".pdf") {
                return Some(PanelRoute::Pdf);
            }
            if !image && check != FileCheck::Pdf {
                image = [".png", ".jpg", ".jpeg", ".webp", ".gif", ".bmp"]
                    .iter()
                    .any(|ext| ends_with_ignore_ascii_case(path, ext));
            }
        }
    }
    if check != FileCheck::Image
        && let Some(title) = artifact.get("title").and_then(Value::as_str)
        && ends_with_ignore_ascii_case(before_query(title).trim_end(), ".pdf")
    {
        return Some(PanelRoute::Pdf);
    }
    image.then_some(PanelRoute::ImageFile)
}

/// True when `artifact` is a PDF `file` artifact that renders inline.
pub fn is_pdf_artifact(artifact: &Value) -> bool {
    file_route(artifact, FileCheck::Pdf).is_some()
}

/// True when `artifact` is a raster image `file` artifact (PNG/JPEG/WebP/GIF/BMP).
pub fn is_image_file_artifact(artifact: &Value) -> bool {
    file_route(artifact, FileCheck::Image).is_some()
}

/// Pure routing decision for opening an artifact inside `ArtifactSidePanel`.
pub fn panel_route_for_artifact(artifact: &Value, has_detail: bool) -> PanelRoute {
    let kind = artifact.get("type").and_then(Value::as_str).unwrap_or_default();
    if let Some(route) = file_route(artifact, FileCheck::Panel) {
        return route;
    }
    if (matches!(kind, "plan" | "code_change" | "data" | "release") && has_detail)
        || (kind == "plan" && clarp_core::artifact_summary::plan_marker(artifact).is_some())
        || kind == "html_form"
        || artifact
            .as_object()
            .is_some_and(clarp_core::text::artifact_is_viewable_report)
    {
        return PanelRoute::Report;
    }
    PanelRoute::Summary
}

pub fn kind_badge(artifact: &Value) -> String {
    badge_text(artifact).into_owned()
}

fn badge_text(artifact: &Value) -> std::borrow::Cow<'static, str> {
    match file_route(artifact, FileCheck::Panel) {
        Some(PanelRoute::Pdf) => return "PDF".into(),
        Some(PanelRoute::ImageFile) => return "IMAGE".into(),
        _ => {}
    }
    let raw = artifact.get("type").and_then(Value::as_str).unwrap_or_default();
    match raw {
        "html_form" => {
            if artifact.get("mode").and_then(Value::as_str) == Some("report")
                || artifact
                    .get("payload")
                    .and_then(|p| p.get("mode"))
                    .and_then(Value::as_str)
                    == Some("report")
            {
                "REPORT".into()
            } else {
                "HTML".into()
            }
        }
        "report" | "document" => "REPORT".into(),
        "plan" => "PLAN".into(),
        "research" => "RESEARCH".into(),
        "code_change" => "DIFF".into(),
        "data" => "TABLE".into(),
        "native_ui" => "NATIVE".into(),
        "release" => "RELEASE".into(),
        "file" => "FILE".into(),
        "media" | "image" => "IMAGE".into(),
        "video" => "VIDEO".into(),
        "audio" => "AUDIO".into(),
        "decision" => "DECISION".into(),
        "question" => "QUESTION".into(),
        "" => "ARTIFACT".into(),
        other => other.to_ascii_uppercase().into(),
    }
}

fn summary_source(artifact: &Value) -> &str {
    ["summary", "subtitle", "description", "status"]
        .into_iter()
        .filter_map(|key| artifact.get(key).and_then(Value::as_str))
        .find(|s| !s.trim().is_empty())
        .unwrap_or_default()
}

pub fn artifact_summary(artifact: &Value) -> String {
    one_line(summary_source(artifact))
}

fn stamp_source(artifact: &Value) -> &str {
    artifact
        .get("updated_at")
        .or_else(|| artifact.get("created_at"))
        .and_then(Value::as_str)
        .unwrap_or_default()
}

pub fn artifact_stamp(artifact: &Value) -> String {
    let ts = stamp_source(artifact);
    if ts.is_empty() {
        return String::new();
    }
    chrono::DateTime::parse_from_rfc3339(ts)
        .map(|t| t.with_timezone(&chrono::Local).format("%H:%M").to_string())
        .unwrap_or_default()
}

pub fn format_file_size(bytes: i64) -> String {
    if bytes >= 1 << 20 {
        format!("{:.1} MB", bytes as f64 / f64::from(1 << 20))
    } else if bytes > 0 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        String::new()
    }
}

fn panel_title<'a>(artifact: &'a Value, id: &'a str) -> &'a str {
    let title = artifact.get("title");
    let field = if artifact.get("type").and_then(Value::as_str) == Some("file") {
        artifact.get("file_name").or(title)
    } else {
        title
    };
    field.and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or(id)
}

/// Use the same session-qualified rows as the engine's artifacts_for_session
/// without copying their bodies. An empty pane has no artifacts.
pub fn session_artifacts<'a>(
    rows: &'a [Value],
    session: &'a str,
) -> impl Iterator<Item = &'a Value> {
    let rows = if session.is_empty() { &[] } else { rows };
    rows.iter().filter(move |row| {
        matches!(row.get("session"), Some(Value::String(s)) if s == session)
    })
}

/// Length-prefix each row field so arbitrary titles and summaries cannot collide.
/// Only the derived badge belongs here, never a download URL or report body.
pub fn list_fingerprint<'a>(
    session: &str,
    current: &str,
    artifacts: impl IntoIterator<Item = &'a Value>,
) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(64);
    for a in artifacts {
        let id = a.get("artifact_id").and_then(Value::as_str).unwrap_or_default();
        if id.is_empty() {
            continue;
        }
        let kind = badge_text(a);
        let title = panel_title(a, id);
        let summary = summary_source(a);
        let stamp = stamp_source(a);
        let _ = write!(
            out, "{}:{id}{}:{kind}{}:{title}{}:{summary}{}:{stamp}",
            id.len(), kind.len(), title.len(), summary.len(), stamp.len()
        );
    }
    // Rows start with a digit. After the last row, the session length
    // separates it from the remaining bytes (the full current id).
    let _ = write!(out, "|{}:{session}{current}", session.len());
    out
}

/// Projects the ordered list of side-panel artifact items and active index.
pub fn project_panel_artifacts<'a>(
    artifacts: impl IntoIterator<Item = &'a Value>,
    current_id: &str,
) -> PanelArtifactListVm {
    let artifacts = artifacts.into_iter();
    let capacity = artifacts.size_hint().0;
    let mut ids = Vec::with_capacity(capacity);
    let mut items = Vec::with_capacity(capacity);
    let mut current_index: i32 = -1;
    for a in artifacts {
        let id = a.get("artifact_id").and_then(Value::as_str).unwrap_or_default();
        if id.is_empty() {
            continue;
        }
        let title = panel_title(a, id).to_owned();
        let active = id == current_id;
        if active {
            current_index = items.len() as i32;
        }
        let id = id.to_owned();
        ids.push(id.clone());
        items.push(PanelArtifactItemVm {
            id,
            kind: kind_badge(a),
            title,
            summary: artifact_summary(a),
            stamp: artifact_stamp(a),
            active,
        });
    }
    PanelArtifactListVm {
        ids,
        items,
        current_index,
    }
}

/// Rounds `zoom` onto the 10% step grid and clamps it into `0.5`..=`3.0`.
pub fn normalize_zoom(zoom: f32) -> f32 {
    if !zoom.is_finite() {
        return 1.0;
    }
    ((zoom * 10.0).round() / 10.0).clamp(ZOOM_MIN, ZOOM_MAX)
}

pub fn zoom_label(zoom: f32) -> String {
    format!("{}%", (normalize_zoom(zoom) * 100.0).round() as i32)
}

pub fn step_zoom_value(current: f32, delta: i32) -> f32 {
    let base = if current > 0.0 { current } else { 1.0 };
    normalize_zoom(base + (delta as f32) * ZOOM_STEP)
}

// ---- Inline citations -------------------------------------------------------

fn trim_url_punctuation(url: &str) -> &str {
    url.trim_end_matches(|c: char| {
        matches!(
            c,
            '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '"' | '\''
        )
    })
}

fn clean_snippet(line: &str) -> std::borrow::Cow<'_, str> {
    let trimmed = line.trim().trim_start_matches(['-', '*', '>', '#', ' ']);
    if trimmed.len() > 130 && trimmed.chars().nth(130).is_some() {
        let mut s: String = trimmed.chars().take(127).collect();
        s.push_str("...");
        s.into()
    } else {
        trimmed.into()
    }
}

fn citation_from_target(target: &str, explicit_title: &str, snippet: &str) -> Option<Citation> {
    if let Some(rest) = target.strip_prefix("file://") {
        let (path_part, frag) = rest.split_once('#').unwrap_or((rest, ""));
        let basename = path_part
            .rsplit('/')
            .find(|s| !s.is_empty())
            .unwrap_or(path_part);
        let label = if !frag.is_empty() && (frag.starts_with('L') || frag.starts_with('l')) {
            format!("{basename}:{frag}")
        } else {
            basename.to_owned()
        };
        let title = if !explicit_title.trim().is_empty() {
            explicit_title.trim().to_owned()
        } else {
            path_part.to_owned()
        };
        return Some(Citation {
            kind: "file".into(),
            label,
            title,
            snippet: snippet.to_owned(),
            target: target.to_owned(),
        });
    }
    if target.starts_with("https://") || target.starts_with("http://") {
        let parsed = url::Url::parse(target).ok()?;
        let host = parsed.host_str().unwrap_or_default().trim_start_matches("www.");
        if host.is_empty() {
            return None;
        }
        let title = if !explicit_title.trim().is_empty() {
            explicit_title.trim().to_owned()
        } else {
            let path = parsed.path().trim_matches('/');
            if path.is_empty() {
                host.to_owned()
            } else {
                format!("{host}/{path}")
            }
        };
        return Some(Citation {
            kind: "web".into(),
            label: host.to_owned(),
            title,
            snippet: snippet.to_owned(),
            target: target.to_owned(),
        });
    }
    None
}

// Compare decoded destinations. A duplicate valid Markdown target
// is still covered, so it must not also be read as a bare link.
fn add_citation<'a>(
    target: std::borrow::Cow<'a, str>,
    title: &str,
    snippet: &str,
    seen: &mut HashSet<std::borrow::Cow<'a, str>>,
    out: &mut Vec<Citation>,
) -> bool {
    if seen.contains(target.as_ref()) {
        return true;
    }
    let Some(citation) = citation_from_target(&target, title, snippet) else {
        return false;
    };
    seen.insert(target);
    out.push(citation);
    true
}

/// Extracts structured web (`https://`, `http://`) and local file (`file://`
/// with optional `#L12-L30` line range) citations from a Markdown reply,
/// skipping fenced code blocks and deduplicating targets. Within a line, explicit
/// links come first, followed by bare links in scheme order.
pub fn extract_citations(markdown: &str) -> Vec<Citation> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut in_fence = false;

    for raw_line in markdown.lines() {
        let trimmed = raw_line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence || !raw_line.contains(':') {
            continue;
        }
        let snippet = std::cell::LazyCell::new(|| clean_snippet(raw_line));
        let mut covered: Vec<(usize, usize)> = Vec::new();
        for link in crate::updates::markdown_destinations(raw_line, true) {
            if add_citation(link.target, link.title, &snippet, &mut seen, &mut out) {
                covered.push(link.covered);
            }
        }
        for scheme in ["https://", "http://", "file://"] {
            // Both the covered targets and each scheme's matches are in byte order.
            let mut ranges = covered.as_slice();
            let mut pos = 0usize;
            while let Some(rel) = raw_line[pos..].find(scheme) {
                let start = pos + rel;
                while ranges.first().is_some_and(|&(_, end)| end <= start) {
                    ranges = &ranges[1..];
                }
                if let Some(&(begin, end)) = ranges.first()
                    && start >= begin
                {
                    pos = end + 1; // Skip the closing ASCII parenthesis too.
                    continue;
                }
                let end = raw_line[start..]
                    .find(|c: char| {
                        c.is_whitespace() || matches!(c, '<' | '>' | '`' | ')' | ']')
                    })
                    .map(|e| start + e)
                    .unwrap_or(raw_line.len());
                let token = trim_url_punctuation(&raw_line[start..end]);
                add_citation(token.into(), "", &snippet, &mut seen, &mut out);
                pos = end.max(start + scheme.len());
            }
        }
    }
    out
}

/// Parses `file:///path/to/file.rs#L10-L25` into `(PathBuf, Option<(start, end)>)`.
pub fn parse_file_url(target: &str) -> Option<(PathBuf, Option<(usize, usize)>)> {
    let rest = target.strip_prefix("file://")?;
    let (raw_path, frag) = rest.split_once('#').unwrap_or((rest, ""));
    let decoded = raw_path.replace("%20", " ");
    if decoded.is_empty() {
        return None;
    }
    let range = if let Some(lines) = frag.strip_prefix('L').or_else(|| frag.strip_prefix('l')) {
        if let Some((a, b)) = lines.split_once('-') {
            let start = a.trim_start_matches(['L', 'l']).parse::<usize>().ok()?;
            let end = b
                .trim_start_matches(['L', 'l'])
                .parse::<usize>()
                .ok()
                .unwrap_or(start);
            Some((start, end.max(start)))
        } else {
            lines.parse::<usize>().ok().map(|n| (n, n))
        }
    } else {
        None
    };
    #[cfg(windows)]
    let path = crate::profile::file_path(target.split_once('#').map_or(target, |(url, _)| url))?;
    #[cfg(unix)]
    let path = PathBuf::from(decoded);
    Some((path, range))
}

// ---- Living Canvas diff, steering, and HTML export --------------------------

/// Extracts the non-empty paragraph or bounded line slice around `byte_offset`
/// so highlight-to-rewrite steering quotes the exact passage the user is on.
pub fn excerpt_around_offset(source: &str, byte_offset: usize) -> String {
    if source.trim().is_empty() {
        return String::new();
    }
    let mut safe = byte_offset.min(source.len());
    while safe > 0 && !source.is_char_boundary(safe) {
        safe -= 1;
    }
    let before = &source[..safe];
    let after = &source[safe..];
    let start = before.rfind("\n\n").map(|i| i + 2).unwrap_or(0);
    let end = after.find("\n\n").map(|i| safe + i).unwrap_or(source.len());
    let paragraph = source[start..end].trim();
    let chosen = if paragraph.is_empty() {
        source.trim()
    } else {
        paragraph
    };
    let lines: Vec<&str> = chosen.lines().take(12).collect();
    let joined = lines.join("\n");
    if joined.chars().count() > 420 {
        let mut out: String = joined.chars().take(417).collect();
        out.push_str("...");
        out
    } else {
        joined
    }
}

/// Formats a clean highlight-to-rewrite steering prompt anchoring the active
/// canvas title and optional quoted excerpt with the user's instruction.
pub fn format_steer_prompt(title: &str, excerpt: &str, instruction: &str) -> String {
    let title = title.trim();
    let excerpt = excerpt.trim();
    let instruction = instruction.trim();
    let mut parts = Vec::new();
    if !title.is_empty() {
        parts.push(format!("Regarding \"{title}\":"));
    }
    if !excerpt.is_empty() {
        let quoted: Vec<String> = excerpt.lines().map(|l| format!("> {l}")).collect();
        parts.push(quoted.join("\n"));
    }
    if !instruction.is_empty() {
        parts.push(instruction.to_owned());
    } else {
        parts.push("Please revise this section in place: ".to_owned());
    }
    parts.join("\n\n")
}

pub fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

// Keep the indentation after the last comment. It distinguishes a
// Markdown code block from an HTML element with an omitted root.
fn export_opening(mut text: &str) -> Option<(&str, &str)> {
    while let Some(comment) = text.trim_start().strip_prefix("<!--") {
        text = comment.split_once("-->")?.1;
    }
    if !text.trim_start().starts_with('<') {
        return None;
    }
    let (tag, rest) = text.split_once('>')?;
    Some((tag.strip_suffix('/').unwrap_or(tag), rest))
}

fn starts_html_document(raw: &str) -> bool {
    let start = raw.strip_prefix('\u{feff}').unwrap_or(raw).trim_start();
    let Some((opening, rest)) = export_opening(start) else {
        return false;
    };
    let mut words = opening.trim_start().split_ascii_whitespace();
    let first = words.next().unwrap_or_default();
    if first.eq_ignore_ascii_case("<!doctype") {
        let name = words.next().unwrap_or_default();
        // Keep explicitly declared SVG documents renderable in the browser.
        return name.eq_ignore_ascii_case("html")
            || (name.eq_ignore_ascii_case("svg")
                && export_opening(rest)
                    .and_then(|(tag, _)| tag.trim_start().split_ascii_whitespace().next())
                    .is_some_and(|element| element.eq_ignore_ascii_case("<svg")));
    }
    if first.eq_ignore_ascii_case("<html") {
        return true;
    }
    // A document can omit html, head and body start tags. Preserve
    // existing comment-led markup while keeping code and autolinks
    // literal. A URI or email address cannot be an element name.
    if !start.starts_with("<!--") {
        return false;
    }
    if let Some((padding, _)) = opening.split_once('<')
        && let Some((_, indent)) = padding.rsplit_once(['\r', '\n'])
        && (indent.starts_with("    ") || indent.contains('\t'))
    {
        return false;
    }
    let mut name = first.strip_prefix('<').unwrap_or_default().bytes();
    name.next().is_some_and(|b| b.is_ascii_alphabetic())
        && name.all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Export complete HTML and existing comment-led markup unchanged.
/// Wrap text and Markdown in an escaped preformatted block.
pub fn format_html_export_doc(title: &str, raw: &str) -> String {
    if starts_html_document(raw) {
        raw.to_owned()
    } else {
        format!(
            "<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><title>{}</title>\
             <style>body{{max-width:820px;margin:40px auto;padding:0 20px;font-family:system-ui,sans-serif;line-height:1.6;background:#131314;color:#e8eaed}}pre{{white-space:pre-wrap;font-family:ui-monospace,monospace;background:#1e1f20;padding:16px;border-radius:8px}}</style>\
             </head><body><h1>{}</h1><pre>{}</pre></body></html>\n",
            html_escape(title),
            html_escape(title),
            html_escape(raw)
        )
    }
}

/// Computes a clean unified line-level diff between `old` and `new`, returning
/// `(diff_lines, added_count, removed_count)`.
pub fn compute_unified_diff(old: &str, new: &str) -> (Vec<DiffLine>, usize, usize) {
    if old == new {
        return (Vec::new(), 0, 0);
    }
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();

    let m = old_lines.len();
    let n = new_lines.len();
    let mut prefix = 0;
    while prefix < m && prefix < n && old_lines[prefix] == new_lines[prefix] {
        prefix += 1;
    }

    if m.saturating_mul(n) > 250_000 {
        let mut suffix = 0;
        while suffix < (old_lines.len() - prefix)
            && suffix < (new_lines.len() - prefix)
            && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
        {
            suffix += 1;
        }
        let del_end = m - suffix;
        let add_end = n - suffix;
        let adds = add_end - prefix;
        let dels = del_end - prefix;
        let mut out = Vec::with_capacity(1 + adds + dels);
        out.push(DiffLine {
            kind: "hunk",
            line_no: String::new(),
            text: format!("@@ -{},{} +{},{} @@", prefix + 1, dels, prefix + 1, adds),
        });
        for (i, line) in old_lines[prefix..del_end].iter().enumerate() {
            out.push(DiffLine {
                kind: "del",
                line_no: format!("{}", prefix + i + 1),
                text: format!("- {line}"),
            });
        }
        for (i, line) in new_lines[prefix..add_end].iter().enumerate() {
            out.push(DiffLine {
                kind: "add",
                line_no: format!("{}", prefix + i + 1),
                text: format!("+ {line}"),
            });
        }
        return (out, adds, dels);
    }

    #[derive(Clone, Copy)]
    enum Op {
        Ctx(usize, usize),
        Del(usize),
        Add(usize),
    }

    const CONTEXT: usize = 2;
    let mut ops = Vec::with_capacity((m - prefix) + (n - prefix) + CONTEXT);
    for i in prefix.saturating_sub(CONTEXT)..prefix {
        ops.push(Op::Ctx(i, i));
    }
    if m == n && prefix < m && old_lines[prefix + 1..] == new_lines[prefix + 1..] {
        // A single replacement is a tie, so the walk deletes first. If the
        // replacement equals the following lines it matches those greedily
        // before adding the extra line, just as the full walk does.
        ops.push(Op::Del(prefix));
        let mut added = prefix;
        while added + 1 < n && old_lines[added + 1] == new_lines[added] {
            ops.push(Op::Ctx(added + 1, added));
            added += 1;
        }
        ops.push(Op::Add(added));
        for k in (added + 1..n).take(CONTEXT) {
            ops.push(Op::Ctx(k, k));
        }
    } else {
        // The walk always takes matching leading lines. Keep their context,
        // but only solve the remaining rectangle. Trimming a matching suffix
        // here could change which repeated lines the walk pairs.
        let stride = n - prefix + 1;
        let cell = |i: usize, j: usize| (i - prefix) * stride + (j - prefix);
        // With m * n <= 250,000 the shorter input has at most 500 lines.
        let mut dp = vec![0u16; (m - prefix + 1) * stride];
        for i in (prefix..m).rev() {
            for j in (prefix..n).rev() {
                let at = cell(i, j);
                dp[at] = if old_lines[i] == new_lines[j] {
                    dp[at + stride + 1] + 1
                } else {
                    dp[at + stride].max(dp[at + 1])
                };
            }
        }

        let (mut i, mut j) = (prefix, prefix);
        while i < m && j < n {
            if old_lines[i] == new_lines[j] {
                ops.push(Op::Ctx(i, j));
                i += 1;
                j += 1;
            } else if dp[cell(i + 1, j)] >= dp[cell(i, j + 1)] {
                ops.push(Op::Del(i));
                i += 1;
            } else {
                ops.push(Op::Add(j));
                j += 1;
            }
        }
        while i < m {
            ops.push(Op::Del(i));
            i += 1;
        }
        while j < n {
            ops.push(Op::Add(j));
            j += 1;
        }
    }

    let mut include = vec![false; ops.len()];
    for (idx, op) in ops.iter().enumerate() {
        if !matches!(op, Op::Ctx(_, _)) {
            let lo = idx.saturating_sub(CONTEXT);
            let hi = (idx + CONTEXT + 1).min(ops.len());
            include[lo..hi].fill(true);
        }
    }

    let mut out = Vec::new();
    let mut adds = 0usize;
    let mut dels = 0usize;
    let mut in_hunk = false;
    for (idx, op) in ops.iter().enumerate() {
        if !include[idx] {
            in_hunk = false;
            continue;
        }
        if !in_hunk {
            let (o_start, n_start) = match *op {
                Op::Ctx(oi, ni) => (oi + 1, ni + 1),
                Op::Del(oi) => (oi + 1, 1),
                Op::Add(ni) => (1, ni + 1),
            };
            out.push(DiffLine {
                kind: "hunk",
                line_no: String::new(),
                text: format!("@@ -{o_start} +{n_start} @@"),
            });
            in_hunk = true;
        }
        match *op {
            Op::Ctx(_, ni) => out.push(DiffLine {
                kind: "ctx",
                line_no: format!("{}", ni + 1),
                text: format!("  {}", new_lines[ni]),
            }),
            Op::Del(oi) => {
                dels += 1;
                out.push(DiffLine {
                    kind: "del",
                    line_no: format!("{}", oi + 1),
                    text: format!("- {}", old_lines[oi]),
                });
            }
            Op::Add(ni) => {
                adds += 1;
                out.push(DiffLine {
                    kind: "add",
                    line_no: format!("{}", ni + 1),
                    text: format!("+ {}", new_lines[ni]),
                });
            }
        }
    }
    (out, adds, dels)
}
