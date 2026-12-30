//! Original bytes for the Desktop transcript. Uploads belong to a session,
//! separate from the published media library.
use std::io::Read;
use std::path::Path;

use axum::extract::{Extension, Path as Params, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use clarp_kernel::media;

use crate::apps::validate_upload_session;
use crate::edge::{ApiError, App, Principal};
use crate::files::{beneath, etag, open};
use crate::pairing::Scope;

// Transcript previews are buffered separately from attachment ingestion.
const PREVIEW_MAX: usize = 50 * 1024 * 1024;

pub(crate) async fn get(
    State(app): State<App>,
    _: crate::controls::ActingAgent,
    Extension(principal): Extension<Principal>,
    Params((session, name)): Params<(String, String)>,
) -> Result<Response, ApiError> {
    if app.config.auth_token.is_empty()
        || matches!(
            principal,
            Principal::Device {
                scope: Scope::Limited,
                ..
            }
        )
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "full device access required",
        ));
    }
    let missing = || ApiError::new(StatusCode::NOT_FOUND, "upload image unavailable");
    if app.fleet.directory().by_session(&session).is_none() {
        return Err(missing());
    }
    let root = app.config.data_dir.join("uploads");
    let (mime, etag, bytes) =
        tokio::task::spawn_blocking(move || read_image(&root, &session, &name))
            .await
            .map_err(|_| {
                ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "upload read interrupted")
            })?
            .ok_or_else(missing)?;
    Ok((
        [
            ("content-type", mime.as_str()),
            ("etag", etag.as_str()),
            ("x-content-type-options", "nosniff"),
            ("cache-control", "private, no-store"),
        ],
        bytes,
    )
        .into_response())
}

fn read_image(root: &Path, session: &str, name: &str) -> Option<(String, String, Vec<u8>)> {
    // Reject aliases instead of sanitizing a request into another session.
    validate_upload_session(session).ok()?;
    if media::upload_directory(session) != session {
        return None;
    }
    let (key, leaf) = name.strip_prefix("u-")?.split_once('-')?;
    if key.len() != 24
        || !key.bytes().all(|b| b.is_ascii_hexdigit())
        || leaf.is_empty()
        || leaf.starts_with('.')
        || !leaf
            .chars()
            .all(|c| c.is_alphanumeric() || "._-()".contains(c))
    {
        return None;
    }
    let uploads = open(root, true).ok()?;
    let directory = open(&beneath(&uploads, session), true).ok()?;
    let file = open(&beneath(&directory, name), false).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > PREVIEW_MAX as u64 {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(PREVIEW_MAX as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    // Neither the file extension nor the sender's declared type is proof.
    let mime = media::detect_mime(&bytes, "", "");
    (bytes.len() <= PREVIEW_MAX
        && matches!(
            mime.as_str(),
            "image/png" | "image/jpeg" | "image/gif" | "image/webp"
        ))
    .then(|| (mime, etag(&meta), bytes))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    #[test]
    fn upload_image_reads_only_session_owned_raster_bytes() {
        let root = std::env::temp_dir().join(format!("upload-image-{}", crate::ids::hex(8)));
        let dir = root.join("alpha");
        fs::create_dir_all(&dir).unwrap();
        let name = "u-0123456789abcdef01234567-photo.png";
        let file = dir.join(name);
        let bytes = b"GIF89a...";
        fs::write(&file, bytes).unwrap();
        assert_eq!(
            read_image(&root, "alpha", name).map(|(mime, _, read)| (mime, read)),
            Some(("image/gif".into(), bytes.to_vec()))
        );
        for other in ["beta", "../alpha", ".alpha", "alpha/", "alpha!"] {
            assert!(read_image(&root, other, name).is_none());
        }
        assert!(read_image(&root, "alpha", &format!("../alpha/{name}")).is_none());
        symlink(&dir, root.join("beta")).unwrap();
        assert!(read_image(&root, "beta", name).is_none());
        fs::write(&file, b"<html>").unwrap();
        assert!(read_image(&root, "alpha", name).is_none());
        fs::remove_file(&file).unwrap();
        fs::write(root.join("other"), bytes).unwrap();
        symlink(root.join("other"), &file).unwrap();
        assert!(read_image(&root, "alpha", name).is_none());
        fs::remove_dir_all(root).unwrap();
    }
}
