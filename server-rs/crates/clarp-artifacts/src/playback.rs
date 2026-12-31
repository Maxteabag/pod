//! Where the user is in an audio artifact: what a device reports, and which report wins.
//!
//! A place belongs to the revision that was played. The artifact may play something else by the
//! time it is opened again, and then a place behind the end of that is its beginning.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::model::chapters_have_tracks;

/// Two measures of the same file may differ by this much.
const SLACK_MS: f64 = 2_000.0;

/// Whether artifacts of this type are listened to, and so keep a place to go on from. A podcast
/// is an `audio` artifact too.
pub fn has_playback(kind: &str) -> bool {
    kind == "audio"
}

/// The place kept for one artifact, as every device is shown it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlaybackProgress {
    /// Seconds into the media file that was playing.
    pub position_sec: f64,
    /// The length of that file, where the device knew it.
    pub duration_sec: Option<f64>,
    /// The chapter that was playing, as an index into the artifact's `chapters`.
    pub chapter_index: Option<u32>,
    pub updated_at_ms: i64,
    #[serde(default)]
    pub finished: bool,
    /// The revision of the artifact that was playing, where that is known: it is not for a place
    /// from before artifacts had revisions, or one that the revision of then does not have.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
}

impl PlaybackProgress {
    /// The beginning, for a place in something the artifact does not play any more.
    pub fn from_the_beginning(self) -> Self {
        Self {
            position_sec: 0.0,
            duration_sec: None,
            chapter_index: None,
            finished: false,
            ..self
        }
    }
}

/// Whether a place lies behind the end of what a payload plays, as far as that says how long it
/// is: in a chapter it does not have, or later than the chapter's own file or the recording goes.
pub fn past_the_end(
    payload: &Map<String, Value>,
    chapter_index: Option<u32>,
    position_sec: f64,
) -> bool {
    let chapters = payload.get("chapters").unwrap_or(&Value::Null);
    let none = chapters.as_array().is_none_or(Vec::is_empty);
    let chapter = match chapter_index {
        // A player may count a recording without chapters as one.
        None => None,
        Some(0) if none => None,
        Some(index) => match usize::try_from(index).ok().and_then(|at| chapters.get(at)) {
            Some(chapter) => Some(chapter),
            None => return true,
        },
    };
    let end = match chapter.filter(|_| chapters_have_tracks(chapters)) {
        Some(chapter) => chapter["duration_ms"]
            .as_i64()
            .map(|length| length + chapter["start_ms"].as_i64().unwrap_or(0)),
        None => payload.get("duration_ms").and_then(Value::as_i64),
    };
    end.filter(|end| *end > 0)
        .is_some_and(|end| position_sec * 1000.0 > end as f64 + SLACK_MS)
}

/// A device's report of where its user is.
#[derive(Debug, Clone, PartialEq)]
pub struct PlaybackReport {
    pub position_sec: f64,
    pub duration_sec: Option<f64>,
    pub chapter_index: Option<u32>,
    /// When the user was there; `None` is now.
    pub updated_at_ms: Option<i64>,
    pub finished: bool,
    /// The revision the device was playing; `None` where it does not say.
    pub revision: Option<u64>,
}

impl PlaybackReport {
    pub fn parse(fields: &Map<String, Value>) -> Result<Self, &'static str> {
        let given = |key: &str| fields.get(key).filter(|value| !value.is_null());
        // Adding zero turns a negative zero into zero.
        let seconds = |value: &Value| {
            value
                .as_f64()
                .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
                .map(|seconds| seconds + 0.0)
        };
        Ok(Self {
            position_sec: given("position_sec")
                .and_then(seconds)
                .ok_or("position_sec must be a non-negative number")?,
            duration_sec: given("duration_sec")
                .map(|value| seconds(value).ok_or("duration_sec must be a non-negative number"))
                .transpose()?,
            chapter_index: given("chapter_index")
                .map(|value| {
                    value
                        .as_u64()
                        .and_then(|index| u32::try_from(index).ok())
                        .ok_or("chapter_index must be a non-negative integer")
                })
                .transpose()?,
            updated_at_ms: given("updated_at_ms")
                .map(|value| {
                    value
                        .as_i64()
                        .filter(|at| *at >= 0)
                        .ok_or("updated_at_ms must be a non-negative integer")
                })
                .transpose()?,
            finished: given("finished")
                .map(|value| value.as_bool().ok_or("finished must be a boolean"))
                .transpose()?
                .unwrap_or(false),
            revision: given("revision")
                .map(|value| {
                    value
                        .as_u64()
                        .filter(|number| *number > 0)
                        .ok_or("revision must be a whole number above 0")
                })
                .transpose()?,
        })
    }

    /// The report with the revision it is of. A device that does not say which one it was playing
    /// has the one that is shown (`shown`), unless that has no such place: then it still plays
    /// what was there before, and nobody knows which.
    pub fn of(self, shown: u64, payload: &Map<String, Value>) -> Self {
        let elsewhere = shown > 1 && past_the_end(payload, self.chapter_index, self.position_sec);
        Self {
            revision: self.revision.or((!elsewhere).then_some(shown)),
            ..self
        }
    }

    /// The place to keep instead of the current one; `None` where the current one stands,
    /// because it is newer or the same. A time ahead of the Host's clock counts as now: a
    /// device whose clock is wrong cannot shut the others out.
    pub fn over(self, current: Option<&PlaybackProgress>, now_ms: i64) -> Option<PlaybackProgress> {
        let kept_at = current.map_or(0, |kept| kept.updated_at_ms);
        let updated_at_ms = match self.updated_at_ms {
            Some(at) => at.min(now_ms),
            None => now_ms.max(kept_at),
        };
        if updated_at_ms < kept_at {
            return None;
        }
        let next = PlaybackProgress {
            position_sec: self.position_sec,
            duration_sec: self.duration_sec,
            chapter_index: self.chapter_index,
            updated_at_ms,
            finished: self.finished,
            revision: self.revision,
        };
        (current != Some(&next)).then_some(next)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use serde_json::json;

    fn report(value: Value) -> Result<PlaybackReport, &'static str> {
        PlaybackReport::parse(value.as_object().unwrap())
    }

    #[test]
    fn a_report_needs_a_position_and_takes_only_well_formed_fields() {
        let full = report(
            json!({"position_sec": 12.5, "duration_sec": 60, "chapter_index": 3,
            "updated_at_ms": 9, "finished": true}),
        )
        .unwrap();
        assert_eq!((full.duration_sec, full.revision), (Some(60.0), None));
        assert_eq!((full.chapter_index, full.finished), (Some(3), true));
        let bare = report(
            json!({"position_sec": 0, "duration_sec": null, "chapter_index": null,
            "updated_at_ms": null, "finished": null}),
        )
        .unwrap();
        assert_eq!(bare, report(json!({"position_sec": 0})).unwrap());
        for bad in [
            json!({}),
            json!({"position_sec": null}),
            json!({"position_sec": "NaN"}),
            json!({"position_sec": -0.1}),
            json!({"position_sec": 1, "duration_sec": -1}),
            json!({"position_sec": 1, "chapter_index": -1}),
            json!({"position_sec": 1, "chapter_index": 1.5}),
            json!({"position_sec": 1, "chapter_index": 4_294_967_296_u64}),
            json!({"position_sec": 1, "updated_at_ms": -1}),
            json!({"position_sec": 1, "updated_at_ms": 1.5}),
            json!({"position_sec": 1, "finished": 1}),
            json!({"position_sec": 1, "revision": 0}),
            json!({"position_sec": 1, "revision": "2"}),
        ] {
            assert!(report(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_newest_report_wins_and_a_wrong_clock_does_not_lock_the_place() {
        let at = |position: f64, at: Option<i64>| PlaybackReport {
            position_sec: position,
            duration_sec: None,
            chapter_index: None,
            updated_at_ms: at,
            finished: false,
            revision: None,
        };
        let kept = at(10.0, Some(1_000)).over(None, 5_000).unwrap();
        assert_eq!(kept.updated_at_ms, 1_000);
        assert_eq!(at(3.0, Some(999)).over(Some(&kept), 5_000), None);
        assert_eq!(at(10.0, Some(1_000)).over(Some(&kept), 5_000), None);
        assert!(at(11.0, Some(1_000)).over(Some(&kept), 5_000).is_some());
        let ahead = at(20.0, Some(i64::MAX)).over(Some(&kept), 5_000).unwrap();
        assert_eq!(ahead.updated_at_ms, 5_000);
        // Without a time the report is of now, also where the Host's clock went back.
        let live = at(21.0, None).over(Some(&ahead), 4_000).unwrap();
        assert_eq!((live.position_sec, live.updated_at_ms), (21.0, 5_000));
    }

    #[test]
    fn a_place_is_behind_the_end_only_of_what_says_how_long_it_is() {
        let one_file = json!({ "url": "/media/a", "duration_ms": 600_000, "chapters": [
            { "title": "One", "start_ms": 0 }, { "title": "Two", "start_ms": 300_000 }
        ]});
        let files = json!({ "url": "/media/a", "duration_ms": 90_000, "chapters": [
            { "title": "One", "url": "/media/a", "start_ms": 0, "duration_ms": 30_000 },
            { "title": "Two", "url": "/media/b", "start_ms": 5_000, "duration_ms": 60_000 },
            { "title": "Three", "url": "/media/c", "start_ms": 0 }
        ]});
        let song = json!({ "url": "/media/a", "duration_ms": 10_000 });
        let unmeasured = json!({ "url": "/media/a" });
        for (payload, chapter, position, past) in [
            // In one file the place is a place in that file, whatever chapter it is in.
            (&one_file, Some(0), 599.0, false),
            (&one_file, None, 601.5, false),
            (&one_file, None, 603.0, true),
            (&one_file, Some(2), 1.0, true),
            // A chapter with a file of its own ends with it.
            (&files, Some(0), 31.0, false),
            (&files, Some(0), 45.0, true),
            (&files, Some(1), 64.0, false),
            (&files, Some(1), 70.0, true),
            (&files, Some(2), 9_000.0, false),
            (&files, Some(3), 0.0, true),
            (&song, None, 9.0, false),
            (&song, Some(0), 9.0, false),
            (&song, Some(0), 60.0, true),
            (&song, Some(1), 0.0, true),
            (&unmeasured, None, 1e9, false),
        ] {
            let payload = payload.as_object().unwrap();
            let is = past_the_end(payload, chapter, position);
            assert_eq!(is, past, "{chapter:?} at {position} of {payload:?}");
        }
    }

    #[test]
    fn a_report_is_of_the_revision_it_can_be_of() {
        let song = json!({ "duration_ms": 10_000 });
        let song = song.as_object().unwrap();
        let of = |fields: Value, shown: u64| report(fields).unwrap().of(shown, song).revision;
        assert_eq!(of(json!({"position_sec": 5}), 3), Some(3));
        assert_eq!(of(json!({"position_sec": 5, "revision": 2}), 3), Some(2));
        assert_eq!(of(json!({"position_sec": 60}), 3), None);
        assert_eq!(of(json!({"position_sec": 60, "revision": 2}), 3), Some(2));
        // There was never another one: its length was told wrong.
        assert_eq!(of(json!({"position_sec": 60}), 1), Some(1));
        let place = report(json!({"position_sec": 60, "chapter_index": 4, "finished": true}))
            .unwrap()
            .of(1, song)
            .over(None, 7)
            .unwrap();
        let begins = place.from_the_beginning();
        assert_eq!((begins.position_sec, begins.chapter_index), (0.0, None));
        assert_eq!(
            (begins.finished, begins.revision, begins.updated_at_ms),
            (false, Some(1), 7)
        );
    }
}
