//! Composer attachment rules. Port of the attachment helpers in
//! the C++ client's `AppController.cpp`.

use serde_json::Value;

/// MIME type from content first (like QMimeDatabase::MatchContent), then
/// the extension, else application/octet-stream.
pub fn content_type(file_name: &str, head: &[u8]) -> String {
    let sniffed = if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        Some("image/webp")
    } else if head.starts_with(b"%PDF-") {
        Some("application/pdf")
    } else if head.starts_with(b"PK\x03\x04") {
        Some("application/zip")
    } else {
        None
    };
    if let Some(sniffed) = sniffed {
        return sniffed.into();
    }
    let extension = file_name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match extension.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "txt" | "log" => "text/plain",
        "md" => "text/markdown",
        "json" => "application/json",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "zip" => "application/zip",
        "mp3" => "audio/mpeg",
        "wav" => "audio/x-wav",
        "m4a" => "audio/mp4",
        "ogg" | "opus" => "audio/ogg",
        "flac" => "audio/flac",
        "aac" => "audio/aac",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "mp4" => "video/mp4",
        _ => "application/octet-stream",
    }
    .into()
}

fn ready(attachment: &Value) -> bool {
    let path = attachment.get("path").and_then(Value::as_str).unwrap_or_default();
    let status = attachment.get("status").and_then(Value::as_str).unwrap_or("ready");
    !path.is_empty() && status == "ready"
}

/// Every attachment has a path and finished uploading.
pub fn can_send(attachments: &[Value]) -> bool {
    attachments.iter().all(ready)
}

/// The outbound text: the typed text followed by each attachment path, or
/// None while an attachment is still uploading or failed.
pub fn outbound_text(text: &str, attachments: &[Value]) -> Option<String> {
    let mut outbound = text.trim().to_owned();
    for attachment in attachments {
        if !ready(attachment) {
            return None;
        }
        let path = attachment.get("path").and_then(Value::as_str).unwrap_or_default();
        if !outbound.is_empty() && !outbound.ends_with(' ') {
            outbound.push(' ');
        }
        outbound += path;
    }
    Some(outbound)
}

#[derive(Debug, PartialEq)]
pub struct UploadedFile<'a> {
    pub session: &'a str,
    pub stored: &'a str,
    pub filename: &'a str,
}

/// Match the Host's upload_directory and upload_name rules. A forwarded
/// upload keeps its original owner even in the receiving chat.
pub fn uploaded_file(path: &str) -> Option<UploadedFile<'_>> {
    let (base, tail) = path.rsplit_once("/data/uploads/")?;
    let (session, stored) = tail.split_once('/')?;
    let (id, filename) = stored.strip_prefix("u-")?.split_once('-')?;
    if !path.starts_with('/') || base.split('/').any(|p| matches!(p, "." | ".."))
        || session.is_empty() || session.starts_with('.')
        || !session.chars().all(|c| c.is_alphanumeric() || "._-".contains(c))
        || id.len() != 24 || !id.bytes().all(|b| b.is_ascii_hexdigit())
        || filename.is_empty() || filename.starts_with('.')
        || !filename.chars().all(|c| c.is_alphanumeric() || "._-()".contains(c))
    {
        return None;
    }
    Some(UploadedFile { session, stored, filename })
}

/// Separate Host references from prose without changing the wire message.
pub fn uploaded_files(text: &str) -> (String, Vec<UploadedFile<'_>>) {
    let mut caption = String::new();
    let mut files = Vec::new();
    for part in text.split_inclusive(char::is_whitespace) {
        let token = part.trim_end();
        let token = token.strip_suffix('.').unwrap_or(token);
        let path = token.trim_matches(['`', '"', '\'', ',', ';', ':', '[', ']']);
        let path = path.strip_prefix('(').and_then(|s| s.strip_suffix(')')).unwrap_or(path);
        let path = path.split_once("](").and_then(|(_, s)| s.strip_suffix(')')).unwrap_or(path);
        if let Some(file) = uploaded_file(path) {
            files.push(file);
        } else {
            caption.push_str(part);
        }
    }
    if !files.is_empty() {
        caption.truncate(caption.trim_end().len());
    }
    (caption, files)
}
