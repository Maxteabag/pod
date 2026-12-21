//! Persistent user customization layer (`~/.pod/{bin,skills,state}`) sealed inside `PODVAULT`.
//!
//! Base container images are immutable and reset cleanly on sleep/upgrade. This module packs,
//! encrypts, and restores the three persisted user directories using `clarp_e2e::vault::Vault`
//! and `clarp_e2e::hosting::VaultStore`, preserving Unix permissions while rejecting path
//! traversal or symlink escapes.

use std::collections::HashMap;
use std::fs;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

use clarp_e2e::hosting::{StoreError, VaultObject, VaultStore};
use clarp_e2e::vault::{Kek, MAX_RECORD, Unlock, Vault, atomic_write};
use serde::{Deserialize, Serialize};

/// The three user customization directories persisted inside `PODVAULT`.
pub const SUBDIRS: [&str; 3] = ["bin", "skills", "state"];

/// Record name inside `PODVAULT` used for the customization archive.
pub const CUSTOMIZATION_RECORD: &str = "pod-customization-v1";

const ARCHIVE_VERSION: u8 = 1;
const MAX_ENTRIES: usize = 16_384;
const MAX_SINGLE_FILE: usize = 32 * 1024 * 1024;
const MAX_TOTAL_BYTES: usize = MAX_RECORD;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CustomizationArchive {
    version: u8,
    entries: Vec<ArchiveEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ArchiveEntry {
    /// Forward-slash relative path rooted at `<home>/.pod/` (must begin with `bin/`, `skills/`, or `state/`).
    path: String,
    mode: u32,
    kind: EntryKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum EntryKind {
    Dir,
    File { bytes: Vec<u8> },
}

/// Ensures `<home>/.pod/{bin,skills,state}` exist with safe permissions and returns `<home>/.pod/bin`.
pub fn ensure_pod_dirs(home: &Path) -> Result<PathBuf, String> {
    let pod_root = home.join(".pod");
    fs::create_dir_all(&pod_root)
        .map_err(|e| format!("failed to create {}: {e}", pod_root.display()))?;
    for sub in SUBDIRS {
        let dir = pod_root.join(sub);
        fs::create_dir_all(&dir).map_err(|e| format!("failed to create {}: {e}", dir.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = if sub == "state" { 0o700 } else { 0o755 };
            let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(mode));
        }
    }
    Ok(pod_root.join("bin"))
}

fn validate_rel_path(rel: &str) -> Result<PathBuf, String> {
    if rel.is_empty() || rel.len() > 1024 || rel.contains('\0') {
        return Err("invalid customization archive path".into());
    }
    let path = Path::new(rel);
    if path.is_absolute() {
        return Err(format!(
            "absolute path rejected in customization archive: {rel}"
        ));
    }
    let mut parts = Vec::new();
    for comp in path.components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg
                    .to_str()
                    .ok_or_else(|| "non-utf8 path in customization archive".to_string())?;
                if s.is_empty() || s == "." || s == ".." {
                    return Err(format!(
                        "invalid path segment in customization archive: {rel}"
                    ));
                }
                parts.push(s);
            }
            _ => {
                return Err(format!(
                    "disallowed path component in customization archive: {rel}"
                ));
            }
        }
    }
    let Some(first) = parts.first().copied() else {
        return Err("empty customization archive path".into());
    };
    if !SUBDIRS.contains(&first) {
        return Err(format!(
            "path outside ~/.pod/{{bin,skills,state}} rejected: {rel}"
        ));
    }
    let mut out = PathBuf::new();
    for part in parts {
        out.push(part);
    }
    Ok(out)
}

fn collect_tree(
    pod_root: &Path,
    rel_prefix: &str,
    dir: &Path,
    entries: &mut Vec<ArchiveEntry>,
    total_bytes: &mut usize,
) -> Result<(), String> {
    let read_dir = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("failed to read {}: {e}", dir.display())),
    };
    let mut children: Vec<(String, PathBuf)> = read_dir
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_str()?.to_owned();
            Some((name, entry.path()))
        })
        .collect();
    children.sort_by(|a, b| a.0.cmp(&b.0));

    for (name, full_path) in children {
        if entries.len() >= MAX_ENTRIES {
            return Err("customization archive entry limit exceeded".into());
        }
        let rel = format!("{rel_prefix}/{name}");
        validate_rel_path(&rel)?;
        let meta = fs::symlink_metadata(&full_path)
            .map_err(|e| format!("failed to stat {}: {e}", full_path.display()))?;
        if meta.file_type().is_symlink() {
            // Skip symlinks to prevent escaping the vault boundary across resets.
            continue;
        }
        #[cfg(unix)]
        let mode = {
            use std::os::unix::fs::PermissionsExt;
            meta.permissions().mode() & 0o777
        };
        #[cfg(not(unix))]
        let mode = if meta.is_dir() { 0o755 } else { 0o644 };

        if meta.is_dir() {
            entries.push(ArchiveEntry {
                path: rel.clone(),
                mode,
                kind: EntryKind::Dir,
            });
            collect_tree(pod_root, &rel, &full_path, entries, total_bytes)?;
        } else if meta.is_file() {
            let len = usize::try_from(meta.len())
                .map_err(|_| "customization file size overflow".to_string())?;
            if len > MAX_SINGLE_FILE {
                return Err(format!(
                    "customization file {} exceeds single-file limit",
                    full_path.display()
                ));
            }
            *total_bytes = total_bytes
                .checked_add(len)
                .filter(|total| *total <= MAX_TOTAL_BYTES)
                .ok_or_else(|| "customization archive size limit exceeded".to_string())?;
            let bytes = fs::read(&full_path)
                .map_err(|e| format!("failed to read {}: {e}", full_path.display()))?;
            entries.push(ArchiveEntry {
                path: rel,
                mode,
                kind: EntryKind::File { bytes },
            });
        }
    }
    Ok(())
}

/// Packs `<home>/.pod/{bin,skills,state}` into a deterministic zstd-compressed payload.
pub fn pack_pod_dir(home: &Path) -> Result<Vec<u8>, String> {
    let pod_root = home.join(".pod");
    let mut entries = Vec::new();
    let mut total_bytes = 0usize;
    for sub in SUBDIRS {
        let dir = pod_root.join(sub);
        if dir.is_dir() {
            collect_tree(&pod_root, sub, &dir, &mut entries, &mut total_bytes)?;
        }
    }
    let archive = CustomizationArchive {
        version: ARCHIVE_VERSION,
        entries,
    };
    let json = serde_json::to_vec(&archive)
        .map_err(|e| format!("failed to serialize customization archive: {e}"))?;
    zstd::stream::encode_all(json.as_slice(), 3)
        .map_err(|e| format!("failed to compress customization archive: {e}"))
}

/// Decompresses and restores a packed customization payload into `<home>/.pod/{bin,skills,state}`.
pub fn unpack_pod_dir(home: &Path, compressed: &[u8]) -> Result<(), String> {
    let decoder = zstd::stream::read::Decoder::new(compressed)
        .map_err(|e| format!("failed to initialize zstd decoder: {e}"))?;
    let mut limited = decoder.take((MAX_TOTAL_BYTES + 1) as u64);
    let mut raw = Vec::new();
    limited
        .read_to_end(&mut raw)
        .map_err(|e| format!("failed to decompress customization archive: {e}"))?;
    if raw.len() > MAX_TOTAL_BYTES {
        return Err("decompressed customization archive exceeds size limit".into());
    }
    let archive: CustomizationArchive =
        serde_json::from_slice(&raw).map_err(|e| format!("invalid customization archive: {e}"))?;
    if archive.version != ARCHIVE_VERSION {
        return Err(format!(
            "unsupported customization archive version: {}",
            archive.version
        ));
    }
    if archive.entries.len() > MAX_ENTRIES {
        return Err("customization archive entry limit exceeded".into());
    }

    ensure_pod_dirs(home)?;
    let pod_root = home.join(".pod");
    for entry in &archive.entries {
        let rel = validate_rel_path(&entry.path)?;
        let target = pod_root.join(&rel);
        match &entry.kind {
            EntryKind::Dir => {
                fs::create_dir_all(&target)
                    .map_err(|e| format!("failed to create dir {}: {e}", target.display()))?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let safe_mode = (entry.mode & 0o777) | 0o700;
                    let _ = fs::set_permissions(&target, fs::Permissions::from_mode(safe_mode));
                }
            }
            EntryKind::File { bytes } => {
                if bytes.len() > MAX_SINGLE_FILE {
                    return Err("customization file exceeds limit".into());
                }
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent)
                        .map_err(|e| format!("failed to create dir {}: {e}", parent.display()))?;
                }
                atomic_write(&target, &[bytes.as_slice()])
                    .map_err(|e| format!("failed to write {}: {e}", target.display()))?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let safe_mode = entry.mode & 0o777;
                    let _ = fs::set_permissions(&target, fs::Permissions::from_mode(safe_mode));
                }
            }
        }
    }
    Ok(())
}

/// Seals `<home>/.pod/{bin,skills,state}` into an authenticated `PODVAULT` checkpoint and stores
/// it atomically in `store` under `alias` using compare-and-swap (`put_if_match`).
pub fn seal_to_store(
    home: &Path,
    staging_dir: &Path,
    store: &dyn VaultStore,
    alias: &str,
    kek: &Kek,
    generation: u64,
    expected_etag: Option<&str>,
) -> Result<String, String> {
    let compressed = pack_pod_dir(home)?;
    fs::create_dir_all(staging_dir).map_err(|e| format!("failed to create staging dir: {e}"))?;
    let temp_vault = staging_dir.join(format!("seal-{}.podvault", crate::ids::uuid()));
    let vault = Vault::create_checkpoint(None, Some(kek), generation, Some(alias))
        .map_err(|e| format!("failed to create PODVAULT checkpoint: {e}"))?;
    let write_res = vault.write(&temp_vault, CUSTOMIZATION_RECORD, &compressed);
    let sealed_bytes = match write_res {
        Ok(()) => {
            let bytes =
                fs::read(&temp_vault).map_err(|e| format!("failed to read staged PODVAULT: {e}"));
            let _ = fs::remove_file(&temp_vault);
            bytes?
        }
        Err(e) => {
            let _ = fs::remove_file(&temp_vault);
            return Err(format!("failed to seal PODVAULT checkpoint: {e}"));
        }
    };
    store
        .put_if_match(alias, expected_etag, &sealed_bytes)
        .map_err(|e| format!("VaultStore put_if_match failed: {e:?}"))
}

/// Hydrates `<home>/.pod/{bin,skills,state}` from `store` under `alias` using the device-held `kek`.
///
/// Returns `Ok(None)` when no checkpoint exists yet (initializes empty `~/.pod/{bin,skills,state}`),
/// or `Ok(Some(etag))` when restored and authenticated. Fails closed if the `kek` is wrong or the
/// checkpoint is tampered/rolled back below `min_generation`.
pub fn hydrate_from_store(
    home: &Path,
    staging_dir: &Path,
    store: &dyn VaultStore,
    alias: &str,
    kek: &Kek,
    min_generation: Option<u64>,
) -> Result<Option<String>, String> {
    let Some(obj) = store
        .get(alias)
        .map_err(|e| format!("VaultStore get failed: {e:?}"))?
    else {
        ensure_pod_dirs(home)?;
        return Ok(None);
    };
    if obj.bytes.is_empty() {
        ensure_pod_dirs(home)?;
        return Ok(Some(obj.etag));
    }
    fs::create_dir_all(staging_dir).map_err(|e| format!("failed to create staging dir: {e}"))?;
    let temp_vault = staging_dir.join(format!("open-{}.podvault", crate::ids::uuid()));
    atomic_write(&temp_vault, &[obj.bytes.as_slice()])
        .map_err(|e| format!("failed to stage PODVAULT for open: {e}"))?;
    let opened = Vault::read_checkpoint(
        &temp_vault,
        CUSTOMIZATION_RECORD,
        Unlock::Recovery(kek),
        min_generation,
        Some(alias),
    );
    let _ = fs::remove_file(&temp_vault);
    let (_, plaintext) =
        opened.map_err(|e| format!("PODVAULT authentication/decryption failed: {e}"))?;
    unpack_pod_dir(home, &plaintext)?;
    Ok(Some(obj.etag))
}

/// Local filesystem-backed [`VaultStore`] with atomic CAS revisions, used for Managed Mode
/// container staging directories or local encrypted checkpoints.
pub struct FileVaultStore {
    root: PathBuf,
    state: Mutex<FileStoreState>,
}

#[derive(Default)]
struct FileStoreState {
    revision: u64,
    etags: HashMap<String, String>,
}

impl FileVaultStore {
    pub fn open(root: PathBuf) -> Result<Self, String> {
        fs::create_dir_all(&root)
            .map_err(|e| format!("failed to create FileVaultStore {}: {e}", root.display()))?;
        let mut state = FileStoreState::default();
        if let Ok(entries) = fs::read_dir(&root) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if let Some(alias) = name.strip_suffix(".podvault") {
                    state.revision = state.revision.saturating_add(1);
                    state
                        .etags
                        .insert(alias.to_owned(), state.revision.to_string());
                }
            }
        }
        Ok(Self {
            root,
            state: Mutex::new(state),
        })
    }

    fn path_for(&self, alias: &str) -> Result<PathBuf, StoreError> {
        if alias.is_empty()
            || alias.len() > 128
            || alias.contains('/')
            || alias.contains('\\')
            || alias.contains("..")
            || alias.contains('\0')
        {
            return Err(StoreError::InvalidAlias);
        }
        Ok(self.root.join(format!("{alias}.podvault")))
    }
}

impl VaultStore for FileVaultStore {
    fn get(&self, alias: &str) -> Result<Option<VaultObject>, StoreError> {
        let path = self.path_for(alias)?;
        let guard = self.state.lock().map_err(|_| StoreError::Unavailable)?;
        let Some(etag) = guard.etags.get(alias).cloned() else {
            return Ok(None);
        };
        match fs::read(&path) {
            Ok(bytes) => Ok(Some(VaultObject { etag, bytes })),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(StoreError::Unavailable),
        }
    }

    fn put_if_match(
        &self,
        alias: &str,
        expected_etag: Option<&str>,
        bytes: &[u8],
    ) -> Result<String, StoreError> {
        let path = self.path_for(alias)?;
        let mut guard = self.state.lock().map_err(|_| StoreError::Unavailable)?;
        if guard.etags.get(alias).map(String::as_str) != expected_etag {
            return Err(StoreError::Conflict);
        }
        guard.revision = guard
            .revision
            .checked_add(1)
            .ok_or(StoreError::Unavailable)?;
        let next_etag = guard.revision.to_string();
        atomic_write(&path, &[bytes]).map_err(|_| StoreError::Unavailable)?;
        guard.etags.insert(alias.to_owned(), next_etag.clone());
        Ok(next_etag)
    }

    fn delete(&self, alias: &str) -> Result<(), StoreError> {
        let path = self.path_for(alias)?;
        let mut guard = self.state.lock().map_err(|_| StoreError::Unavailable)?;
        guard.etags.remove(alias);
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err(StoreError::Unavailable),
        }
    }
}
