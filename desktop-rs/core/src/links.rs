//! What the desktop may open for a chat: an agent's terminal on its Host in
//! the default terminal, a downloaded artifact from the cache, and the
//! targets the system opener may be given. Transcript text is model, tool and
//! web output, so each policy only ever widens to a named, checked target.
//! A local path in it is never handed to the system opener.

use std::path::{Path, PathBuf};

/// The command that opens an agent's terminal: this desktop's own binary
/// as the bridge to the Host's `GET /terminal/<session>` (`--agent-terminal`),
/// for the Host at `base`. The Host runs the agent's CLI, so the agent's
/// conversation has one writer.
pub fn agent_terminal_command(program_path: &str, session: &str, base: &str) -> Vec<String> {
    vec![program_path.into(), "--agent-terminal".into(), session.into(), "--host".into(), base.into()]
}

/// How the default terminal is asked to run `command`: `xdg-terminal-exec`
/// with a working directory and title when installed, else
/// `x-terminal-emulator -e`.
pub fn terminal_command(xdg_terminal_exec: bool, title: &str, directory: &str, command: &[String]) -> (String, Vec<String>) {
    if cfg!(windows) {
        (command[0].clone(), command[1..].to_vec())
    } else if xdg_terminal_exec {
        let mut launch = vec![format!("--dir={directory}"), format!("--title={title}"), "--".into()];
        launch.extend(command.iter().cloned());
        ("xdg-terminal-exec".into(), launch)
    } else {
        let mut launch = vec!["-e".to_owned()];
        launch.extend(command.iter().cloned());
        ("x-terminal-emulator".into(), launch)
    }
}

/// An executable on `PATH` (C++ `QStandardPaths::findExecutable`).
pub fn find_executable(name: &str) -> Option<PathBuf> {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(|dir| dir.join(name))
        .map(|path| if cfg!(windows) && path.extension().is_none() { path.with_extension("exe") } else { path })
        .find(|path| {
            #[cfg(unix)]
            { std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0) }
            #[cfg(windows)]
            { path.is_file() }
        })
}

/// Validates an artifact identifier against path traversal, separators, and
/// NUL/control characters before using it in cache paths or URLs.
pub fn validate_artifact_id(id: &str) -> Result<&str, String> {
    if id.is_empty()
        || id == "."
        || id == ".."
        || id.contains("..")
        || id.contains('/')
        || id.contains('\\')
        || id.bytes().any(|b| b == 0 || b < 0x20 || b == 0x7f)
    {
        return Err("invalid artifact identifier".into());
    }
    Ok(id)
}

/// Returns a collision-resistant SHA-256 hex subdirectory name for a validated
/// `artifact_id`, preventing any directory traversal in cache trees.
pub fn safe_cache_subdir(artifact_id: &str) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let valid = validate_artifact_id(artifact_id)?;
    Ok(Sha256::digest(valid.as_bytes()).iter().map(|b| format!("{b:02x}")).collect())
}

/// Sanitizes a single filename component (no separators, traversal, NUL, or
/// leading `-`), returning `fallback` if nothing safe remains.
pub fn safe_cache_filename(raw: &str, fallback: &str) -> String {
    let base = Path::new(raw)
        .file_name()
        .map(|n| n.to_string_lossy())
        .unwrap_or_default();
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_start_matches(['.', '-']);
    #[cfg(windows)]
    let trimmed = trimmed.trim_end_matches(['.', ' ']);
    #[cfg(windows)]
    {
        let stem = trimmed.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
        if matches!(stem.as_str(), "CON" | "NUL" | "AUX" | "PRN") ||
            stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT"))
                .is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n))
        {
            return format!("_{trimmed}");
        }
    }
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        fallback.to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Resolves a safe cache file path `root/<category>/<sha256(artifact_id)>/<safe_file>`,
/// rejecting invalid/traversal `artifact_id`s and guaranteeing containment under `root/<category>`.
pub fn safe_cache_file_path(
    root: &Path,
    category: &str,
    artifact_id: &str,
    file_name: &str,
    fallback_name: &str,
) -> Result<PathBuf, String> {
    let subdir = safe_cache_subdir(artifact_id)?;
    let safe_file = safe_cache_filename(file_name, fallback_name);
    let base = root.join(category);
    let path = base.join(subdir).join(safe_file);
    if !path.starts_with(&base) {
        return Err("cache path escaped root".into());
    }
    Ok(path)
}

/// The viewer can keep an exported path after the user changes Hosts.
/// A new source or different file must never replace that path's contents.
pub fn artifact_copy_path(
    root: &Path,
    owner: &str,
    artifact_id: &str,
    file_name: &str,
    bytes: &[u8],
) -> Result<PathBuf, String> {
    use sha2::{Digest, Sha256};
    let id = validate_artifact_id(artifact_id)?;
    let mut hash = Sha256::new();
    for field in [owner, id] {
        hash.update((field.len() as u64).to_le_bytes());
        hash.update(field.as_bytes());
    }
    hash.update(bytes);
    let key = format!("{:x}", hash.finalize());
    safe_cache_file_path(root, "artifacts", &key, file_name, "artifact")
}

const SAFE_ARTIFACT_EXTENSIONS: &[&str] = &[
    "pdf", "txt", "md", "csv", "tsv", "log", "json", "yaml", "yml", "xml",
    "png", "jpg", "jpeg", "gif", "webp", "bmp",
    "mp4", "mov", "webm", "mkv", "m4v", "ogv",
    "mp3", "wav", "ogg", "opus", "m4a", "flac", "aac",
    "rtf", "docx", "xlsx", "pptx", "odt", "ods", "odp", "epub",
];

/// Whether a downloaded artifact file is safe to hand to the OS opener:
/// extension must be in the non-executable document/media allowlist, and the
/// content prefix must not match executable binaries, shebangs, or desktop entries.
pub fn is_safe_openable_artifact(file_name: &str, bytes: &[u8]) -> bool {
    let Some(ext) = Path::new(file_name).extension().and_then(|e| e.to_str()) else {
        return false;
    };
    if !SAFE_ARTIFACT_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()) {
        return false;
    }
    let prefix = &bytes[..bytes.len().min(4096)];
    let contains = |needle: &[u8]| prefix.windows(needle.len()).any(|w| w == needle);
    !(prefix.starts_with(b"#!")
        || prefix.starts_with(b"\x7fELF")
        || prefix.starts_with(b"MZ")
        || prefix.starts_with(b"\xfe\xed\xfa\xce")
        || prefix.starts_with(b"\xfe\xed\xfa\xcf")
        || prefix.starts_with(b"\xce\xfa\xed\xfe")
        || prefix.starts_with(b"\xcf\xfa\xed\xfe")
        || prefix.starts_with(b"\xca\xfe\xba\xbe")
        || contains(b"[Desktop Entry]"))
}

/// Reject network shares, devices and NTFS alternate streams. Canonicalized
/// local paths may have the extended-length drive prefix.
#[cfg(windows)]
fn local_drive(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    let mut parts = path.components();
    path.is_absolute() && matches!(parts.next(), Some(Component::Prefix(p))
        if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        && !parts.any(|part| part.as_os_str().as_encoded_bytes().contains(&b':'))
}

/// Centralized gate before passing any URL or local path to the OS opener:
/// rejects empty targets, control/NUL bytes, leading `-` (CLI flag injection),
/// and unsafe URI schemes.
pub fn is_safe_opener_target(target: &str) -> bool {
    let trimmed = target.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || trimmed.chars().any(|c| c.is_control())
    {
        return false;
    }
    #[cfg(windows)]
    if Path::new(trimmed).is_absolute() {
        return local_drive(Path::new(trimmed));
    }
    // Any scheme-like prefix before a path separator must be explicitly allowlisted.
    let before_slash = trimmed.split('/').next().unwrap_or(trimmed);
    if before_slash.contains(':') {
        let Ok(url) = url::Url::parse(trimmed) else {
            return false;
        };
        return match url.scheme() {
            "https" | "http" => url.host_str().is_some_and(|h| !h.is_empty()),
            "mailto" => true,
            #[cfg(windows)]
            "file" => url.host_str().is_none() && url.to_file_path().is_ok_and(|p| local_drive(&p)),
            #[cfg(unix)]
            "file" => url.host_str().is_none_or(str::is_empty) && url.to_file_path().is_ok(),
            _ => false,
        };
    }
    // Local filesystem paths must be absolute (never relative or option-like).
    Path::new(trimmed).is_absolute()
}

/// Navigation decision for embedded WebViews (`wry`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebViewNavigation {
    Allow,
    OpenExternal,
    Deny,
}

/// Under the address of a page: what somebody else wrote, in the frame of that page.
pub const PAGE_INSIDE: &str = "inside";

/// Decides whether an embedded WebView displaying `allowed_url` may navigate to `target`.
/// Only the exact assigned loopback artifact URL (or `about:blank`) may load inside the
/// WebView, and in its frame the page inside it, since WebKit asks about frames too;
/// external `http(s)` links are routed to the system browser; all other schemes
/// (`file://`, `javascript:`, `data:`, custom handlers) are denied.
pub fn classify_webview_navigation(target: &str, allowed_url: &str) -> WebViewNavigation {
    let trimmed = target.trim();
    if trimmed == "about:blank" {
        return WebViewNavigation::Allow;
    }
    let Ok(dest) = url::Url::parse(trimmed) else {
        return WebViewNavigation::Deny;
    };
    if !matches!(dest.scheme(), "http" | "https") || dest.host_str().is_none_or(str::is_empty) {
        return WebViewNavigation::Deny;
    }
    if let Ok(allowed) = url::Url::parse(allowed_url.trim())
        && dest.scheme() == allowed.scheme()
        && dest.host_str() == allowed.host_str()
        && dest.port_or_known_default() == allowed.port_or_known_default()
        && let Some(rest) = dest.path().strip_prefix(allowed.path())
        && (rest.is_empty() || rest.strip_prefix('/') == Some(PAGE_INSIDE))
    {
        return WebViewNavigation::Allow;
    }
    WebViewNavigation::OpenExternal
}
