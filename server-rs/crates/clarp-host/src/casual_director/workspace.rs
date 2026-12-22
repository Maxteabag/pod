//! Deterministic, strictly read-only workspace snapshot for the `ConversationDirector`.
//!
//! Pure filesystem Physics (zero filename heuristics, zero domain regexes, zero mutations):
//! lists workspace files sorted by relative path and inlines small UTF-8 text files with
//! 1-indexed line numbers up to fixed byte bounds so read-only questions can be answered
//! accurately in a single low-latency inference pass.

use std::fs;
use std::path::Path;

use serde::Serialize;

const MAX_DEPTH: usize = 4;
const MAX_LISTED_FILES: usize = 64;
const MAX_SINGLE_FILE_BYTES: usize = 12 * 1024;
const MAX_TOTAL_INLINE_BYTES: usize = 36 * 1024;

const SKIPPED_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    "dist",
    "build",
    "__pycache__",
    ".venv",
    "venv",
    ".next",
    ".cache",
];

/// A single small UTF-8 workspace file with 1-indexed line numbers.
#[derive(Debug, Clone, Default, Serialize)]
pub struct WorkspaceFile {
    pub path: String,
    pub lines: usize,
    pub content: String,
}

/// Strictly read-only, bounded snapshot of the agent's working directory.
#[derive(Debug, Clone, Default, Serialize)]
pub struct WorkspaceSnapshot {
    pub files: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub inline_files: Vec<WorkspaceFile>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

/// Captures a bounded, deterministically sorted read-only snapshot of `cwd`.
pub(super) fn capture_workspace(cwd: &Path) -> WorkspaceSnapshot {
    if !cwd.is_dir() {
        return WorkspaceSnapshot::default();
    }
    let mut rel_paths = Vec::new();
    let mut truncated = false;
    collect_paths(cwd, cwd, 0, &mut rel_paths, &mut truncated);
    rel_paths.sort();

    let mut inline_files = Vec::new();
    let mut used_bytes = 0usize;
    for rel in &rel_paths {
        if used_bytes >= MAX_TOTAL_INLINE_BYTES {
            truncated = true;
            break;
        }
        let full = cwd.join(rel);
        let Ok(meta) = fs::symlink_metadata(&full) else {
            continue;
        };
        if !meta.is_file() || meta.len() as usize > MAX_SINGLE_FILE_BYTES {
            if meta.is_file() && meta.len() as usize > MAX_SINGLE_FILE_BYTES {
                truncated = true;
            }
            continue;
        }
        let Ok(bytes) = fs::read(&full) else {
            continue;
        };
        if bytes.contains(&0) {
            continue;
        }
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        let (numbered, line_count) = number_lines(&text);
        if used_bytes + numbered.len() > MAX_TOTAL_INLINE_BYTES {
            truncated = true;
            continue;
        }
        used_bytes += numbered.len();
        inline_files.push(WorkspaceFile {
            path: rel.clone(),
            lines: line_count,
            content: numbered,
        });
    }

    WorkspaceSnapshot {
        files: rel_paths,
        inline_files,
        truncated,
    }
}

fn collect_paths(
    root: &Path,
    dir: &Path,
    depth: usize,
    out: &mut Vec<String>,
    truncated: &mut bool,
) {
    if depth > MAX_DEPTH || out.len() >= MAX_LISTED_FILES {
        if out.len() >= MAX_LISTED_FILES {
            *truncated = true;
        }
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<_> = entries.flatten().collect();
    children.sort_by_key(|entry| entry.file_name());
    for entry in children {
        if out.len() >= MAX_LISTED_FILES {
            *truncated = true;
            return;
        }
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str.starts_with('.') || SKIPPED_DIRS.contains(&name_str) {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect_paths(root, &path, depth + 1, out, truncated);
        } else if meta.is_file()
            && let Ok(rel) = path.strip_prefix(root)
        {
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
}

fn number_lines(text: &str) -> (String, usize) {
    let mut out = String::with_capacity(text.len() + 64);
    let mut count = 0usize;
    for (idx, line) in text.lines().enumerate() {
        count = idx + 1;
        if idx > 0 {
            out.push('\n');
        }
        out.push_str(&count.to_string());
        out.push_str(": ");
        out.push_str(line);
    }
    (out, count)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn capture_workspace_numbers_text_files_and_skips_git_and_binary() {
        let dir = std::env::temp_dir().join(format!("clarp-casual-ws-{}", crate::ids::hex(8)));
        fs::create_dir_all(dir.join(".git")).unwrap();
        fs::create_dir_all(dir.join("docs")).unwrap();
        fs::write(dir.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(
            dir.join("auth.py"),
            "def valid(t, now):\n    return t >= now\n",
        )
        .unwrap();
        fs::write(dir.join("docs/spec.md"), "Rev 4\n").unwrap();
        fs::write(dir.join("blob.bin"), b"\x00\x01\x02binary").unwrap();

        let snap = capture_workspace(&dir);
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(snap.files, vec!["auth.py", "blob.bin", "docs/spec.md"]);
        assert_eq!(snap.inline_files.len(), 2);
        assert_eq!(snap.inline_files[0].path, "auth.py");
        assert_eq!(snap.inline_files[0].lines, 2);
        assert_eq!(
            snap.inline_files[0].content,
            "1: def valid(t, now):\n2:     return t >= now"
        );
        assert_eq!(snap.inline_files[1].path, "docs/spec.md");
        assert_eq!(snap.inline_files[1].content, "1: Rev 4");
    }
}
