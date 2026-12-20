//! Only offer fresh workspace outputs or media published by this agent in this turn.
//! A model selects an existing snapshot by name. Its answer is never opened as a path.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Component, Path};
use std::time::UNIX_EPOCH;

use axum::body::Bytes;
use clarp_kernel::media::{self, Asset};
use clarp_kernel::turn::Settled;
use clarp_stories::{
    MAX_STORY_VIDEO_DURATION_MS, MediaKind, StoredAssetMeta, declared_mime_for_path,
    media_kind_for_mime,
};
use rustix::fs::{Mode, OFlags, open, openat};

use super::tool::asset_meta;
use crate::edge::App;
use crate::fleet::Member;

pub(super) type Candidates = BTreeMap<String, Visual>;

pub(super) enum Visual {
    Local(Bytes, &'static str, MediaKind, Option<i64>),
    Published(StoredAssetMeta),
}

async fn available(app: &App, id: &str) -> bool {
    let key = id.to_owned();
    app.gallery
        .ask(move |store| store.stream_target(&key))
        .await
        .is_ok()
}

impl Visual {
    pub(super) async fn store(
        self,
        app: &App,
        member: &Member,
        path: &str,
        caption: &str,
    ) -> Option<StoredAssetMeta> {
        match self {
            Self::Published(asset) => available(app, &asset.asset_id).await.then_some(asset),
            Self::Local(bytes, mime, kind, duration) => {
                let name = Path::new(path).file_name()?.to_str()?;
                let stored = crate::media::store_bytes(
                    app,
                    member,
                    bytes,
                    name,
                    mime,
                    caption,
                    "storyteller",
                )
                .await
                .ok()?;
                Some(asset_meta(stored.asset, kind, duration))
            }
        }
    }
}

fn short(ms: i64) -> bool {
    (1..=MAX_STORY_VIDEO_DURATION_MS).contains(&ms)
}

async fn published(app: &App, asset: Asset) -> Option<Visual> {
    let kind = media_kind_for_mime(&asset.mime_type)?;
    if !available(app, &asset.asset_id).await {
        return None;
    }
    let duration = if kind == MediaKind::Video {
        Some(
            crate::media::probe_duration_ms(app, &asset)
                .await
                .filter(|ms| short(*ms))?,
        )
    } else {
        None
    };
    Some(Visual::Published(asset_meta(asset, kind, duration)))
}

fn snapshot(root: &Path, raw: &str, start: i64, end: i64, budget: usize) -> Option<Visual> {
    let path = Path::new(raw);
    let mime = declared_mime_for_path(path);
    let kind = media_kind_for_mime(mime)?;
    if !root.is_absolute() || root.parent().is_none() {
        return None;
    }
    let relative = if path.is_absolute() {
        path.strip_prefix(root).ok()?
    } else {
        path
    };
    // Walk by descriptor so neither a symlink swap nor a pipe can redirect or stall the read.
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let mut fd = open(root, flags | OFlags::DIRECTORY, Mode::empty()).ok()?;
    for part in relative.components() {
        let Component::Normal(name) = part else {
            if part == Component::CurDir {
                continue;
            }
            return None;
        };
        if name.as_encoded_bytes().starts_with(b".") {
            return None;
        }
        fd = openat(&fd, name, flags, Mode::empty()).ok()?;
    }
    let file = std::fs::File::from(fd);
    let meta = file.metadata().ok()?;
    let modified = i64::try_from(
        meta.modified()
            .ok()?
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_millis(),
    )
    .ok()?;
    if !meta.is_file() || !(start..=end).contains(&modified) || meta.len() > budget as u64 {
        return None;
    }
    let mut data = Vec::new();
    file.take(meta.len() + 1).read_to_end(&mut data).ok()?;
    if data.len() as u64 != meta.len() {
        return None;
    }
    let duration = if kind == MediaKind::Video {
        if data.get(4..8)? != b"ftyp" {
            return None;
        }
        Some(crate::media::probe_mp4_bytes_duration_ms(&data).filter(|ms| short(*ms))?)
    } else {
        // The regular upload API may accept the declared MIME on trust.
        if media::detect_mime(&data, "", "") != mime {
            return None;
        }
        let (w, h) = media::image_size(&data, mime);
        if w? == 0 || h? == 0 {
            return None;
        }
        None
    };
    Some(Visual::Local(data.into(), mime, kind, duration))
}

pub(super) async fn collect(
    app: &App,
    member: &Member,
    turn: &Settled,
    sources: Vec<String>,
) -> Candidates {
    let start = turn.accepted_at_ms;
    let end = turn.ended_at_ms;
    let root = member.record.cwd.clone();
    let mut candidates = tokio::task::spawn_blocking(move || {
        let mut found = Candidates::new();
        let mut budget = media::MAX_BYTES;
        for raw in sources
            .iter()
            .flat_map(|s| s.split(|c: char| c.is_whitespace() || "()[]{}<>\"'`,=".contains(c)))
        {
            let raw = raw.trim_end_matches(['.', ':', ';']);
            if raw.is_empty() || raw.len() > 512 || found.contains_key(raw) {
                continue;
            }
            if let Some(visual) = snapshot(Path::new(&root), raw, start, end, budget) {
                if let Visual::Local(bytes, ..) = &visual {
                    budget -= bytes.len();
                }
                found.insert(raw.to_owned(), visual);
                if found.len() == 8 {
                    break;
                }
            }
        }
        found
    })
    .await
    .unwrap_or_default();
    let view = member.agent.view();
    for item in view.books.artifacts.artifacts() {
        if candidates.len() >= 8 {
            break;
        }
        if item.deleted_at.is_some()
            || !(start..=end).contains(&item.created_at)
            || item.kind == "story"
        {
            continue;
        }
        if let Some(url) = item.payload.get("url").and_then(|v| v.as_str())
            && let Some(id) = url.strip_prefix("/media/")
            && let Some(asset) = view.books.media.own(id)
            && (start..=end).contains(&asset.created_at)
            && let Some(candidate) = published(app, asset.clone()).await
        {
            candidates.insert(url.to_owned(), candidate);
        }
    }
    candidates
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn storyteller_rejects_stale_symlink_traversal_spoof_and_oversize() {
        let path = std::env::temp_dir().join(format!("storyteller-{}", crate::ids::hex(6)));
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("good.gif"), b"GIF89a\x01\x00\x01\x00").unwrap();
        std::fs::write(path.join("fake.gif"), b"private material").unwrap();
        std::os::unix::fs::symlink("good.gif", path.join("link.gif")).unwrap();
        for raw in [
            "fake.gif",
            "link.gif",
            "../good.gif",
            ".hidden.gif",
            "missing.gif",
        ] {
            assert!(snapshot(&path, raw, 0, i64::MAX, 1024).is_none());
        }
        assert!(snapshot(&path, "good.gif", 0, i64::MAX, 1024).is_some());
        assert!(snapshot(&path, "good.gif", 0, i64::MAX, 9).is_none());
        assert!(snapshot(&path, "good.gif", 0, 1, 1024).is_none());
        assert!(!short(90_001) && !short(0) && short(90_000));
        std::fs::remove_dir_all(path).unwrap();
    }
}
