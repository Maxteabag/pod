//! Deterministic text utilities for tracked intentions: ID validation, status normalization,
//! progress calculation, attachment path stripping, and title/slug helpers.

pub fn valid_id(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.is_empty() || bytes.len() > 96 {
        return false;
    }
    let first = bytes[0];
    if !first.is_ascii_alphanumeric() {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(*b, b'-' | b'_' | b':' | b'.'))
}

/// Normalize any legacy or alias status string to one of the canonical statuses:
/// `captured`, `triaged`, `active`, `verify`, `blocked`, `done`, `closed` (plus
/// `possibly_dropped`, `waiting_on_you`, `verified_done`).
pub fn normalize_status(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "captured" | "open" | "new" | "inbox" => "captured",
        "triaged" | "triage" | "planned" | "assigned" => "triaged",
        "active" | "partial" | "in_progress" | "in-progress" | "running" | "working" => "active",
        "verify" | "verifying" | "review" | "in_review" | "in-review" => "verify",
        "blocked" | "paused" | "failed" | "limited" | "usage_limited" | "budget_limited" => {
            "blocked"
        }
        "possibly_dropped" => "possibly_dropped",
        "waiting_on_you" => "waiting_on_you",
        "verified_done" => "verified_done",
        "done" | "completed" | "complete" | "answered" | "closed_with_evidence" => "done",
        "closed" | "closed_superseded" | "superseded" | "cancelled" | "canceled" | "merged" => {
            "closed"
        }
        _ => "captured",
    }
}

pub fn status_rank(status: &str) -> u8 {
    match status {
        "blocked" | "waiting_on_you" | "possibly_dropped" => 0,
        "verify" => 1,
        "active" => 2,
        "triaged" => 3,
        "captured" => 4,
        "done" | "verified_done" => 5,
        "closed" => 6,
        _ => 7,
    }
}

pub fn clamp_progress(val: f64) -> f64 {
    if val.is_nan() {
        0.0
    } else {
        val.clamp(0.0, 1.0)
    }
}

/// Real progress ONLY: never fabricates percentages from status alone.
pub fn compute_progress(
    status: &str,
    completed_steps: usize,
    total_steps: usize,
    explicit_progress: Option<f64>,
    has_evidence: bool,
) -> Option<f64> {
    if total_steps > 0 {
        Some(clamp_progress(completed_steps as f64 / total_steps as f64))
    } else if let Some(explicit) = explicit_progress {
        Some(clamp_progress(explicit))
    } else if matches!(status, "done" | "verified_done") && has_evidence {
        Some(1.0)
    } else {
        None
    }
}

pub const MEDIA_ATTACHMENT_EXTENSIONS: &[&str] = &[
    ".jpg", ".jpeg", ".png", ".webp", ".gif", ".heic", ".heif", ".bmp", ".tiff", ".tif", ".svg",
    ".mp4", ".mov", ".webm", ".mkv", ".m4a", ".mp3", ".wav", ".ogg", ".opus", ".aac", ".pdf",
];

pub fn is_local_attachment_path(token: &str) -> bool {
    let stripped = token.trim_matches(|c: char| {
        matches!(
            c,
            '(' | ')' | '[' | ']' | '<' | '>' | '"' | '\'' | '`' | ',' | ';'
        )
    });
    let path = stripped.strip_prefix("file://").unwrap_or(stripped);
    if path.len() <= 2 || (!path.starts_with('/') && !path.starts_with("~/")) {
        return false;
    }
    let lower = path.to_ascii_lowercase();
    if let Some((_, tail)) = lower.split_once("/uploads/")
        && !tail.is_empty()
    {
        return true;
    }
    if lower.starts_with("/tmp/")
        || lower.starts_with("/var/tmp/")
        || lower.starts_with("/private/tmp/")
        || lower.starts_with("/var/folders/")
    {
        return true;
    }
    if (lower.starts_with("/home/") || lower.starts_with("/users/") || lower.starts_with("~/"))
        && MEDIA_ATTACHMENT_EXTENSIONS
            .iter()
            .any(|ext| lower.ends_with(ext))
    {
        return true;
    }
    false
}

/// Removes inline local upload / temp / media attachment paths appended by clients
/// (for example `/home/.../.local/share/clarp-host/data/uploads/.../u-...jpg`)
/// while preserving ordinary source-code paths and user prose.
pub fn strip_attachment_paths(text: &str) -> String {
    text.lines()
        .filter_map(|line| {
            let kept: Vec<&str> = line
                .split_whitespace()
                .filter(|token| !is_local_attachment_path(token))
                .collect();
            if kept.is_empty() {
                None
            } else {
                Some(kept.join(" "))
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn derive_title_from_prompt(text: &str) -> String {
    let stripped = strip_attachment_paths(text);
    let effective = if stripped.trim().is_empty() {
        text.trim()
    } else {
        stripped.trim()
    };
    let first_line = effective
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or(effective);
    let cleaned = first_line
        .trim_start_matches(['#', '-', '*', '>', ' '])
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let source = if cleaned.is_empty() {
        effective
    } else {
        cleaned.as_str()
    };
    const MAX_CHARS: usize = 84;
    if source.chars().count() <= MAX_CHARS {
        return source.to_string();
    }
    let prefix: String = source.chars().take(MAX_CHARS).collect();
    if let Some(cut) = prefix.rfind(char::is_whitespace)
        && cut >= 24
    {
        format!("{}…", prefix[..cut].trim_end())
    } else {
        format!("{}…", prefix.trim_end())
    }
}

pub fn slugify_session_hint(owner: &str) -> String {
    let head = owner.split('(').next().unwrap_or(owner).trim();
    let mut out = String::new();
    let mut last_dash = false;
    for ch in head.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }
    out.trim_matches('-').to_string()
}
