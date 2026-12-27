//! Files made only to be opened or attached: pictures of the screen, pasted
//! images, videos handed to another player. Nothing asks for them again once
//! they are old, so they are removed at start-up. Copies of artifacts opened
//! in another app stay: they may have been edited there.

use std::path::Path;
use std::time::{Duration, SystemTime};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// Kept long: a message or a draft may name the file by its path.
const ATTACHED: Duration = Duration::from_secs(30 * DAY.as_secs());
/// Written again from the Host when it is next opened.
const OPENED: Duration = Duration::from_secs(7 * DAY.as_secs());

const FOLDERS: &[(&str, Duration)] = &[
    ("quick-summon-captures", ATTACHED),
    ("clipboard-images", ATTACHED),
    ("video", OPENED),
    ("stories", OPENED),
];

/// Removes what is too old from the app's cache folder. `own_media` is the
/// folder of chat pictures this run writes to; those of earlier runs go.
pub fn sweep(cache: &Path, own_media: &str, now: SystemTime) {
    for (name, age) in FOLDERS {
        remove_old(&cache.join(name), *age, now, 3);
    }
    let Ok(entries) = std::fs::read_dir(cache) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let earlier = name.to_str().is_some_and(|name| {
            name != own_media
                && name.strip_prefix("media-").is_some_and(|pid| !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()))
        });
        if earlier && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            remove_old(&entry.path(), OPENED, now, 0);
            // Only when nothing newer is left in it.
            let _ = std::fs::remove_dir(entry.path());
        }
    }
}

/// Removes the regular files in `folder` last written longer than `age` ago,
/// down to `depth` folders below it, and the folders that leaves empty. A
/// link is never followed and never removed.
fn remove_old(folder: &Path, age: Duration, now: SystemTime, depth: u8) {
    if !std::fs::symlink_metadata(folder).is_ok_and(|m| m.is_dir()) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(folder) else { return };
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        let old = meta.modified().is_ok_and(|at| now.duration_since(at).is_ok_and(|since| since > age));
        if meta.is_dir() && depth > 0 {
            remove_old(&entry.path(), age, now, depth - 1);
            if old {
                // Fails, and should, while anything is left in it.
                let _ = std::fs::remove_dir(entry.path());
            }
        } else if meta.is_file() && old
            && let Err(error) = std::fs::remove_file(entry.path())
        {
            eprintln!("clarp: could not remove the old file {}: {error}", entry.path().display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_old_files_the_app_made_to_be_opened_are_removed() {
        let cache = std::env::temp_dir().join(format!("clarp-sweep-{}", uuid::Uuid::new_v4()));
        let file = |path: &str| {
            let path = cache.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "x").unwrap();
            path
        };
        let shot = file("quick-summon-captures/window-1.png");
        let video = file("video/video-1.mp4");
        let story = file("stories/a1/clip.mp4");
        let artifact = file("artifacts/key/report.pdf");
        let earlier = file("media-41/picture.png");
        let own = file("media-42/picture.png");
        let portrait = file("portraits/sources/p.png");
        let named = file("media-library/keep.png");
        let now = SystemTime::now();

        sweep(&cache, "media-42", now + DAY);
        for path in [&shot, &video, &story, &earlier] {
            assert!(path.exists(), "a day old: {}", path.display());
        }
        sweep(&cache, "media-42", now + 8 * DAY);
        assert!(shot.exists(), "a message may still name it");
        for path in [&video, &story, &earlier] {
            assert!(!path.exists(), "{}", path.display());
        }
        assert!(!cache.join("media-41").exists());
        sweep(&cache, "media-42", now + 31 * DAY);
        assert!(!shot.exists());
        for path in [&own, &portrait, &named, &artifact] {
            assert!(path.exists(), "not one of these: {}", path.display());
        }
        std::fs::remove_dir_all(cache).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_folder_is_not_followed() {
        let root = std::env::temp_dir().join(format!("clarp-sweep-{}", uuid::Uuid::new_v4()));
        let outside = root.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("mine.mp4"), "x").unwrap();
        let cache = root.join("cache");
        std::fs::create_dir_all(cache.join("video")).unwrap();
        std::os::unix::fs::symlink(&outside, cache.join("video/link")).unwrap();
        std::os::unix::fs::symlink(&outside, cache.join("stories")).unwrap();
        sweep(&cache, "media-1", SystemTime::now() + 90 * DAY);
        assert!(outside.join("mine.mp4").exists());
        std::fs::remove_dir_all(root).unwrap();
    }
}
