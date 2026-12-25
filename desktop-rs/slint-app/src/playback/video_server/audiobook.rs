use std::{io::Write as _, path::PathBuf, sync::Arc};

use serde::{Deserialize, Serialize};
use serde_json::json;

use clarp_core::playback_progress::{Kept, Place};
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
    /// When it was saved here; zero in a file from before that was kept.
    #[serde(default)]
    pub saved_at_ms: i64,
}

/// What a Canvas audio page says of where its user is.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Heard {
    /// `None` in audio without chapters.
    pub chapter_index: Option<usize>,
    pub position: f64,
    pub duration: Option<f64>,
    pub finished: bool,
    /// The user paused, moved or chose the place; otherwise it is just playing.
    pub settled: bool,
    /// It plays on from there, at this speed.
    pub playing: bool,
    pub rate: f64,
}

impl Heard {
    /// The place, where the page can be in it: `chapters` is how many the artifact has here.
    pub fn place(&self, chapters: Option<usize>) -> Option<Place> {
        let seconds = |s: f64| s.is_finite() && s >= 0.0;
        let chapter = match (self.chapter_index, chapters) {
            (Some(index), Some(count)) if index < count => Some(index.try_into().ok()?),
            (None, None) => None,
            _ => return None,
        };
        seconds(self.position).then_some(Place {
            position: self.position,
            duration: self.duration.filter(|s| seconds(*s)),
            chapter,
            finished: self.finished,
        })
    }
}

impl Resume {
    pub fn valid(&self, count: usize) -> bool {
        self.chapter_index < count && self.position.is_finite() && self.position >= 0.0
    }

    /// As the page takes it.
    pub fn page(&self) -> serde_json::Value {
        json!({ "chapterIndex": self.chapter_index, "position": self.position })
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
    fn beginning(&self) -> Resume {
        let start_ms = self.chapters.first().map_or(0, |chapter| chapter.start_ms);
        Resume { chapter_index: 0, position: start_ms as f64 / 1000.0, saved_at_ms: 0 }
    }

    /// Where a place is in this book; what it no longer has is its beginning.
    pub fn at(&self, place: &Place) -> Resume {
        let chapter_index = match place.chapter {
            Some(index) => Some(index as usize).filter(|index| *index < self.chapters.len()),
            // The main file, whose chapters the page finds by time.
            None => self.chapters.iter().position(|chapter| chapter.source.is_none()),
        };
        match chapter_index {
            Some(chapter_index) if !place.finished => {
                Resume { chapter_index, position: place.position, saved_at_ms: 0 }
            }
            _ => self.beginning(),
        }
    }

    /// Where to go on: the Host's place, unless this computer was further along after it and
    /// could not say so.
    pub fn resume_from(&self, kept: Option<Kept>, saved: Option<Resume>) -> Option<Resume> {
        let saved = saved.filter(|saved| saved.valid(self.chapters.len()));
        match (kept, saved) {
            (Some(kept), Some(saved)) if saved.saved_at_ms > kept.updated_at_ms => Some(saved),
            (Some(kept), _) => Some(self.at(&kept.place)),
            (None, saved) => saved,
        }
    }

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
            "resume": self.resume.filter(|resume| resume.valid(chapters.len())).map(|resume| resume.page()),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn chapter(start_ms: u64, own: bool) -> Chapter {
        let source = own.then(|| {
            Arc::new(VideoSource::local("/nowhere".into(), "/nowhere/a.mp3".into(), "a.mp3".into()))
        });
        Chapter { title: String::new(), start_ms, end_ms: None, duration_ms: None, source }
    }

    fn at(chapter: Option<u32>, position: f64, finished: bool, updated_at_ms: i64) -> Option<Kept> {
        Some(Kept { place: Place { position, duration: None, chapter, finished }, updated_at_ms })
    }

    #[test]
    fn the_newest_place_starts_the_book_and_one_it_lacks_is_its_beginning() {
        let book = Audiobook {
            artifact_id: "book".into(),
            title: String::new(),
            author: String::new(),
            chapters: vec![chapter(500, true), chapter(0, false), chapter(9000, false)],
            resume: None,
        };
        let saved = |saved_at_ms| Some(Resume { chapter_index: 1, position: 4.0, saved_at_ms });
        let from = |kept, saved| book.resume_from(kept, saved).map(|r| (r.chapter_index, r.position));
        assert_eq!(from(None, None), None);
        assert_eq!(from(None, saved(0)), Some((1, 4.0)));
        assert_eq!(from(at(Some(2), 12.0, false, 50), saved(0)), Some((2, 12.0)));
        assert_eq!(from(at(Some(2), 12.0, false, 50), saved(49)), Some((2, 12.0)));
        assert_eq!(from(at(Some(2), 12.0, false, 50), saved(51)), Some((1, 4.0)));
        assert_eq!(from(at(None, 12.0, false, 50), None), Some((1, 12.0)), "in the main file");
        assert_eq!(from(at(Some(2), 12.0, true, 50), None), Some((0, 0.5)));
        assert_eq!(from(at(Some(3), 12.0, false, 50), None), Some((0, 0.5)));
        let old = serde_json::from_str::<Resume>(r#"{"chapterIndex":1,"position":4}"#).unwrap();
        assert_eq!(old.saved_at_ms, 0);
    }

    #[test]
    fn a_page_reports_only_places_its_artifact_has() {
        let heard = |chapter_index, position| Heard {
            chapter_index, position, duration: Some(f64::NAN), finished: false, settled: true,
            playing: true, rate: 1.0,
        };
        assert_eq!(heard(Some(1), 2.0).place(Some(2)).unwrap().chapter, Some(1));
        assert_eq!(heard(None, 2.0).place(None).unwrap().duration, None);
        for (heard, chapters) in [
            (heard(Some(2), 2.0), Some(2)), (heard(None, 2.0), Some(2)),
            (heard(Some(0), 2.0), None), (heard(None, -1.0), None),
        ] {
            assert_eq!(heard.place(chapters), None);
        }
    }
}
