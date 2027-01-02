//! Both transports publish through the same upload record and atomic rename.
use super::*;
use axum::http::HeaderMap;
use upload_library::{Access, publish, replay};
#[path = "upload_form.rs"]
mod form;
use axum::extract::Path as Token;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{self, Read, SeekFrom};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

const MAX_CHUNK: u64 = 32 * 1024 * 1024;

#[derive(Deserialize)]
pub(super) struct Start {
    filename: String,
    session: Option<String>,
    upload_id: Option<String>,
    source: Option<String>,
    idempotency_key: Option<String>,
    total_size: Option<u64>,
    content_type: Option<String>,
}

#[derive(Deserialize, Serialize)]
pub(super) struct Upload {
    pub(super) session: String,
    pub(super) name: String,
    pub(super) content_type: String,
    pub(super) id: Option<String>,
    pub(super) source: Option<String>,
    pub(super) idempotency_key: Option<String>,
    total_size: Option<u64>,
    received: u64,
}

fn field(headers: &HeaderMap, name: &str) -> Option<String> {
    let value = header_text(headers, name);
    (!value.trim().is_empty()).then_some(value)
}

impl Start {
    fn validate(self, app: &App, access: &Access) -> Result<Upload, ApiError> {
        if self.total_size == Some(0) {
            return Err(bad("bad size"));
        }
        let session = match self.session.or_else(|| access.0.clone()) {
            Some(raw) => validate_upload_session(&raw).map_err(bad)?,
            None => {
                let directory = app.fleet.directory();
                directory
                    .focus
                    .as_deref()
                    .and_then(|focus| {
                        directory
                            .members
                            .iter()
                            .map(|member| &member.record)
                            .find(|record| record.agent_id == focus)
                    })
                    .map_or_else(String::new, |record| record.session.clone())
            }
        };
        access.check(&session)?;
        let clean = |s: Option<String>| s.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty());
        let idempotency_key = clean(self.idempotency_key);
        let source = clean(self.source);
        if idempotency_key.as_ref().is_some_and(|v| v.len() > 1024)
            || source.as_ref().is_some_and(|v| v.len() > 256)
        {
            return Err(bad("upload metadata too long"));
        }
        let content_type = self.content_type.unwrap_or_default().trim().to_owned();
        let name = media::upload_name(&self.filename, &content_type);
        let id = self
            .upload_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| {
                media::upload_id(s)
                    .map(str::to_owned)
                    .ok_or_else(|| bad("invalid upload id"))
            })
            .transpose()?;
        Ok(Upload {
            session,
            name,
            content_type,
            id,
            source,
            idempotency_key,
            total_size: self.total_size,
            received: 0,
        })
    }
}

pub(super) fn disk(error: impl std::fmt::Display) -> ApiError {
    ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
}

pub(super) fn conflict(message: &str) -> ApiError {
    ApiError::new(StatusCode::CONFLICT, message)
}

fn incomplete() -> ApiError {
    ApiError::new(StatusCode::REQUEST_TIMEOUT, "incomplete upload")
}

impl From<NotKept> for ApiError {
    fn from(error: NotKept) -> Self {
        match error {
            NotKept::Invalid(why) => bad(why),
            NotKept::Another(why) => conflict(why),
            NotKept::Disk(error) => disk(error),
        }
    }
}

pub(super) fn digest(path: &Path) -> io::Result<(u64, String)> {
    digest_file(staging_file(path, false)?)
}

pub(super) fn digest_file(mut file: File) -> io::Result<(u64, String)> {
    let mut hash = Sha256::new();
    let mut buffer = [0; 65536];
    let mut size = 0;
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            return Ok((size, hex(&hash.finalize())));
        }
        hash.update(&buffer[..n]);
        size += n as u64;
    }
}

/// A staged file, removed when it was not moved into its place.
pub(super) struct Temporary(pub(super) PathBuf);
impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

pub(super) async fn upload(
    State(app): State<App>,
    access: Access,
    Query(query): Query<HashMap<String, String>>,
    request: Request,
) -> Result<Json<Value>, ApiError> {
    let headers = request.headers();
    let length = header_text(headers, "content-length")
        .parse::<u64>()
        .map_err(|_| bad("bad size"))?;
    let start = Start {
        session: headers
            .get("x-session")
            .map(|raw| {
                raw.to_str()
                    .map(str::to_owned)
                    .map_err(|_| bad("invalid session"))
            })
            .transpose()?,
        filename: media::unquoted(&header_text(headers, "x-file-name")),
        content_type: Some(header_text(headers, "content-type")),
        upload_id: Some(header_text(headers, "x-upload-id")),
        total_size: Some(length),
        source: field(headers, "x-upload-source").or_else(|| query.get("source").cloned()),
        idempotency_key: field(headers, "x-idempotency-key")
            .or_else(|| query.get("idempotency_key").cloned()),
    };
    if start.content_type.as_deref().is_some_and(|s| {
        s.split(';')
            .next()
            .is_some_and(|m| m.trim().eq_ignore_ascii_case("multipart/form-data"))
    }) {
        return form::upload(app, access, start, request).await;
    }
    let info = start.validate(&app, &access)?;
    if info.idempotency_key.is_some() {
        let state = app.clone();
        let (info, previous) = tokio::task::spawn_blocking(move || {
            let previous = replay(&state, &state.config.data_dir.join("uploads"), &info);
            (info, previous)
        })
        .await
        .map_err(disk)?;
        if let Some(receipt) = previous? {
            return Ok(receipt);
        }
        return direct(app, info, length, request).await;
    }
    direct(app, info, length, request).await
}

async fn direct(
    app: App,
    info: Upload,
    length: u64,
    request: Request,
) -> Result<Json<Value>, ApiError> {
    let root = app.config.data_dir.join("uploads");
    let (tmp, hash) = receive(&app, &info.session, length, request).await?;
    tokio::task::spawn_blocking(move || publish(&app, &root, &info, &tmp.0, length, &hash))
        .await
        .map_err(disk)?
}

/// Streams a raw body of a declared length to a synced file in the session's directory, and
/// answers its SHA-256.
pub(super) async fn receive(
    app: &App,
    session: &str,
    length: u64,
    request: Request,
) -> Result<(Temporary, String), ApiError> {
    let base = app.config.data_dir.join("uploads");
    let target = base.join(media::upload_directory(session));
    let (tmp, mut file) = tokio::task::spawn_blocking(move || {
        let directory = upload_directory(&base, &target)?;
        let path = directory.join(format!(".upload.{}", ids::hex(6)));
        let file = File::create_new(&path)?;
        Ok::<_, NotKept>((Temporary(path), tokio::fs::File::from_std(file)))
    })
    .await
    .map_err(disk)??;
    let mut hash = Sha256::new();
    let mut remaining = length;
    let mut stream = request.into_body().into_data_stream();
    while let Some(frame) = stream.next().await {
        let bytes = frame.map_err(|_| incomplete())?;
        remaining = remaining
            .checked_sub(bytes.len() as u64)
            .ok_or_else(incomplete)?;
        file.write_all(&bytes).await.map_err(disk)?;
        hash.update(&bytes);
    }
    if remaining != 0 {
        return Err(incomplete());
    }
    file.flush().await.map_err(disk)?;
    file.sync_all().await.map_err(disk)?;
    drop(file);
    Ok((tmp, hex(&hash.finalize())))
}

fn valid_token(token: &str) -> bool {
    token.len() == 32 && token.bytes().all(|b| b.is_ascii_hexdigit())
}

fn stale(dir: &Path) -> bool {
    dir.symlink_metadata()
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age.as_secs() > 86400)
}

pub(crate) fn sweep(root: &Path) {
    if !fs::symlink_metadata(root).is_ok_and(|m| m.is_dir()) {
        return;
    }
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        if !valid_token(&entry.file_name().to_string_lossy())
            || !entry.file_type().is_ok_and(|t| t.is_dir())
        {
            continue;
        }
        let path = entry.path();
        if stale(&path) {
            let file = staging_file(&path.join("data"), false);
            if file.as_ref().is_ok_and(|f| f.try_lock().is_err()) {
                continue;
            }
            if stale(&path) {
                let _ = fs::remove_dir_all(path);
            }
        }
    }
}

fn staging_file(path: &Path, writable: bool) -> io::Result<File> {
    let file = File::options()
        .read(true)
        .write(writable)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    // During a scan, atomically replaced info can already be unlinked.
    // It still identifies the upload, and locked() reads the new checkpoint.
    if !meta.is_file() || meta.nlink() > 1 {
        return Err(io::Error::other("invalid staging file"));
    }
    Ok(file)
}

fn read_info(dir: &Path) -> io::Result<Upload> {
    let file = staging_file(&dir.join("info"), false)?;
    Ok(serde_json::from_reader(io::BufReader::new(file))?)
}

fn save(dir: &Path, info: &Upload) -> io::Result<()> {
    written_whole(&dir.join("info"), &serde_json::to_vec(info)?)?;
    File::open(dir)?.sync_all()
}

fn matches_start(info: &Upload, start: &Upload) -> bool {
    info.id == start.id
        && info.idempotency_key == start.idempotency_key
        && info.session == start.session
        && info.name == start.name
        && info.total_size == start.total_size
}

// Older Hosts could leave several attempts. Prefer the longest committed prefix.
// The scan only selects candidates. Re-read the checkpoint under the PUT lock.
fn resume(root: &Path, start: &Upload) -> Result<Option<(String, u64)>, ApiError> {
    let mut candidates = Vec::new();
    for entry in fs::read_dir(root.join(".upload-chunks")).map_err(disk)? {
        let entry = entry.map_err(disk)?;
        let token = entry.file_name().to_string_lossy().into_owned();
        if valid_token(&token)
            && entry.file_type().is_ok_and(|t| t.is_dir())
            && !stale(&entry.path())
            && let Ok(info) = read_info(&entry.path())
            && matches_start(&info, start)
            && let Ok(data) = entry.path().join("data").symlink_metadata()
            && data.is_file()
        {
            candidates.push((info.received.min(data.len()), token));
        }
    }
    candidates.sort_unstable();
    for (_, token) in candidates.into_iter().rev() {
        let (dir, _lock, info) =
            match locked(root, &token, true, &Access(Some(start.session.clone()))) {
                Ok(upload) => upload,
                // Finish, abort or expiry won the race.
                Err(error) if error.status() == StatusCode::NOT_FOUND => continue,
                Err(error) => return Err(error),
            };
        if matches_start(&info, start) {
            // Refresh the inactivity deadline even if no new chunk follows yet.
            save(&dir, &info).map_err(disk)?;
            return Ok(Some((token, info.received)));
        }
    }
    Ok(None)
}

pub(super) async fn start(
    State(app): State<App>,
    access: Access,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    Json(mut start): Json<Start>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    start.source = start
        .source
        .or_else(|| field(&headers, "x-upload-source"))
        .or_else(|| query.get("source").cloned());
    start.idempotency_key = start
        .idempotency_key
        .or_else(|| field(&headers, "x-idempotency-key"))
        .or_else(|| query.get("idempotency_key").cloned());
    let info = start.validate(&app, &access)?;
    let root = app.config.data_dir.join("uploads");
    tokio::task::spawn_blocking(move || {
        fs::create_dir_all(&root).map_err(disk)?;
        if !root.symlink_metadata().map_err(disk)?.is_dir() {
            return Err(bad("invalid staging directory"));
        }
        if let Some(receipt) = replay(&app, &root, &info)? {
            return Ok((StatusCode::OK, receipt));
        }
        let chunks = root.join(".upload-chunks");
        fs::create_dir_all(&chunks).map_err(disk)?;
        // Serialize lookup and creation across concurrent starts, including
        // overlapping Host processes. Never wait here for a streaming PUT.
        let directory = File::options()
            .read(true)
            .custom_flags(nix::libc::O_DIRECTORY | nix::libc::O_NOFOLLOW)
            .open(&chunks)
            .map_err(|_| bad("invalid staging directory"))?;
        directory.lock().map_err(disk)?;
        let response = |token: String, received: u64, resumed: bool| {
            (
                StatusCode::CREATED,
                Json(json!({"chunk_upload_id":token,"chunk_size_bytes":8388608,
                "received_bytes":received,"resumed":resumed})),
            )
        };
        if (info.id.is_some() || info.idempotency_key.is_some())
            && let Some((token, received)) = resume(&root, &info)?
        {
            return Ok(response(token, received, true));
        }
        let token = ids::hex(16);
        let dir = chunks.join(&token);
        fs::create_dir(&dir).map_err(disk)?;
        if let Err(error) = File::create_new(dir.join("data"))
            .and_then(|_| save(&dir, &info))
            .and_then(|_| directory.sync_all())
        {
            let _ = fs::remove_dir_all(dir);
            return Err(disk(error));
        }
        Ok(response(token, 0, false))
    })
    .await
    .map_err(disk)?
}

// The open data file owns the lock through streaming and publication. Only the
// atomically persisted offset counts, even after cancellation or a Host restart.
fn locked(
    root: &Path,
    token: &str,
    resuming: bool,
    access: &Access,
) -> Result<(PathBuf, File, Upload), ApiError> {
    let missing = || ApiError::new(StatusCode::NOT_FOUND, "unknown upload");
    let chunks = root.join(".upload-chunks");
    let dir = chunks.join(token);
    if !valid_token(token)
        || ![root, &chunks, &dir]
            .iter()
            .all(|path| path.symlink_metadata().is_ok_and(|m| m.is_dir()))
    {
        return Err(missing());
    }
    let file = staging_file(&dir.join("data"), true).map_err(|_| missing())?;
    file.try_lock().map_err(|_| conflict("upload busy"))?;
    let mut info = read_info(&dir).map_err(|_| missing())?;
    access.check(&info.session)?;
    let length = file.metadata().map_err(disk)?.len();
    if length < info.received {
        // Only start may rewind the checkpoint. In particular, finish
        // without a declared total must never publish a shortened file.
        if !resuming {
            return Err(conflict("incomplete upload"));
        }
        info.received = length;
    } else if length > info.received {
        file.set_len(info.received).map_err(disk)?;
        file.sync_data().map_err(disk)?;
    }
    Ok((dir, file, info))
}

pub(super) async fn append(
    State(app): State<App>,
    access: Access,
    Token(id): Token<String>,
    request: Request,
) -> Result<Json<Value>, ApiError> {
    let offset = header_text(request.headers(), "x-chunk-offset")
        .parse::<u64>()
        .map_err(|_| bad("invalid offset"))?;
    let root = app.config.data_dir.join("uploads");
    let token = id.clone();
    let (dir, file, mut info) =
        tokio::task::spawn_blocking(move || locked(&root, &token, false, &access))
            .await
            .map_err(disk)??;
    let mismatch = || {
        let error = "chunk offset mismatch";
        ApiError::custom(
            StatusCode::CONFLICT,
            error,
            json!({
                "error":error,"chunk_upload_id":id,"received_bytes":info.received
            }),
        )
    };
    if offset > info.received {
        return Err(mismatch());
    }
    let retry = offset < info.received;
    let mut file = tokio::fs::File::from_std(file);
    file.seek(SeekFrom::Start(offset)).await.map_err(disk)?;
    let mut stream = request.into_body().into_data_stream();
    let mut end = offset;
    let mut compare = vec![0; 65536];
    while let Some(frame) = stream.next().await {
        let bytes = frame.map_err(|_| incomplete())?;
        end = end
            .checked_add(bytes.len() as u64)
            .ok_or_else(|| bad("bad size"))?;
        if end - offset > MAX_CHUNK {
            return Err(ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "chunk too large",
            ));
        }
        if retry {
            if end > info.received {
                return Err(mismatch());
            }
            for part in bytes.chunks(compare.len()) {
                file.read_exact(&mut compare[..part.len()])
                    .await
                    .map_err(disk)?;
                if &compare[..part.len()] != part {
                    return Err(mismatch());
                }
            }
        } else {
            if info.total_size.is_some_and(|size| end > size) {
                return Err(bad("bad size"));
            }
            file.write_all(&bytes).await.map_err(disk)?;
        }
    }
    if end == offset {
        return Err(bad("bad size"));
    }
    if !retry {
        file.flush().await.map_err(disk)?;
        file.sync_data().await.map_err(disk)?;
        info.received = end;
    }
    let received = info.received;
    tokio::task::spawn_blocking(move || {
        let _lock = file;
        save(&dir, &info)
    })
    .await
    .map_err(disk)?
    .map_err(disk)?;
    Ok(Json(
        json!({"chunk_upload_id":id,"received_bytes":received}),
    ))
}

#[derive(Deserialize)]
pub(super) struct Finish {
    sha256: Option<String>,
}

pub(super) async fn finish(
    State(app): State<App>,
    access: Access,
    Token(id): Token<String>,
    Json(finish): Json<Finish>,
) -> Result<Json<Value>, ApiError> {
    let root = app.config.data_dir.join("uploads");
    tokio::task::spawn_blocking(move || {
        let (dir, _lock, info) = locked(&root, &id, false, &access)?;
        if info.received == 0 || info.total_size.is_some_and(|n| n != info.received) {
            return Err(conflict("incomplete upload"));
        }
        let path = dir.join("data");
        let (size, hash) = digest(&path).map_err(disk)?;
        if size != info.received
            || finish
                .sha256
                .is_some_and(|s| !s.eq_ignore_ascii_case(&hash))
        {
            return Err(conflict("upload checksum mismatch"));
        }
        let response = publish(&app, &root, &info, &path, size, &hash)?;
        let _ = fs::remove_dir_all(dir);
        Ok(response)
    })
    .await
    .map_err(disk)?
}

pub(super) async fn abort(
    State(app): State<App>,
    access: Access,
    Token(id): Token<String>,
) -> Result<Json<Value>, ApiError> {
    let root = app.config.data_dir.join("uploads");
    tokio::task::spawn_blocking(move || {
        let (dir, _lock, _) = locked(&root, &id, false, &access)?;
        fs::remove_dir_all(dir).map_err(disk)?;
        Ok(Json(json!({"ok":true})))
    })
    .await
    .map_err(disk)?
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn upload_sweep_skips_fresh_and_active_files() {
        let root = std::env::temp_dir().join(ids::hex(16));
        let old = root.join(ids::hex(16));
        let new = root.join(ids::hex(16));
        fs::create_dir_all(&old).unwrap();
        fs::create_dir(&new).unwrap();
        let active = File::create_new(old.join("data")).unwrap();
        active.try_lock().unwrap();
        File::open(&old)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(86401))
            .unwrap();
        sweep(&root);
        assert!(old.exists());
        drop(active);
        // A program that another test starts at this moment has a copy of the lock until it runs.
        for _ in 0..500 {
            sweep(&root);
            if !old.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!old.exists());
        assert!(new.exists());
        fs::remove_dir_all(root).unwrap();
    }
}
