//! What an app asks of any Host, whatever the Host says it has.
//!
//! An app gates few of its calls on what a Host lists (`capabilities.features`): the rest it
//! makes of every Host it is paired with. Counted on the Python Host's own log over three
//! days, three in ten of all requests were to routes this Host did not have, and most of
//! them were these: which agent the user is looking at, whether the app is in front, and
//! the lists an app's screens are made of. They are answered here: with what is so, where
//! this Host keeps it, and with a list that is empty where it keeps nothing of the kind.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use std::collections::HashMap;

use axum::extract::{Extension, Query, Request, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use clarp_kernel::media;
use clarp_kernel::told::{self, Humanness};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::edge::{ApiError, App, Principal};
use crate::ids;
use crate::media::header_text;
use crate::pairing::Scope;

fn bad(message: &str) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, message)
}

/// `POST /focus` with `{session}`: the app says which agent its user is looking at. An agent
/// nobody has is nothing to look at, and no error either.
async fn focus(
    State(app): State<App>,
    Extension(principal): Extension<crate::edge::Principal>,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    let Ok(Value::Object(said)) = serde_json::from_slice::<Value>(&body) else {
        return Err(bad("bad json"));
    };
    let session = crate::edge::body_text(&said, "session")?;
    if session.is_empty() {
        return Err(bad("session required"));
    }
    // Nobody is told: the app that says it is the one that knows.
    if app.fleet.open(session.to_string()).await?.is_some() {
        // The chat this client opened, for what it records next.
        crate::edge::opened_by(&app, &principal, session).await;
    }
    // The user turned to this agent: what the herald held of it is played.
    app.mouth.opened(session).await;
    Ok(Json(json!({ "ok": true })))
}

/// `POST /application-activity`: an app reports whether it is in front and when its user
/// last touched it. Only for whoever may speak for a person: the administrator, or a device
/// with full scope.
async fn activity(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    if app.config.auth_token.is_empty() {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "authentication required",
        ));
    }
    let owner = match &principal {
        Principal::Administrator => "administrator".to_string(),
        Principal::Device {
            device_id,
            scope: Scope::Full,
        } => device_id.clone(),
        _ => {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "full device access required",
            ));
        }
    };
    let Ok(report @ Value::Object(_)) = serde_json::from_slice::<Value>(&body) else {
        return Err(bad("object required"));
    };
    let now = app.clock.now_ms();
    let taken = match app.activity.lock() {
        Ok(mut leases) => leases.report(&owner, &report, now),
        Err(_) => Err("activity is not kept right now".to_string()),
    };
    match taken {
        Ok(accepted) => Ok(Json(json!({ "accepted": accepted }))),
        Err(why) => Err(bad(&why)),
    }
}

/// How many of an app's reports of itself are kept: the oldest go first.
const DIAGNOSTICS_KEPT: usize = 200;

/// What a report counts, by kind, as the Python Host counts it (`lib/ios_diagnostics.py`):
/// the lists the phone's system hands an app of its crashes, its hangs, and where it used
/// too much of the processor, wrote too much to the disk, or was slow to start.
fn diagnostic_counts(report: &Value) -> [(&'static str, usize); 5] {
    let of = |key: &str| {
        report
            .get(key)
            .and_then(Value::as_array)
            .map_or(0, Vec::len)
    };
    [
        ("crashes", of("crashDiagnostics")),
        ("hangs", of("hangDiagnostics")),
        ("cpu", of("cpuExceptionDiagnostics")),
        ("disk", of("diskWriteExceptionDiagnostics")),
        ("launches", of("appLaunchDiagnostics")),
    ]
}

/// Keeps a report under its name, and of all the reports the newest ones.
fn kept_report(directory: &Path, name: &str, report: &[u8]) -> std::io::Result<()> {
    std::fs::create_dir_all(directory)?;
    written_whole(&directory.join(name), report)?;
    // A report's name begins with the moment it came: the names in their order are the
    // reports in theirs.
    let mut names: Vec<String> = std::fs::read_dir(directory)?
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| name.starts_with("ios-diagnostic-") && name.ends_with(".json"))
        .collect();
    names.sort();
    let too_many = names.len().saturating_sub(DIAGNOSTICS_KEPT);
    for old in &names[..too_many] {
        let _ = std::fs::remove_file(directory.join(old));
    }
    Ok(())
}

/// `POST /crash`: an app hands over what the phone's system told it of itself (crashes,
/// hangs, with their call stacks). Each report is kept as a file under the data directory,
/// the newest two hundred of them, and the journal says how many of each kind it counts,
/// never what is in it.
async fn app_diagnostics(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    // A report is an object; nothing at all is an empty one, as on the Python Host.
    let report = match serde_json::from_slice::<Value>(&body) {
        _ if body.is_empty() => json!({}),
        Ok(report @ Value::Object(_)) => report,
        _ => return Err(bad("bad json")),
    };
    let name = format!("ios-diagnostic-{}-{}.json", app.clock.now_ms(), ids::hex(4));
    let written = serde_json::to_vec_pretty(&crate::client_events::redact_report(&report))
        .unwrap_or_default();
    let counts = diagnostic_counts(&report);
    let (directory, bytes, file) = (
        app.config.data_dir.join("crashes"),
        written.len(),
        name.clone(),
    );
    let kept = tokio::task::spawn_blocking(move || kept_report(&directory, &file, &written)).await;
    if !matches!(kept, Ok(Ok(()))) {
        eprintln!("clarp-host: an app's report of itself could not be kept");
        return Err(ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "store failed",
        ));
    }
    let mut detail = json!({"file": name, "bytes": bytes});
    for (kind, count) in counts {
        detail[kind] = json!(count);
    }
    let level = if counts[0].1 > 0 || counts[1].1 > 0 {
        "fault"
    } else {
        "info"
    };
    let item = json!({"event": "metrickit_report", "level": level, "detail": detail});
    if let Err(why) = crate::client_events::record(&app, &principal, &headers, &[item]).await {
        eprintln!("clientEventsKeepFail {why}");
    }
    let counted: Vec<String> = counts
        .iter()
        .map(|(kind, count)| format!("{kind}={count}"))
        .collect();
    eprintln!(
        "clarp-host: an app reported of itself: {name} {} bytes={bytes}",
        counted.join(" ")
    );
    Ok(Json(json!({ "ok": true })))
}

#[path = "upload_library.rs"]
mod upload_library;
#[path = "uploads.rs"]
mod uploads;
pub(crate) use uploads::sweep as sweep_upload_chunks;

/// Serialize publication by ID. Rechecking a large replay on disk should not
/// hold a single global lock across all sessions.
static UPLOADS: [Mutex<()>; 256] = [const { Mutex::new(()) }; 256];

/// Why a file a user attached was not kept.
#[derive(Debug)]
enum NotKept {
    /// The request named an unsafe target directory.
    Invalid(&'static str),
    /// The id it came under is another file's.
    Another(&'static str),
    Disk(std::io::Error),
}

/// Strictly validates an explicit `X-Session` header for `POST /upload` so it cannot
/// escape the uploads directory or target internal directories such as `.upload-records`.
pub(crate) fn validate_upload_session(raw: &str) -> Result<String, &'static str> {
    if raw.contains('\0') || raw.contains('/') || raw.contains('\\') || raw.contains("..") {
        return Err("invalid session");
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('.') {
        return Err("invalid session");
    }
    Ok(trimmed.to_string())
}

impl From<std::io::Error> for NotKept {
    fn from(error: std::io::Error) -> Self {
        Self::Disk(error)
    }
}

fn hex(digest: &[u8]) -> String {
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Writes a file whole or not at all: beside its place first, then moved into it.
fn written_whole(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("upload");
    let beside = path.with_file_name(format!(".{name}.{}", ids::hex(6)));
    let done = (|| {
        let mut file = std::fs::File::create(&beside)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        std::fs::rename(&beside, path)
    })();
    if done.is_err() {
        let _ = std::fs::remove_file(&beside);
    }
    done
}

fn upload_directory(root: &Path, directory: &Path) -> Result<PathBuf, NotKept> {
    if directory.parent() != Some(root) {
        return Err(NotKept::Invalid("invalid session"));
    }
    let Some(dir_name) = directory.file_name().and_then(|n| n.to_str()) else {
        return Err(NotKept::Invalid("invalid session"));
    };
    if dir_name.is_empty() || dir_name.starts_with('.') || dir_name == "." || dir_name == ".." {
        return Err(NotKept::Invalid("invalid session"));
    }
    std::fs::create_dir_all(root)?;
    let canonical_root = std::fs::canonicalize(root)?;
    if !root.symlink_metadata()?.is_dir() {
        return Err(NotKept::Invalid("invalid uploads root"));
    }
    std::fs::create_dir_all(directory)?;
    if !directory.symlink_metadata()?.is_dir() {
        return Err(NotKept::Invalid("invalid session"));
    }
    let directory = std::fs::canonicalize(directory)?;
    if directory.parent() != Some(canonical_root.as_path()) {
        return Err(NotKept::Invalid("invalid session"));
    }
    Ok(directory)
}

fn kept(
    root: &Path,
    upload: &uploads::Upload,
    staged: &Path,
    size: u64,
    sha256: &str,
    is_original: impl Fn(&Path) -> bool,
) -> Result<PathBuf, NotKept> {
    let directory = upload_directory(root, &root.join(media::upload_directory(&upload.session)))?;
    let name = upload.name.as_str();
    let content_type = upload.content_type.as_str();
    let same_file =
        |path: &Path| uploads::digest(path).is_ok_and(|(len, hash)| len == size && hash == sha256);
    let Some(id) = upload.id.as_deref() else {
        // No id: every request keeps a new file.
        let path = directory.join(format!("{}-{name}", ids::hex(4)));
        std::fs::rename(staged, &path)?;
        return Ok(path);
    };
    let digest = Sha256::digest(id.as_bytes());
    let _one_at_a_time = UPLOADS[usize::from(digest[0])].lock();
    let key = hex(&digest);
    let records = root.join(".upload-records");
    std::fs::create_dir_all(&records)?;
    let record_path = records.join(format!("{key}.json"));
    let said = |record: &Value, field: &str| record[field].as_str().unwrap_or("").to_string();
    if record_path.exists() {
        let read = std::fs::read(&record_path).ok();
        let record = read.and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
        let Some(record) = record else {
            return Err(NotKept::Another(
                "upload id has an unreadable existing record",
            ));
        };
        let same = said(&record, "upload_id") == id
            && said(&record, "session_dir") == directory.to_string_lossy()
            && said(&record, "name") == name
            && said(&record, "content_type") == content_type
            && said(&record, "sha256") == sha256
            && record["size"].as_u64() == Some(size);
        if !same {
            return Err(NotKept::Another("upload id reused for different content"));
        }
        let existing = PathBuf::from(said(&record, "path"));
        // A retry of the first upload still answers after its original took the file's place.
        if existing.parent() != Some(directory.as_path())
            || !(same_file(&existing) || is_original(&existing))
        {
            return Err(NotKept::Another(
                "upload id record does not match the stored file",
            ));
        }
        return Ok(existing);
    }
    // A name that begins with what the id gives is this upload's: one that was kept before
    // its record was written is found again by it.
    let prefix = format!("u-{}-", &key[..24]);
    let expected = directory.join(format!("{prefix}{name}"));
    let mut there: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(&directory)? {
        let path = entry?.path();
        let named = path.file_name().and_then(|name| name.to_str());
        if named.is_some_and(|named| named.starts_with(&prefix)) {
            there.push(path);
        }
    }
    match there.as_slice() {
        [] => std::fs::rename(staged, &expected)?,
        [one] if *one == expected && same_file(one) => {}
        _ => return Err(NotKept::Another("upload id reused for different content")),
    }
    // Its fields in the order of their names, as the Python Host writes a record.
    let record = json!({
        "content_type": content_type, "name": name, "path": expected.to_string_lossy(),
        "session_dir": directory.to_string_lossy(), "sha256": sha256, "size": size,
        "upload_id": id,
    });
    written_whole(
        &record_path,
        clarp_kernel::python::canonical(&record).as_bytes(),
    )?;
    Ok(expected)
}

/// `GET /status?session=`: whether the Host is up, and whether an agent is in a turn. What
/// runs the turns is this one process: it is there when this answers.
async fn status(
    State(app): State<App>,
    principal: Option<Extension<crate::edge::Principal>>,
    Query(query): Query<HashMap<String, String>>,
) -> Json<Value> {
    let session = query.get("session").map_or("", |given| given.trim());
    let directory = app.fleet.directory();
    let in_a_turn = |session: &str| {
        let member = directory.by_session(session);
        member.is_some_and(|member| member.agent.view().status.live.is_some())
    };
    let sessions = directory
        .members
        .iter()
        .map(|member| &member.record.session);
    let active = sessions.filter(|session| in_a_turn(session)).count();
    // What an installer stamped this installation with; a Host run from a build has none.
    let build = match app.config.deployed_version.as_str() {
        "" => "development",
        stamped => stamped,
    };
    let now_ms = app.clock.now_ms();
    let caller_device_id = principal.as_ref().and_then(|Extension(p)| p.device_id());
    Json(json!({
        "session": session,
        "busy": in_a_turn(session),
        "runtime": {
            "available": true, "reason": "", "release_id": "embedded", "fenced": false,
            "sealed": false, "draining": false, "drain": { "phase": "idle" },
            "active_turns": active, "observed_at": now_ms,
        },
        "deployed_version": build,
        "release_id": build,
        "lockdown": app.lockdown.summary_for_caller(now_ms, caller_device_id),
    }))
}

/// Static disabled payload retained in agent/turn snapshots for client compatibility.
const DETAIL_LEVEL: i64 = 2;

#[path = "apps_settings.rs"]
mod settings_routes;
pub(crate) use settings_routes::explanations_told;
pub use settings_routes::routes;

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn upload_session_rejects_traversal_hidden_dirs_and_empty() {
        for bad in [
            "",
            "   ",
            ".",
            "..",
            "../etc",
            "a/b",
            r"a\b",
            ".upload-records",
            ".hidden",
            "foo..bar",
            "bad\0null",
        ] {
            assert!(
                validate_upload_session(bad).is_err(),
                "expected invalid session for {bad:?}"
            );
        }
        assert_eq!(validate_upload_session("alpha-1").unwrap(), "alpha-1");
        assert_eq!(validate_upload_session("a.b_c-d").unwrap(), "a.b_c-d");
    }

    #[test]
    fn upload_directory_refuses_escape_and_internal_upload_records_directory() {
        let base = std::env::temp_dir().join(format!("clarp-upload-p1-4-{}", ids::hex(6)));
        let root = base.join("uploads");
        std::fs::create_dir_all(&root).unwrap();

        for bad_dir in [
            root.join(".."),
            root.join("."),
            root.join(".upload-records"),
            base.join("escape"),
        ] {
            let err = upload_directory(&root, &bad_dir);
            assert!(
                matches!(err, Err(NotKept::Invalid(_))),
                "expected Invalid for {bad_dir:?}"
            );
        }

        // Valid session dir succeeds and stays strictly under canonical root.
        let good_dir = root.join(media::upload_directory("alpha-1"));
        let saved = upload_directory(&root, &good_dir).unwrap();
        let canonical_root = std::fs::canonicalize(&root).unwrap();
        assert_eq!(saved.parent(), Some(canonical_root.as_path()));
        let _ = std::fs::remove_dir_all(&base);
    }
}
