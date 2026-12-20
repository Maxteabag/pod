//! Multipart fields may follow the file. Stage outside all sessions until
//! the whole form has been validated, then use the same publication path.
use super::*;
use axum::extract::{FromRequest, Multipart};

pub(super) async fn upload(
    app: App,
    access: Access,
    mut start: Start,
    request: Request,
) -> Result<Json<Value>, ApiError> {
    let invalid = || bad("invalid upload form");
    let mut form = Multipart::from_request(request, &app)
        .await
        .map_err(|_| invalid())?;
    let root = app.config.data_dir.join("uploads");
    let base = root.clone();
    let (tmp, mut file) = tokio::task::spawn_blocking(move || {
        fs::create_dir_all(&base).map_err(disk)?;
        if !base.symlink_metadata().map_err(disk)?.is_dir() {
            return Err(invalid());
        }
        let path = base.join(format!(".upload.{}", ids::hex(12)));
        let file = File::create_new(&path).map_err(disk)?;
        Ok((Temporary(path), tokio::fs::File::from_std(file)))
    })
    .await
    .map_err(disk)??;
    let mut hash = Sha256::new();
    let mut size = 0u64;
    let mut seen = false;
    while let Some(mut part) = form.next_field().await.map_err(|_| invalid())? {
        let name = part.name().unwrap_or_default().to_owned();
        if name == "file" || part.file_name().is_some() {
            if seen {
                return Err(invalid());
            }
            seen = true;
            if let Some(name) = part.file_name() {
                start.filename = name.to_owned();
            }
            start.content_type = part.content_type().map(str::to_owned);
            while let Some(chunk) = part.chunk().await.map_err(|_| invalid())? {
                file.write_all(&chunk).await.map_err(disk)?;
                hash.update(&chunk);
                size += chunk.len() as u64;
            }
        } else {
            let mut bytes = Vec::new();
            while let Some(chunk) = part.chunk().await.map_err(|_| invalid())? {
                if bytes.len() + chunk.len() > 4096 {
                    return Err(invalid());
                }
                bytes.extend_from_slice(&chunk);
            }
            let value = String::from_utf8(bytes).map_err(|_| invalid())?;
            match name.as_str() {
                "session" => start.session = Some(value),
                "source" => start.source = Some(value),
                "idempotency_key" => start.idempotency_key = Some(value),
                "upload_id" => start.upload_id = Some(value),
                "filename" => start.filename = value,
                _ => {}
            }
        }
    }
    start.total_size = Some(size);
    let info = start.validate(&app, &access)?;
    file.flush().await.map_err(disk)?;
    file.sync_all().await.map_err(disk)?;
    drop(file);
    tokio::task::spawn_blocking(move || {
        publish(&app, &root, &info, &tmp.0, size, &hex(&hash.finalize()))
    })
    .await
    .map_err(disk)?
}
