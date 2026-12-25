//! Where the user is in an audio artifact: what a device reports, and which report wins.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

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
        })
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
        assert_eq!(full.duration_sec, Some(60.0));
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
}
