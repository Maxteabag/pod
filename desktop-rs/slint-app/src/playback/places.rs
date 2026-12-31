//! Where the person is in a recording, kept on this computer: for the page
//! that an audiobook has, and for what an organization shares. No computer of
//! theirs keeps that place, because it would have to be told what they hear.

use std::io::Write as _;
use std::path::PathBuf;

use clarp_core::chat_key::names_shared;
use clarp_core::playback_progress::Place;
use clarp_engine::Engine;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Resume {
    pub chapter_index: usize,
    pub position: f64,
    /// When it was saved here; zero in a file from before that was kept.
    #[serde(default)]
    pub saved_at_ms: i64,
    /// In the recording's own file, and in none of its chapters'.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub own_file: bool,
}

impl Resume {
    fn path(scope: &str) -> Option<PathBuf> {
        let folder = clarp_core::dirs::data_home()?.join("MaxTeaBag").join("ClarpRust").join("audiobook-positions");
        Some(folder.join(format!("{scope}.json")))
    }

    pub fn load(scope: &str) -> Option<Self> {
        serde_json::from_slice(&std::fs::read(Self::path(scope)?).ok()?).ok()
    }

    pub fn save(&self, scope: &str) -> std::io::Result<()> {
        let Some(path) = Self::path(scope) else { return Ok(()) };
        let Some(folder) = path.parent() else { return Ok(()) };
        std::fs::create_dir_all(folder)?;
        let mut file = tempfile::NamedTempFile::new_in(folder)?;
        serde_json::to_writer(file.as_file_mut(), self)?;
        file.as_file_mut().flush()?;
        file.persist(path)?;
        Ok(())
    }

    /// Nothing says any more that the person ever heard it.
    pub fn forget(scope: &str) {
        if let Some(path) = Self::path(scope) {
            let _ = std::fs::remove_file(path);
        }
    }

    pub fn place(&self) -> Place {
        let chapter = (!self.own_file).then(|| self.chapter_index.try_into().ok()).flatten();
        Place { position: self.position, duration: None, chapter, finished: false }
    }
}

/// Names the place in `id` when it is kept here. None for a recording of the
/// person's own computers, which keep it themselves.
pub(super) fn scope(engine: &Engine, id: &str) -> Option<String> {
    names_shared(id).then(|| crate::artifact_panel::kept_scope(engine, id)).flatten()
}

/// The person is at `place` now. At the end there is none to go back to.
pub(super) fn keep(scope: &str, place: &Place) {
    if place.finished {
        return Resume::forget(scope);
    }
    let resume = Resume {
        chapter_index: place.chapter.map_or(0, |index| index as usize),
        position: place.position,
        saved_at_ms: super::now_ms(),
        own_file: place.chapter.is_none(),
    };
    if let Err(error) = resume.save(scope) {
        eprintln!("clarp-slint: could not save the place in a recording: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_is_kept_and_let_go() {
        let scope = format!("place-test-{}", std::process::id());
        let place = Place { position: 12.5, duration: Some(90.0), chapter: Some(2), finished: false };
        keep(&scope, &place);
        let kept = Resume::load(&scope).unwrap();
        assert_eq!((kept.chapter_index, kept.position), (2, 12.5));
        assert!(kept.saved_at_ms > 0);
        assert_eq!(kept.place(), Place { duration: None, ..place });
        // Nor does one in the whole recording become one in its first chapter.
        keep(&scope, &Place { chapter: None, ..place });
        assert_eq!(Resume::load(&scope).unwrap().place(), Place { duration: None, chapter: None, ..place });
        keep(&scope, &Place { finished: true, ..place });
        assert!(Resume::load(&scope).is_none(), "the next time it starts at the beginning");
        keep(&scope, &place);
        Resume::forget(&scope);
        assert!(Resume::load(&scope).is_none());
    }
}
