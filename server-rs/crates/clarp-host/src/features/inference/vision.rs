//! Both transports receive verified pixels, never transcript paths. Decode
//! from the checked descriptor and encode pixels only, without upload metadata.
use std::fs::{self, OpenOptions};
use std::io::{Cursor, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use base64::{Engine, engine::general_purpose::STANDARD};
use image::{ImageFormat, ImageReader, Limits};
use serde_json::{Value, json};

const MAX_IMAGES: usize = 4;

pub(super) async fn content(input: &Value, root: &Path, session: &str, paths: &[PathBuf]) -> Value {
    let text = input.to_string();
    if paths.is_empty() {
        return Value::String(text);
    }
    let (root, session, paths) = (root.to_owned(), session.to_owned(), paths.to_vec());
    let urls = tokio::task::spawn_blocking(move || {
        paths
            .iter()
            .filter_map(|path| pixels(&root, &session, path))
            .take(MAX_IMAGES)
            .map(|png| {
                let mut url = String::from("data:image/png;base64,");
                STANDARD.encode_string(png, &mut url);
                url
            })
            .collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default();
    if urls.is_empty() {
        return Value::String(text);
    }
    let mut parts = vec![json!({"type":"text","text":text})];
    for url in urls {
        let mut part = json!({"type":"image_url","image_url":{}});
        part["image_url"]["url"] = Value::String(url);
        parts.push(part);
    }
    Value::Array(parts)
}

pub(super) struct Snapshot {
    pub(super) path: PathBuf,
}

impl Drop for Snapshot {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

pub(super) fn prepare(root: &Path, session: &str, paths: Vec<PathBuf>) -> Vec<Snapshot> {
    paths
        .iter()
        .filter_map(|path| snapshot(root, session, path))
        .take(MAX_IMAGES)
        .collect()
}

fn pixels(root: &Path, session: &str, path: &Path) -> Option<Vec<u8>> {
    const MAX_BYTES: u64 = 20 << 20;
    let file = crate::apps::open_chat_upload(root, session, path)?;
    if file.metadata().ok()?.len() > MAX_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_BYTES {
        return None;
    }
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(128 << 20);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    let mut png = Cursor::new(Vec::new());
    image.write_to(&mut png, ImageFormat::Png).ok()?;
    (png.position() <= MAX_BYTES).then(|| png.into_inner())
}

fn snapshot(root: &Path, session: &str, path: &Path) -> Option<Snapshot> {
    let png = pixels(root, session, path)?;
    let path = std::env::temp_dir().join(format!("pod-capture-{}.png", crate::ids::hex(16)));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .ok()?;
    let snapshot = Snapshot { path };
    file.write_all(&png).ok()?;
    Some(snapshot)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(super) mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    pub(in crate::features::inference) fn fixture_images(root: &Path) -> Vec<PathBuf> {
        let dir = root.join("oak");
        fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        ["first", "second", "third", "fourth", "fifth"]
            .map(|name| {
                let path = dir.join(format!("u-0123456789abcdef01234567-{name}.png"));
                image::RgbImage::new(3, 2).save(&path).unwrap();
                path
            })
            .to_vec()
    }

    #[tokio::test]
    async fn intentions_http_content_decodes_uploads_and_falls_back_to_plain_text() {
        let root = std::env::temp_dir().join(crate::ids::hex(16));
        let mut paths = fixture_images(&root);
        let other = paths[0].with_extension("data");
        fs::rename(&paths[0], &other).unwrap();
        paths[0] = other;
        let input = json!({"messages":[{"role":"user","text":"What is this?"}]});
        let plain = Value::String(input.to_string());
        assert_eq!(content(&input, &root, "oak", &[]).await, plain);
        assert_eq!(content(&input, &root, "other", &paths).await, plain);
        let parts = content(&input, &root, "oak", &paths).await;
        assert_eq!(parts.as_array().unwrap().len(), MAX_IMAGES + 1);
        assert_eq!(parts[0]["text"], plain);
        let url = parts[1]["image_url"]["url"].as_str().unwrap();
        let bytes = STANDARD
            .decode(url.strip_prefix("data:image/png;base64,").unwrap())
            .unwrap();
        assert_eq!(image::load_from_memory(&bytes).unwrap().width(), 3);
        fs::write(&paths[1], "invalid").unwrap();
        assert_eq!(content(&input, &root, "oak", &paths[1..2]).await, plain);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn intentions_vision_uses_only_current_session_rasters_and_drops_private_copies() {
        let root = std::env::temp_dir().join(crate::ids::hex(16));
        let paths = fixture_images(&root);
        let path = &paths[0];
        let dir = path.parent().unwrap();
        let name = path.file_name().unwrap();
        assert!(snapshot(&root, "other", path).is_none());
        assert!(snapshot(&root, "oak", &dir.join("../oak").join(name)).is_none());
        let link = dir.join("12345678-link.png");
        symlink(path, &link).unwrap();
        assert!(snapshot(&root, "oak", &link).is_none());
        fs::remove_file(link).unwrap();
        fs::hard_link(path, dir.join("copy")).unwrap();
        assert!(snapshot(&root, "oak", path).is_none());
        fs::remove_file(dir.join("copy")).unwrap();
        let snapshots = prepare(&root, "oak", paths.clone());
        assert_eq!(snapshots.len(), MAX_IMAGES);
        let copy = snapshots[0].path.clone();
        assert_ne!(&copy, path);
        assert_eq!(
            fs::metadata(&copy).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::write(path, b"not a picture").unwrap();
        assert!(snapshot(&root, "oak", path).is_none());
        assert_eq!(image::image_dimensions(&copy).unwrap(), (3, 2));
        drop(snapshots);
        assert!(!copy.exists());
        fs::remove_dir_all(root).unwrap();
    }
}
