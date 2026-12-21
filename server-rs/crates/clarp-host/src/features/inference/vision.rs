//! Personal Codex receives private snapshots, never transcript paths. Decode
//! from the checked descriptor and encode pixels only, without upload metadata.
use std::fs::{self, OpenOptions};
use std::io::{BufWriter, Cursor, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use image::{ImageFormat, ImageReader, Limits};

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
        .take(2)
        .filter_map(|path| snapshot(root, session, path))
        .collect()
}

fn snapshot(root: &Path, session: &str, path: &Path) -> Option<Snapshot> {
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
    let path = std::env::temp_dir().join(format!("pod-capture-{}.png", crate::ids::hex(16)));
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .ok()?;
    let snapshot = Snapshot { path };
    let mut writer = BufWriter::new(file);
    image.write_to(&mut writer, ImageFormat::Png).ok()?;
    writer.flush().ok()?;
    (writer.get_ref().metadata().ok()?.len() <= MAX_BYTES).then_some(snapshot)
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
        ["first", "second", "third"]
            .map(|name| {
                let path = dir.join(format!("u-0123456789abcdef01234567-{name}.png"));
                image::RgbImage::new(3, 2).save(&path).unwrap();
                path
            })
            .to_vec()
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
        assert_eq!(snapshots.len(), 2);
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
