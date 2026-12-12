//! One registry for field-based forms and native dashboard templates under
//! `<data_dir>/artifact-types/<type_id>.json`.

use clarp_artifacts::native_ui::Definition;
use serde::Serialize;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

use clarp_artifacts::custom_types::{
    ArtifactTypeSpec, MAX_SPEC_BYTES, is_valid_slug, validate_type_spec,
};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum TypeSpec {
    Fields(ArtifactTypeSpec),
    Native(Definition),
}

impl TypeSpec {
    pub fn id(&self) -> &str {
        match self {
            Self::Fields(spec) => &spec.type_id,
            Self::Native(spec) => &spec.type_id,
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if !is_valid_slug(self.id()) {
            return Err("invalid artifact type id".into());
        }
        match self {
            Self::Fields(spec) => validate_type_spec(spec).map_err(|e| e.to_string()),
            Self::Native(spec) => spec.validate(),
        }
    }
}

/// Persisted custom artifact type record returned by the store and port layer.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredArtifactType {
    pub spec: TypeSpec,
    pub updated_at: i64,
}

/// Directory storing custom artifact type JSON specifications inside a Host's data directory.
pub(crate) fn artifact_types_root(data_dir: &Path) -> PathBuf {
    data_dir.join("artifact-types")
}

/// Lists all valid persisted custom artifact types in deterministic `type_id` order.
pub(crate) fn list(root: &Path) -> Result<Vec<StoredArtifactType>, String> {
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(format!("failed reading artifact-types directory: {err}")),
    };

    let mut out = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|err| format!("failed reading directory entry: {err}"))?;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if stem.starts_with('.') || !is_valid_slug(stem) {
            continue;
        }
        match read_spec_file(&path, stem) {
            Ok(stored) => out.push(stored),
            Err(reason) => {
                eprintln!(
                    "clarp-host: skipping unreadable custom artifact type '{}': {reason}",
                    path.display()
                );
            }
        }
    }

    out.sort_by(|a, b| a.spec.id().cmp(b.spec.id()));
    Ok(out)
}

/// Loads a single persisted custom artifact type by slug (`None` when absent).
pub(crate) fn get(root: &Path, type_id: &str) -> Result<Option<StoredArtifactType>, String> {
    if !is_valid_slug(type_id) {
        return Err("invalid artifact type id".to_string());
    }
    let path = root.join(format!("{type_id}.json"));
    if !path.is_file() {
        return Ok(None);
    }
    read_spec_file(&path, type_id).map(Some)
}

/// Atomically creates or updates `<root>/<type_id>.json`.
///
/// Returns `(stored, created)` where `created` is `true` if no file existed previously.
pub(crate) fn upsert(
    root: &Path,
    spec: &TypeSpec,
    now_ms: i64,
    create_only: bool,
) -> Result<(StoredArtifactType, bool), String> {
    spec.validate()?;
    let id = spec.id();
    std::fs::create_dir_all(root)
        .map_err(|err| format!("failed creating artifact-types directory: {err}"))?;
    let target = root.join(format!("{id}.json"));
    let created = !target.try_exists().map_err(|err| err.to_string())?;
    let encoded = serde_json::to_vec(spec).map_err(|err| err.to_string())?;
    if encoded.len() > MAX_SPEC_BYTES {
        return Err("artifact type spec exceeds size limit".into());
    }

    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = root.join(format!(".{id}.{}.{seq}.tmp", std::process::id()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&tmp).map_err(|err| err.to_string())?;
    // Promotion must never overwrite a type saved by a concurrent caller. Link a
    // fully written file into place in a single create-if-absent operation.
    let committed = file
        .write_all(&encoded)
        .and_then(|()| file.sync_all())
        .and_then(|()| {
            if create_only {
                std::fs::hard_link(&tmp, &target)
            } else {
                std::fs::rename(&tmp, &target)
            }
        });
    if create_only || committed.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    committed.map_err(|err| {
        if err.kind() == std::io::ErrorKind::AlreadyExists {
            "artifact type already exists".to_string()
        } else {
            format!("failed saving artifact type: {err}")
        }
    })?;
    Ok((
        StoredArtifactType {
            spec: spec.clone(),
            updated_at: now_ms,
        },
        created,
    ))
}

/// Deletes `<root>/<type_id>.json`. Returns `Ok(true)` if removed or `Ok(false)` if absent.
pub(crate) fn delete(root: &Path, type_id: &str) -> Result<bool, String> {
    if !is_valid_slug(type_id) {
        return Err("invalid artifact type id".to_string());
    }
    let path = root.join(format!("{type_id}.json"));
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(format!("failed deleting artifact type file: {err}")),
    }
}

fn read_spec_file(path: &Path, expected_id: &str) -> Result<StoredArtifactType, String> {
    let meta = std::fs::symlink_metadata(path)
        .map_err(|err| format!("failed reading file metadata: {err}"))?;
    if !meta.is_file() {
        return Err("invalid artifact type file".into());
    }
    if meta.len() > MAX_SPEC_BYTES as u64 {
        return Err("artifact type file exceeds maximum allowed size".to_string());
    }
    let bytes = std::fs::read(path).map_err(|err| format!("failed reading file: {err}"))?;
    let raw: serde_json::Value = serde_json::from_slice(&bytes).map_err(|err| err.to_string())?;
    let spec = if raw.get("schema").is_some() {
        TypeSpec::Native(Definition::parse(raw)?)
    } else {
        TypeSpec::Fields(serde_json::from_value(raw).map_err(|err| err.to_string())?)
    };
    if spec.id() != expected_id {
        return Err("artifact type id does not match file name".into());
    }
    spec.validate()?;

    let updated_at = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);

    Ok(StoredArtifactType { spec, updated_at })
}
