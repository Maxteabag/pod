/// Maximum serialized size of a single `ArtifactTypeSpec` definition (128 KiB).
pub const MAX_SPEC_BYTES: usize = 128 * 1024;

/// Maximum length of a `type_id`, `view_id`, or `target_type` slug.
pub const MAX_SLUG_LEN: usize = 64;

/// Minimum length of a `type_id` slug.
pub const MIN_TYPE_ID_LEN: usize = 2;

/// Built-in core artifact kinds that cannot be shadowed by a custom `ArtifactTypeSpec::type_id`.
pub const RESERVED_BUILTIN_TYPE_IDS: [&str; 18] = [
    "native_ui",
    "decision",
    "html_form",
    "render_spec",
    "plan",
    "document",
    "research",
    "data",
    "code_change",
    "release",
    "directory",
    "workflow_run",
    "file",
    "report",
    "image",
    "image_gallery",
    "live_task",
    "event",
];

/// Returns whether `raw` is a safe slug (`[a-z][a-z0-9_-]{min-1..max-1}`, no trailing separator).
pub fn is_valid_slug(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.len() < MIN_TYPE_ID_LEN || bytes.len() > MAX_SLUG_LEN {
        return false;
    }
    if !bytes[0].is_ascii_lowercase() {
        return false;
    }
    if matches!(bytes[bytes.len() - 1], b'_' | b'-') {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
}

/// Returns whether `raw` is a valid snake_case field key (`[a-z][a-z0-9_]{0..63}`).
pub fn is_valid_field_key(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_SLUG_LEN {
        return false;
    }
    if !bytes[0].is_ascii_lowercase() {
        return false;
    }
    if bytes[bytes.len() - 1] == b'_' {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
}
