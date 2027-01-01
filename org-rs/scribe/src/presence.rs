//! Whether somebody is heard. The library fills every time in which nothing of them comes, and
//! counts how much it made up. Of somebody who only says nothing a little comes all the time, and
//! the quiet room that it plays then does not count, up to a second.
use crate::server::Span;

/// A moment in which nobody is heard is no harm. What is missing for longer is words.
const WORDS_MS: i64 = 800;
/// After a while without anything, the library plays a scrap now and then until enough has gathered
/// to go on. They are heard again once so much more was played than made up.
const FLOWS_MS: i64 = 500;

/// What was played of somebody so far, in samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Played {
    pub all: u64,
    /// How much of that the library made up, for nothing had come.
    pub made_up: u64,
}

/// A time in which more was made up than played.
#[derive(Debug, Clone, Copy)]
struct Torn {
    /// Until where that is most of it.
    time: Span,
    /// By how much it is more, in ms, and by how much it was at the end of `time`.
    more: i64,
    most: i64,
}

/// What came of one person so far.
#[derive(Debug, Default)]
pub struct Presence {
    last: Option<(Played, i64)>,
    /// Whether they were heard since their microphone is on. The first words take a moment.
    was_heard: bool,
    torn: Option<Torn>,
}

impl Presence {
    /// `played` is how much it was until `at_ms`, and `None` while nothing is to come, as from
    /// somebody who is muted. The answer is a time in which they were not heard, once it is over.
    /// It does not matter how often anybody looks, except for how well the time is known.
    pub fn look(&mut self, played: Option<Played>, at_ms: i64) -> Option<Span> {
        let Some(now) = played else {
            let was = std::mem::take(self);
            return was.torn.and_then(Torn::missed);
        };
        let (last, last_ms) = *self.last.get_or_insert((now, at_ms));
        let all = now.all.saturating_sub(last.all);
        if all == 0 {
            return None;
        }
        self.last = Some((now, at_ms));
        let share = now.made_up.saturating_sub(last.made_up) as f64 / all as f64;
        let made_up = ((at_ms - last_ms) as f64 * share.min(1.0)).round() as i64;
        let more = 2 * made_up - (at_ms - last_ms);
        let Some(torn) = &mut self.torn else {
            self.was_heard |= more < 0;
            self.torn = (self.was_heard && more > 0).then(|| Torn {
                time: Span {
                    start_ms: at_ms - made_up,
                    end_ms: at_ms,
                },
                more,
                most: more,
            });
            return None;
        };
        torn.more += more;
        if torn.more >= torn.most {
            torn.most = torn.more;
            torn.time.end_ms = last_ms + made_up;
        }
        if torn.more > 0 && torn.more > torn.most - FLOWS_MS {
            return None;
        }
        self.torn.take().and_then(Torn::missed)
    }
}

impl Torn {
    fn missed(self) -> Option<Span> {
        let Span { start_ms, end_ms } = self.time;
        (end_ms - start_ms >= WORDS_MS).then_some(self.time)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How much of what is played is made up, in hundredths. `None`: they are muted.
    const HEARD: Option<u64> = Some(0);
    const NOTHING: Option<u64> = Some(100);
    const MUTED: Option<u64> = None;

    /// When somebody is not heard of whom this is played, each for so many ms. It looks ten times a
    /// second.
    fn finds(time: &[(i64, Option<u64>)]) -> Vec<(i64, i64)> {
        let mut presence = Presence::default();
        let (mut all, mut made_up, mut at_ms) = (0, 0, 0);
        let mut found = Vec::new();
        for (ms, share) in time {
            for _ in 0..ms / 100 {
                at_ms += 100;
                all += 4_800;
                made_up += 48 * share.unwrap_or(100);
                let span = presence.look(share.map(|_| Played { all, made_up }), at_ms);
                found.extend(span.map(|span| (span.start_ms, span.end_ms)));
            }
        }
        found
    }

    #[test]
    fn a_time_in_which_nothing_comes_is_known_once_it_is_over() {
        let mut time = vec![(1_000, HEARD), (8_000, NOTHING)];
        assert_eq!(finds(&time), [], "it is not over");
        time.push((500, HEARD));
        assert_eq!(finds(&time), [(1_000, 9_000)]);
        time.extend([(900, NOTHING), (500, HEARD)]);
        assert_eq!(finds(&time), [(1_000, 9_000), (9_500, 10_400)]);
    }

    #[test]
    fn a_moment_is_nothing() {
        assert_eq!(finds(&[(1_000, HEARD), (700, NOTHING), (1_000, HEARD)]), []);
        // A network that loses every third packet.
        assert_eq!(finds(&[(1_000, HEARD), (30_000, Some(33))]), []);
    }

    #[test]
    fn scraps_do_not_end_it() {
        let scraps = [
            (1_000, HEARD),
            (3_000, NOTHING),
            (200, HEARD),
            (800, NOTHING),
            (300, HEARD),
            (1_240, NOTHING),
            (1_000, HEARD),
        ];
        assert_eq!(finds(&scraps), [(1_000, 6_500)]);
    }

    #[test]
    fn short_times_after_it_do_not_make_it_longer() {
        let mut time = vec![(1_000, HEARD), (900, NOTHING)];
        for _ in 0..10 {
            time.extend([(400, HEARD), (100, NOTHING)]);
        }
        assert_eq!(finds(&time), [(1_000, 1_900)]);
    }

    #[test]
    fn nobody_is_missed_while_they_are_muted() {
        // The first words after it take a moment.
        let time = [
            (1_000, HEARD),
            (10_000, MUTED),
            (1_500, NOTHING),
            (500, HEARD),
        ];
        assert_eq!(finds(&time), []);
    }

    #[test]
    fn whoever_never_comes_back_is_missed_until_it_ends() {
        let time = [(1_000, HEARD), (4_400, NOTHING), (100, MUTED)];
        assert_eq!(finds(&time), [(1_000, 5_400)]);
    }

    #[test]
    fn to_look_late_is_not_to_miss_somebody() {
        let mut presence = Presence::default();
        let played = |all, made_up| Some(Played { all, made_up });
        assert_eq!(presence.look(played(48_000, 0), 1_000), None);
        // Nobody can say where in these eight seconds the one is that was made up.
        assert_eq!(presence.look(played(432_000, 48_000), 9_000), None);
        // Nothing was played, for the whole machine stood still.
        assert_eq!(presence.look(played(432_000, 48_000), 12_000), None);
        assert_eq!(presence.look(played(480_000, 48_000), 13_000), None);
    }
}
