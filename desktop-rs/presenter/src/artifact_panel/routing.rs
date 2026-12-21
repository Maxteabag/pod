//! File and artifact classification for Canvas.

use serde_json::Value;

/// How an artifact item should open when selected inside `ArtifactSidePanel`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelRoute {
    Report,
    Pdf,
    ImageFile,
    Form,
    Media(MediaKind),
    Summary,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Video,
    Audio,
    Image,
    Html,
    Markdown,
    Text,
}

/// Media publication rows and story envelopes use the same file reference.
pub fn artifact_file_url(artifact: &Value) -> Option<&str> {
    ["url", "file_url", "download_url"]
        .into_iter()
        .find_map(|key| artifact[key].as_str().filter(|url| !url.trim().is_empty()))
        .or_else(|| {
            (artifact["type"] == "story").then_some(())?;
            artifact["media_url"]
                .as_str()
                .or_else(|| artifact["payload"]["url"].as_str())
                .or_else(|| artifact["payload"]["media_url"].as_str())
        })
        .filter(|url| !url.is_empty())
}

fn file_suffix(artifact: &Value, suffixes: &[&str]) -> bool {
    [
        artifact["file_name"].as_str(),
        artifact_file_url(artifact),
        artifact["title"].as_str(),
    ]
    .into_iter()
    .flatten()
    .any(|path| {
        let path = before_query(path).split('#').next().unwrap_or_default();
        suffixes
            .iter()
            .any(|ext| ends_with_ignore_ascii_case(path.trim_end(), ext))
    })
}

/// Classify typed recordings and file-backed media from the publishing row.
pub fn inline_media_kind(artifact: &Value) -> Option<MediaKind> {
    let kind = artifact["type"].as_str()?;
    match kind {
        "video" => return Some(MediaKind::Video),
        "audio" | "podcast" => return Some(MediaKind::Audio),
        "file" | "story" | "media" | "image" => {}
        _ => return None,
    }
    let mime = artifact["mime_type"]
        .as_str()
        .or_else(|| artifact["payload"]["mime_type"].as_str())
        .unwrap_or_default()
        .split(';')
        .next()?
        .trim();
    if kind == "story" && artifact_file_url(artifact).is_some() {
        match artifact["media_kind"]
            .as_str()
            .or_else(|| artifact["media_type"].as_str())
        {
            Some("video") => return Some(MediaKind::Video),
            Some("image" | "gif" | "animated_gif") => return Some(MediaKind::Image),
            _ => {}
        }
    }
    if mime
        .get(..6)
        .is_some_and(|s| s.eq_ignore_ascii_case("video/"))
    {
        return Some(MediaKind::Video);
    }
    if mime
        .get(..6)
        .is_some_and(|s| s.eq_ignore_ascii_case("audio/"))
    {
        return Some(MediaKind::Audio);
    }
    if ["image/gif", "image/svg+xml"]
        .iter()
        .any(|m| mime.eq_ignore_ascii_case(m))
        || file_suffix(artifact, &[".gif", ".svg"])
    {
        return Some(MediaKind::Image);
    }
    if mime.is_empty() || mime.eq_ignore_ascii_case("application/octet-stream") {
        if file_suffix(
            artifact,
            &[".mp4", ".mov", ".webm", ".m4v", ".mkv", ".ogv", ".avi"],
        ) {
            return Some(MediaKind::Video);
        }
        if file_suffix(
            artifact,
            &[".mp3", ".m4a", ".wav", ".ogg", ".opus", ".flac", ".aac"],
        ) {
            return Some(MediaKind::Audio);
        }
    }
    if kind == "file" {
        if mime.eq_ignore_ascii_case("text/html") || file_suffix(artifact, &[".html", ".htm"]) {
            return Some(MediaKind::Html);
        }
        if mime.eq_ignore_ascii_case("text/markdown")
            || file_suffix(artifact, &[".md", ".markdown"])
        {
            return Some(MediaKind::Markdown);
        }
        if mime
            .get(..5)
            .is_some_and(|s| s.eq_ignore_ascii_case("text/"))
            || mime.eq_ignore_ascii_case("application/json")
            || file_suffix(
                artifact,
                &[
                    ".txt", ".json", ".csv", ".tsv", ".diff", ".patch", ".log", ".rs", ".py",
                    ".sh", ".js", ".ts", ".css", ".xml", ".yaml", ".yml", ".toml", ".go", ".java",
                    ".swift", ".sql", ".c", ".cpp", ".h",
                ],
            )
        {
            return Some(MediaKind::Text);
        }
    }
    None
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
pub(super) enum FileCheck {
    Pdf,
    Image,
    Panel,
}

#[inline]
pub(super) fn file_route(artifact: &Value, check: FileCheck) -> Option<PanelRoute> {
    let kind = artifact["type"].as_str()?;
    if kind == "pdf" && check != FileCheck::Image {
        return Some(PanelRoute::Pdf);
    }
    if !matches!(kind, "file" | "image" | "media" | "story") {
        return None;
    }
    let mime = artifact
        .get("mime_type")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .split(';').next().unwrap_or_default().trim();
    if check != FileCheck::Image && ends_with_ignore_ascii_case(mime, "/pdf") {
        return Some(PanelRoute::Pdf);
    }
    let mut image = check != FileCheck::Pdf
        && mime
            .get(..6)
            .is_some_and(|s| s.eq_ignore_ascii_case("image/"))
        && !mime.eq_ignore_ascii_case("image/svg+xml");
    for path in [artifact["file_name"].as_str(), artifact_file_url(artifact)] {
        if image && check == FileCheck::Image {
            return Some(PanelRoute::ImageFile);
        }
        if let Some(path) = path.map(before_query).and_then(|s| s.split('#').next()) {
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
    let kind = artifact
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let file = file_route(artifact, FileCheck::Panel);
    if file == Some(PanelRoute::Pdf) {
        return PanelRoute::Pdf;
    }
    if let Some(kind) = inline_media_kind(artifact) {
        return PanelRoute::Media(kind);
    }
    if let Some(route) = file {
        return route;
    }
    if crate::artifacts::is_drawn_render_spec(artifact) {
        return PanelRoute::Form;
    }
    if (matches!(kind, "plan" | "code_change" | "data" | "release") && has_detail)
        || (kind == "plan" && clarp_core::artifact_summary::plan_marker(artifact).is_some())
        || (kind == "html_form" && !clarp_core::artifact_summary::complete(artifact))
        || artifact
            .as_object()
            .is_some_and(clarp_core::text::artifact_is_viewable_report)
    {
        return PanelRoute::Report;
    }
    PanelRoute::Summary
}
