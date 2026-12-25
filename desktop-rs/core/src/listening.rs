//! What the user listens to, as stretches played without a jump
//! (`/artifacts/<id>/playback-history`): the Host adds them up to how much they have heard.

use serde_json::{Value, json};

use crate::playback_progress::Place;

/// The Host keeps what was listened to.
pub const FEATURE: &str = "audio_playback_history";

/// A player's clock is this far off at most, in seconds.
const SLACK: f64 = 1.5;
/// A silence this long ends the stretch: the computer slept, or the sound was held up.
const GAP: f64 = 60.0;
const HOUR_MS: i64 = 60 * 60 * 1000;
/// Not worth telling of: the user was looking for a place.
const SHORTEST_MS: i64 = 2_000;

/// One stretch inside one chapter. It is told of again under the same id as it grows.
#[derive(Debug, Clone, PartialEq)]
pub struct Stretch {
    pub id: String,
    chapter: Option<u32>,
    started_at_ms: i64,
    ended_at_ms: i64,
    /// Seconds in the media file.
    from: f64,
    to: f64,
    /// Seconds spent listening.
    listened: f64,
    duration: Option<f64>,
    completed: bool,
}

fn ms(seconds: f64) -> i64 {
    (seconds * 1000.0).round() as i64
}

impl Stretch {
    fn begin(place: &Place, now_ms: i64) -> Self {
        Self {
            id: uuid::Uuid::new_v4().simple().to_string(),
            chapter: place.chapter,
            started_at_ms: now_ms,
            ended_at_ms: now_ms,
            from: place.position,
            to: place.position,
            listened: 0.0,
            duration: place.duration,
            completed: false,
        }
    }

    fn extend(&mut self, to: f64, rate: f64, now_ms: i64) {
        self.listened += (to - self.to).max(0.0) / rate;
        self.to = self.to.max(to);
        self.ended_at_ms = self.ended_at_ms.max(now_ms);
    }

    pub fn report(&self) -> Value {
        json!({
            "session_id": self.id, "chapter_index": self.chapter,
            "started_at_ms": self.started_at_ms, "ended_at_ms": self.ended_at_ms,
            "position_start_ms": ms(self.from), "position_end_ms": ms(self.to),
            "listened_ms": ms(self.listened), "duration_ms": self.duration.map(ms),
            "completed": self.completed,
        })
    }
}

/// Follows a player from what it says now and then.
#[derive(Debug, Default)]
pub struct Listening {
    open: Option<Stretch>,
    /// Where it last stood still.
    rest: Option<Place>,
    rate: f64,
}

impl Listening {
    /// The player is at this place, and plays on from it or not. Answers with the stretches
    /// that are new or longer.
    pub fn hear(&mut self, place: &Place, playing: bool, rate: f64, now_ms: i64) -> Vec<Stretch> {
        let rate = if rate.is_finite() && rate > 0.0 { rate } else { 1.0 };
        let fastest = rate.max(self.rate);
        self.rate = rate;
        let mut told = Vec::new();
        if let Some(mut open) = self.open.take() {
            let elapsed = (now_ms - open.ended_at_ms).max(0) as f64 / 1000.0;
            let reach = elapsed * fastest + SLACK;
            let moved = place.position - open.to;
            let same = open.chapter == place.chapter;
            let went_on = (-0.3..=reach).contains(&moved) && elapsed - moved.max(0.0) / fastest < GAP;
            let left = open.duration.map(|duration| duration - open.to);
            if went_on {
                open.extend(place.position, rate, now_ms);
                open.duration = place.duration.or(open.duration);
                open.completed |= place.finished;
            } else if !same && let Some(left) = left.filter(|left| (0.0..=reach).contains(left)) {
                // Its file played out, and the next one began.
                open.extend(open.to + left, rate, now_ms);
                open.completed = true;
            }
            let ends = !went_on || !same || !playing || now_ms - open.started_at_ms > 6 * HOUR_MS;
            if ms(open.listened) >= SHORTEST_MS {
                told.push(open.clone());
            }
            if !ends {
                self.open = Some(open);
            }
        }
        if playing && self.open.is_none() {
            // The first word after a pause can come a moment into the sound.
            let since = self.rest.take().filter(|rest| {
                rest.chapter == place.chapter && (0.0..=SLACK * rate).contains(&(place.position - rest.position))
            });
            let from = since.map_or(place.position, |rest| rest.position);
            let ago = ms((place.position - from) / rate);
            let mut open = Stretch::begin(&Place { position: from, ..*place }, now_ms - ago);
            open.extend(place.position, rate, now_ms);
            self.open = Some(open);
        }
        self.rest = (!playing).then_some(*place);
        told
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(chapter: u32, position: f64) -> Place {
        Place { position, duration: Some(100.0), chapter: Some(chapter), finished: false }
    }

    /// Start and end in the file, time spent, and whether it was played out.
    fn sum(stretch: &Stretch) -> (f64, f64, i64, bool) {
        (stretch.from, stretch.to, ms(stretch.listened), stretch.completed)
    }

    #[test]
    fn playing_on_is_one_growing_stretch_and_speed_is_time_saved() {
        let mut l = Listening::default();
        assert!(l.hear(&at(0, 10.0), false, 1.0, 0).is_empty(), "nothing plays");
        assert!(l.hear(&at(0, 10.0), true, 2.0, 1_000).is_empty());
        let first = l.hear(&at(0, 14.0), true, 2.0, 3_000);
        let more = l.hear(&at(0, 18.0), false, 2.0, 5_000);
        assert_eq!(first[0].id, more[0].id);
        assert_eq!(sum(&more[0]), (10.0, 18.0, 4_000, false));
        assert_eq!(more[0].report(), json!({"session_id": more[0].id, "chapter_index": 0,
            "started_at_ms": 1_000, "ended_at_ms": 5_000, "position_start_ms": 10_000,
            "position_end_ms": 18_000, "listened_ms": 4_000, "duration_ms": 100_000, "completed": false}));
        assert!(l.hear(&at(0, 18.0), true, 2.0, 6_000).is_empty(), "after a pause it is another");
        assert_ne!(l.hear(&at(0, 24.0), true, 2.0, 9_000)[0].id, more[0].id);
        l.hear(&at(0, 30.0), false, 2.0, 12_000);
        l.hear(&at(0, 32.0), true, 2.0, 50_000);
        let resumed = l.hear(&at(0, 36.0), true, 2.0, 52_000);
        assert_eq!(sum(&resumed[0]), (30.0, 36.0, 3_000, false), "from where it was paused");
        assert_eq!(resumed[0].started_at_ms, 49_000);
    }

    #[test]
    fn a_jump_a_long_silence_and_another_chapter_end_a_stretch() {
        let mut l = Listening::default();
        l.hear(&at(0, 0.0), true, 1.0, 0);
        l.hear(&at(0, 4.0), true, 1.0, 4_000);
        let jumped = l.hear(&at(0, 20.0), true, 1.0, 5_000);
        assert_eq!(sum(&jumped[0]), (0.0, 4.0, 4_000, false), "what was skipped was not heard");
        let after = l.hear(&at(0, 25.0), true, 1.0, 10_000);
        assert_eq!(sum(&after[0]), (20.0, 25.0, 5_000, false));
        let slept = l.hear(&at(0, 26.0), true, 1.0, 500_000);
        assert_eq!(sum(&slept[0]), (20.0, 25.0, 5_000, false));
        // The next chapter of the same file: the first is heard up to it.
        l.hear(&at(0, 29.0), true, 1.0, 503_000);
        let next = l.hear(&at(1, 31.0), true, 1.0, 505_000);
        assert_eq!(sum(&next[0]), (26.0, 31.0, 5_000, false));
        let on = l.hear(&at(1, 35.0), true, 1.0, 509_000);
        assert_eq!((on[0].chapter, sum(&on[0])), (Some(1), (31.0, 35.0, 4_000, false)));
    }

    #[test]
    fn a_file_played_out_is_complete() {
        let mut l = Listening::default();
        l.hear(&at(0, 90.0), true, 1.0, 0);
        l.hear(&at(0, 98.0), true, 1.0, 8_000);
        let next = l.hear(&Place { duration: None, ..at(1, 0.0) }, true, 1.0, 10_100);
        assert_eq!(sum(&next[0]), (90.0, 100.0, 10_000, true));
        l.hear(&at(1, 97.0), true, 1.0, 10_200);
        let end = Place { finished: true, ..at(1, 100.0) };
        assert_eq!(sum(&l.hear(&end, false, 1.0, 13_200)[0]), (97.0, 100.0, 3_000, true));
        assert!(l.hear(&end, false, 1.0, 14_000).is_empty());
    }
}
