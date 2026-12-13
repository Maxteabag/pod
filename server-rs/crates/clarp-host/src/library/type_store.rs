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

/// A redacted GET followed by PUT does not authorize removal of a program.
/// Carry which fields were explicitly supplied all the way to the writer.
#[derive(Clone, Copy, Debug)]
pub enum TypeWrite {
    Create,
    SaveFields,
    SaveNative {
        command_given: bool,
        action_given: bool,
    },
}

impl TypeWrite {
    pub(super) fn check(self, old: Option<&StoredArtifactType>) -> Result<(), &'static str> {
        let Some(old) = old else { return Ok(()) };
        match (self, &old.spec) {
            (Self::Create, _) => Err("artifact type already exists"),
            (Self::SaveFields, TypeSpec::Fields(_)) => Ok(()),
            (
                Self::SaveNative {
                    command_given,
                    action_given,
                },
                TypeSpec::Native(def),
            ) => {
                if (!command_given && def.command.is_some())
                    || (!action_given && def.action_command.is_some())
                {
                    Err("restate existing local hooks, or send null to remove them")
                } else {
                    Ok(())
                }
            }
            _ => Err("artifact type id belongs to a different kind of template"),
        }
    }
}

#[derive(Debug)]
pub(super) enum WriteError {
    Unauthorized,
    Conflict(&'static str),
    Storage(String),
}

impl From<String> for WriteError {
    fn from(message: String) -> Self {
        Self::Storage(message)
    }
}

impl From<std::io::Error> for WriteError {
    fn from(err: std::io::Error) -> Self {
        Self::Storage(err.to_string())
    }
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
pub(super) fn upsert(
    root: &Path,
    spec: &TypeSpec,
    now_ms: i64,
    operation: TypeWrite,
) -> Result<(StoredArtifactType, bool), WriteError> {
    spec.validate()?;
    let id = spec.id();
    std::fs::create_dir_all(root)
        .map_err(|err| format!("failed creating artifact-types directory: {err}"))?;
    let target = root.join(format!("{id}.json"));
    let encoded = serde_json::to_vec(spec).map_err(|err| err.to_string())?;
    if encoded.len() > MAX_SPEC_BYTES {
        return Err(WriteError::Storage(
            "artifact type spec exceeds size limit".into(),
        ));
    }

    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = root.join(format!(".{id}.{}.{seq}.tmp", std::process::id()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&tmp)?;
    let create_only = matches!(operation, TypeWrite::Create);
    // Promotion must never overwrite a type saved by a concurrent caller. Link a
    // fully written file into place in a single create-if-absent operation.
    let committed = (|| -> Result<bool, WriteError> {
        file.write_all(&encoded)?;
        file.sync_all()?;
        // Readers see whole files. Serialize only the check and publication
        // in this registry, including writes from another Host process.
        let directory = std::fs::File::open(root)?;
        directory.lock()?;
        if create_only {
            return match std::fs::hard_link(&tmp, &target) {
                Ok(()) => Ok(true),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    Err(WriteError::Conflict("artifact type already exists"))
                }
                Err(err) => Err(err.into()),
            };
        }
        let previous = get(root, id)?;
        operation
            .check(previous.as_ref())
            .map_err(WriteError::Conflict)?;
        std::fs::rename(&tmp, &target)?;
        Ok(previous.is_none())
    })();
    if create_only || committed.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    let created = committed?;
    Ok((
        StoredArtifactType {
            spec: spec.clone(),
            updated_at: now_ms,
        },
        created,
    ))
}

/// Deletes `<root>/<type_id>.json`. Returns `Ok(true)` if removed or `Ok(false)` if absent.
pub(super) fn delete(root: &Path, type_id: &str, native_allowed: bool) -> Result<bool, WriteError> {
    if !is_valid_slug(type_id) {
        return Err(WriteError::Storage("invalid artifact type id".into()));
    }
    let path = root.join(format!("{type_id}.json"));
    let directory = match std::fs::File::open(root) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err.into()),
    };
    directory.lock()?;
    if !native_allowed
        && get(root, type_id)?.is_some_and(|row| matches!(row.spec, TypeSpec::Native(_)))
    {
        return Err(WriteError::Unauthorized);
    }
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(WriteError::Storage(format!(
            "failed deleting artifact type file: {err}"
        ))),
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
    // Before native artifacts shipped the field registry allowed this ID.
    // Keep the existing file exportable while reserving the ID for new writes.
    if let TypeSpec::Fields(fields) = &spec
        && expected_id == clarp_artifacts::native_ui::KIND
    {
        if let Err(errors) = validate_type_spec(fields)
            && errors
                .violations
                .iter()
                .any(|v| v.code != "reserved_type_id")
        {
            return Err(errors.to_string());
        }
    } else {
        spec.validate()?;
    }

    let updated_at = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);

    Ok(StoredArtifactType { spec, updated_at })
}
