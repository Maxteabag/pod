//! `items.json`: loading and saving tracked intentions atomically under a process-wide lock.

use std::path::Path;
use std::sync::{Mutex, MutexGuard, OnceLock};

use serde_json::json;

use crate::error::{Error, ErrorKind};
use crate::model::*;
use crate::record::*;

static STORE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

pub fn lock_store() -> MutexGuard<'static, ()> {
    STORE_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Loads saved tracked intentions from `<root>/items.json` ONLY.
/// Never auto-seeds phantom records from `issue_register.json` on a fresh Host.
pub fn load_tracked_records(root: &Path, now_ms: i64) -> Vec<TrackedIntentionRecord> {
    try_load_tracked_records(root, now_ms).unwrap_or_default()
}

/// Mutations must not replace an unreadable or invalid store with an empty list.
pub fn try_load_tracked_records(
    root: &Path,
    now_ms: i64,
) -> Result<Vec<TrackedIntentionRecord>, Error> {
    match std::fs::read(root.join(ITEMS_FILE)) {
        Ok(bytes) => {
            parse_import_payload(&bytes, now_ms).map_err(|e| Error::new(ErrorKind::Internal, e))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(Error::new(
            ErrorKind::Internal,
            format!("failed reading intentions: {e}"),
        )),
    }
}

pub fn save_tracked_records(root: &Path, records: &[TrackedIntentionRecord]) -> Result<(), Error> {
    std::fs::create_dir_all(root).map_err(|e| {
        Error::new(
            ErrorKind::Internal,
            format!("failed creating intentions directory: {e}"),
        )
    })?;
    let bytes = serde_json::to_vec_pretty(&json!({ "items": records })).map_err(|e| {
        Error::new(
            ErrorKind::Internal,
            format!("failed serializing intentions: {e}"),
        )
    })?;
    let tmp_path = root.join(format!("{ITEMS_FILE}.tmp.{}", crate::id::hex(6)));
    std::fs::write(&tmp_path, bytes).map_err(|e| {
        Error::new(
            ErrorKind::Internal,
            format!("failed writing intentions temp file: {e}"),
        )
    })?;
    std::fs::rename(&tmp_path, root.join(ITEMS_FILE)).map_err(|e| {
        let _ = std::fs::remove_file(&tmp_path);
        Error::new(
            ErrorKind::Internal,
            format!("failed committing intentions file: {e}"),
        )
    })?;
    Ok(())
}
