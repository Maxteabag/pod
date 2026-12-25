//! Where the user is in an audio artifact, as the Host keeps it for all their devices
//! (`/artifacts/<id>/playback-progress`), and how often a playing device reports it.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::json::Object;

/// The Host keeps places, and its audio rows carry them.
pub const FEATURE: &str = "audio_playback_progress";
/// The event that a place changed. It is never replayed.
pub const CHANGED: &str = "artifact-playback-progress";

/// A place in an audio artifact.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    /// Seconds into the media file: the chapter's own, or the artifact's where it has none.
    pub position: f64,
    pub duration: Option<f64>,
    pub chapter: Option<u32>,
    pub finished: bool,
}

/// A place the Host has, and when the user was there.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Kept {
    pub place: Place,
    pub updated_at_ms: i64,
}

fn seconds(value: &Value) -> Option<f64> {
    value.as_f64().filter(|s| s.is_finite() && *s >= 0.0)
}

impl Kept {
    pub fn from_json(value: &Value) -> Option<Self> {
        Some(Self {
            place: Place {
                position: seconds(&value["position_sec"])?,
                duration: seconds(&value["duration_sec"]),
                chapter: value["chapter_index"].as_u64().and_then(|index| index.try_into().ok()),
                finished: value["finished"].as_bool().unwrap_or(false),
            },
            updated_at_ms: value["updated_at_ms"].as_i64()?,
        })
    }

    /// The artifact and its new place, from the event that it changed.
    pub fn from_event(event: &Object) -> Option<(&str, Self)> {
        let id = event.get("artifact_id")?.as_str().filter(|id| !id.is_empty())?;
        Some((id, Self::from_json(event.get("playback_progress")?)?))
    }
}

impl Place {
    /// The report of this place. Without a time it is of now; a late one says when it was.
    pub fn report(&self, at_ms: Option<i64>) -> Value {
        let mut report = json!({
            "position_sec": self.position, "duration_sec": self.duration,
            "chapter_index": self.chapter, "finished": self.finished,
        });
        if let Some(at) = at_ms {
            report["updated_at_ms"] = json!(at);
        }
        report
    }

    /// The same place to the ear: a paused player's clock can settle by a fraction.
    pub fn near(&self, other: &Self) -> bool {
        self.chapter == other.chapter && self.finished == other.finished
            && (self.position - other.position).abs() < 0.5
    }
}

/// While playing, a report goes this often.
const PLAYING: Duration = Duration::from_secs(12);
/// A pause, a seek or another chapter goes at once, but a held key does not flood the Host.
const SETTLED: Duration = Duration::from_secs(1);

/// A report on its way: `at_ms` is when the user was there.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Report {
    pub place: Place,
    /// The user stopped, moved or chose this place; otherwise it is just playing.
    pub settled: bool,
    pub at_ms: i64,
}

/// Which report goes to the Host, and when. Only the newest is worth sending.
#[derive(Debug, Default)]
pub struct Pace {
    sent: Option<(Place, Instant)>,
    waiting: Option<Report>,
    /// The Host did not get the last one: it is late now, and says its time.
    late: bool,
}

impl Pace {
    pub fn add(&mut self, mut report: Report) {
        // A pause still waiting is not put off by the next tick of the clock.
        report.settled |= self.waiting.is_some_and(|waiting| waiting.settled && !self.late);
        self.late = false;
        let known = self.sent.is_some_and(|(place, _)| place.near(&report.place));
        self.waiting = (!known).then_some(report);
    }

    /// How long until the waiting report goes; `None` where none waits.
    pub fn wait(&self, now: Instant) -> Option<Duration> {
        let waiting = self.waiting?;
        let gap = if waiting.settled && !self.late { SETTLED } else { PLAYING };
        Some(self.sent.map_or(Duration::ZERO, |(_, at)| (at + gap).saturating_duration_since(now)))
    }

    /// Takes the waiting report to send it: the place, and its time where it is late.
    pub fn take(&mut self, now: Instant) -> Option<(Report, Option<i64>)> {
        let report = self.waiting.take()?;
        self.sent = Some((report.place, now));
        let late = std::mem::take(&mut self.late).then_some(report.at_ms);
        Some((report, late))
    }

    /// The Host did not get this one. It goes again after a while, unless a newer one does.
    pub fn failed(&mut self, report: Report, now: Instant) {
        // Nowhere: any place is news to the Host.
        self.sent = Some((Place { position: f64::INFINITY, ..report.place }, now));
        if self.waiting.is_none() {
            self.waiting = Some(report);
            self.late = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(position: f64) -> Place {
        Place { position, duration: Some(600.0), chapter: Some(1), finished: false }
    }

    fn report(position: f64, settled: bool) -> Report {
        Report { place: at(position), settled, at_ms: position as i64 }
    }

    #[test]
    fn a_place_reads_the_hosts_object_and_writes_the_same_keys() {
        let sent = at(312.5).report(None);
        assert_eq!(sent, json!({"position_sec": 312.5, "duration_sec": 600.0, "chapter_index": 1, "finished": false}));
        let mut kept = sent;
        assert_eq!(Kept::from_json(&kept), None, "a kept place has a time");
        kept["updated_at_ms"] = json!(9);
        assert_eq!(Kept::from_json(&kept), Some(Kept { place: at(312.5), updated_at_ms: 9 }));
        assert_eq!(at(1.0).report(Some(7))["updated_at_ms"], 7);
        for bad in [Value::Null, json!({}), json!({"position_sec": -1, "updated_at_ms": 1})] {
            assert_eq!(Kept::from_json(&bad), None);
        }
    }

    #[test]
    fn playing_reports_are_spaced_and_a_pause_goes_soon_with_the_newest_place() {
        let mut pace = Pace::default();
        let start = Instant::now();
        let after = |ms| start + Duration::from_millis(ms);
        assert_eq!(pace.wait(start), None);
        pace.add(report(10.0, false));
        assert_eq!(pace.wait(start), Some(Duration::ZERO), "the first goes at once");
        assert_eq!(pace.take(start), Some((report(10.0, false), None)));
        pace.add(report(11.0, false));
        assert_eq!(pace.wait(after(1000)), Some(Duration::from_secs(11)));
        pace.add(report(11.4, true));
        assert_eq!(pace.wait(after(1000)), Some(Duration::ZERO));
        // Playing on before it went keeps the pause's urgency and the newest place.
        pace.add(report(12.0, false));
        assert_eq!(pace.wait(after(400)), Some(Duration::from_millis(600)));
        assert_eq!(pace.take(after(1000)).unwrap().0.place.position, 12.0);
        pace.add(report(12.2, true));
        assert_eq!(pace.wait(after(5000)), None, "the Host has that place");
    }

    #[test]
    fn a_report_that_failed_goes_again_later_with_its_own_time() {
        let mut pace = Pace::default();
        let now = Instant::now();
        pace.add(report(30.0, true));
        let (lost, _) = pace.take(now).unwrap();
        pace.failed(lost, now);
        assert_eq!(pace.wait(now), Some(PLAYING));
        assert_eq!(pace.take(now + PLAYING), Some((report(30.0, true), Some(30))));
        pace.failed(lost, now);
        pace.add(report(30.0, true));
        assert_eq!(pace.take(now).unwrap().1, None, "a report made now needs no time");
    }
}
