//! `PUT /uploads/{id}/original`: the full-resolution original of an image whose smaller working
//! copy was uploaded first takes that copy's place, under the same path, id and URLs.
//!
//! The original is staged beside the copy and renamed over it, so a reader that has the copy open
//! reads it to its end, and whoever opens the path afterwards reads the original.
use super::*;
use axum::http::header;
use rusqlite::TransactionBehavior;
use std::os::unix::fs::FileExt;

/// `GET /upload-image/{session}/{name}` serves no larger image, so an upgrade past it would take
/// a picture away from the transcript.
const ORIGINAL_MAX: u64 = 50 * 1024 * 1024;
/// How much of a file is read to find its kind and size. A camera puts its color profile and
/// embedded preview before the frame header.
const HEADER: u64 = 1024 * 1024;

fn unsupported(why: &str) -> ApiError {
    ApiError::new(StatusCode::UNSUPPORTED_MEDIA_TYPE, why)
}

/// The kind of a raster image by its own bytes. Neither its name nor a declared type is proof.
fn raster(file: &File) -> std::io::Result<Option<String>> {
    let length = file.metadata()?.len().min(HEADER);
    let mut head = vec![0; length as usize];
    file.read_exact_at(&mut head, 0)?;
    let mime = media::detect_mime(&head, "", "");
    let (width, height) = media::image_size(&head, &mime);
    let drawable = width.is_some_and(|w| w > 0) && height.is_some_and(|h| h > 0);
    Ok(drawable.then_some(mime))
}

/// What a client says of the bytes it sends, checked before any of them are read.
struct Declared {
    length: u64,
    sha256: Option<String>,
    mime: Option<String>,
}

fn declared(headers: &HeaderMap, query: &HashMap<String, String>) -> Result<Declared, ApiError> {
    let length = header_text(headers, "content-length")
        .parse::<u64>()
        .ok()
        .filter(|&n| n > 0)
        .ok_or_else(|| bad("bad size"))?;
    if length > ORIGINAL_MAX {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "original too large",
        ));
    }
    let given = |text: String| Some(text.trim().to_ascii_lowercase()).filter(|t| !t.is_empty());
    let sha256 = given(header_text(headers, "x-upload-sha256"))
        .or_else(|| query.get("sha256").cloned().and_then(given));
    if sha256
        .as_ref()
        .is_some_and(|s| s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(bad("invalid sha256"));
    }
    let content_type = header_text(headers, header::CONTENT_TYPE.as_str());
    let mime = given(content_type.split(';').next().unwrap_or_default().into())
        .filter(|m| m != "application/octet-stream")
        .map(|m| {
            if m == "image/jpg" {
                "image/jpeg".into()
            } else {
                m
            }
        });
    Ok(Declared {
        length,
        sha256,
        mime,
    })
}

pub(crate) async fn upgrade(
    State(app): State<App>,
    access: Access,
    Param(id): Param<String>,
    Query(query): Query<HashMap<String, String>>,
    request: Request,
) -> Result<Json<Value>, ApiError> {
    let told = declared(request.headers(), &query)?;
    // Refuse what can never be upgraded before a large body is taken in.
    let (state, wanted) = (app.clone(), id.clone());
    let (access, session, stored) = tokio::task::spawn_blocking(move || {
        let (record, opened) = find(&state, &access, &wanted, false)?;
        let stored = raster(&opened.file)
            .map_err(disk)?
            .ok_or_else(|| unsupported("only an image can be upgraded"))?;
        Ok::<_, ApiError>((access, record.session, stored))
    })
    .await
    .map_err(disk)??;
    if told.mime.as_ref().is_some_and(|mime| *mime != stored) {
        return Err(unsupported(
            "the original must be the same kind of image as the stored upload",
        ));
    }
    let (staged, sha256) = uploads::receive(&app, &session, told.length, request).await?;
    if told.sha256.is_some_and(|expected| expected != sha256) {
        return Err(uploads::conflict("upload checksum mismatch"));
    }
    tokio::task::spawn_blocking(move || {
        let original = File::open(&staged.0).map_err(disk)?;
        if raster(&original).map_err(disk)? != Some(stored) {
            return Err(unsupported(
                "the original must be the same kind of image as the stored upload",
            ));
        }
        replace(&app, &access, &id, &staged.0, told.length, &sha256)
    })
    .await
    .map_err(disk)?
}

fn replace(
    app: &App,
    access: &Access,
    id: &str,
    staged: &Path,
    size: u64,
    sha256: &str,
) -> Result<Json<Value>, ApiError> {
    // The lock publication and deletion take. What was found before it may be gone by now.
    let lock = find(app, access, id, false)?.1.directory;
    lock.lock().map_err(disk)?;
    let (mut record, opened) = find(app, access, id, false)?;
    if record.upgraded_to_original {
        if record.sha256 != sha256 {
            return Err(uploads::conflict("upload already has another original"));
        }
        if opened.file.metadata().map_err(disk)?.len() == size {
            return Ok(record.receipt(&record.session));
        }
    }
    let mut db = database(&app.config.data_dir.join("uploads"))?;
    // The rename is the last thing that can fail before the commit. If the Host dies between the
    // two, the record still says it was not upgraded, and the client's retry completes it.
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(disk)?;
    tx.execute(
        "UPDATE uploads SET size_bytes=?,sha256=?,upgraded_to_original=1 WHERE id=?",
        params![size, sha256, id],
    )
    .map_err(disk)?;
    fs::rename(staged, beneath(&opened.directory, &record.stored_name)).map_err(disk)?;
    opened.directory.sync_all().map_err(disk)?;
    tx.commit().map_err(disk)?;
    record.size_bytes = size;
    record.sha256 = sha256.to_owned();
    record.upgraded_to_original = true;
    Ok(record.receipt(&record.session))
}

/// Whether the file at this path is the original that took the place of what was uploaded there.
pub(super) fn is_original(db: &Connection, path: &Path) -> bool {
    db.query_row(
        "SELECT sha256 FROM uploads WHERE path=? AND upgraded_to_original=1",
        [path.to_string_lossy()],
        |r| r.get::<_, String>(0),
    )
    .is_ok_and(|kept| uploads::digest(path).is_ok_and(|(_, now)| now == kept))
}
