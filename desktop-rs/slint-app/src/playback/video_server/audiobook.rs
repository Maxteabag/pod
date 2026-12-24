use std::{io::Write as _, path::PathBuf, sync::Arc};

use serde::{Deserialize, Serialize};
use serde_json::json;

use clarp_core::tr;

use super::{CanvasPage, Route, VideoSource};

#[derive(Clone)]
pub(crate) struct Chapter {
    pub title: String,
    pub start_ms: u64,
    pub end_ms: Option<u64>,
    pub duration_ms: Option<u64>,
    pub source: Option<Arc<VideoSource>>,
}

#[derive(Clone)]
pub(crate) struct Audiobook {
    pub artifact_id: String,
    pub title: String,
    pub author: String,
    pub chapters: Vec<Chapter>,
    pub resume: Option<Resume>,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Resume {
    pub chapter_index: usize,
    pub position: f64,
}

impl Resume {
    pub fn valid(&self, count: usize) -> bool {
        self.chapter_index < count && self.position.is_finite() && self.position >= 0.0
    }

    fn path(scope: &str) -> Option<PathBuf> {
        Some(
            clarp_core::dirs::data_home()?
                .join("MaxTeaBag")
                .join("ClarpRust")
                .join("audiobook-positions")
                .join(format!("{scope}.json")),
        )
    }

    pub fn load(scope: &str) -> Option<Self> {
        serde_json::from_slice(&std::fs::read(Self::path(scope)?).ok()?).ok()
    }

    pub fn save(&self, scope: &str) -> std::io::Result<()> {
        let Some(path) = Self::path(scope) else {
            return Ok(());
        };
        let Some(folder) = path.parent() else {
            return Ok(());
        };
        std::fs::create_dir_all(folder)?;
        let mut file = tempfile::NamedTempFile::new_in(folder)?;
        serde_json::to_writer(file.as_file_mut(), self)?;
        file.as_file_mut().flush()?;
        file.persist(path)?;
        Ok(())
    }
}

/// The page's own words, in the app's language.
fn words() -> serde_json::Value {
    json!({
        "language": clarp_core::i18n::current(),
        // i18n: audiobook player, button: starts at the chapter before this one
        "previous": tr!("Previous chapter"),
        // i18n: audiobook player, button: goes to the chapter after this one
        "next": tr!("Next chapter"),
        // i18n: audiobook player, short button: jumps back 15 seconds
        "back": tr!("−15s"),
        // i18n: audiobook player, short button: jumps ahead 15 seconds
        "forward": tr!("+15s"),
        // i18n: audiobook player, spoken name of the button that jumps back
        "backLabel": tr!("Back 15 seconds"),
        // i18n: audiobook player, spoken name of the button that jumps ahead
        "forwardLabel": tr!("Forward 15 seconds"),
        // i18n: audiobook player, button: starts playing (verb)
        "play": tr!("Play"),
        // i18n: audiobook player, button: stops for now (verb)
        "pause": tr!("Pause"),
        // i18n: audiobook player, in front of the list of playback speeds
        "speed": tr!("Speed"),
        // i18n: audiobook player, heading of the list of chapters
        "chapters": tr!("Chapters"),
        // i18n: audiobook player, spoken name of the slider
        "position": tr!("Playback position"),
        // i18n: audiobook player, spoken name of the row of buttons
        "controls": tr!("Playback controls"),
        // i18n: audiobook player, the chapter playing; {0} is its number, {1} how many there are, {2} its title
        "current": tr!("Chapter {0} of {1}: {2}"),
    })
}

impl Audiobook {
    pub(super) fn html(&self, route: &Route, canvas: &CanvasPage) -> String {
        let chapters: Vec<_> = self
            .chapters
            .iter()
            .enumerate()
            .map(|(index, chapter)| {
                let path = if chapter.source.is_some() {
                    format!("{}/{index}", route.media)
                } else {
                    route.media.clone()
                };
                json!({
                    "title": chapter.title,
                    "start": chapter.start_ms as f64 / 1000.0,
                    "end": chapter.end_ms.map(|ms| ms as f64 / 1000.0),
                    "duration": chapter.duration_ms.map(|ms| ms as f64 / 1000.0),
                    "path": path,
                })
            })
            .collect();
        let data = json!({
            "artifactId": self.artifact_id,
            "title": self.title,
            "author": self.author,
            "error": canvas.error,
            "words": words(),
            "poster": canvas.poster.as_ref().map(|_| &route.poster),
            "chapters": chapters,
            "resume": self.resume.filter(|resume| resume.valid(chapters.len())),
        })
        .to_string()
        .replace('<', "\\u003c");
        // Insert user data last so it cannot participate in template substitution.
        include_str!("audiobook.html")
            .replace("CLARP_NONCE", &route.token)
            .replace("CLARP_SCRIPT", include_str!("audiobook.js"))
            .replacen("CLARP_DATA", &data, 1)
    }
}
