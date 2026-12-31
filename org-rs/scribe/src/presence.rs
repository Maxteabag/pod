//! Whether anything comes from somebody. An app sends a little even while nobody speaks, so one who
//! has nothing to say is told from one whose network is gone.
use crate::server::Span;

/// Nobody is missed before this long. Of somebody who says nothing, a little comes every 400 ms.
const PATIENCE_MS: i64 = 2_000;

/// When something came last, as far as anybody looked.
#[derive(Debug, Clone, Copy)]
struct Last {
    packets: u64,
    at_ms: i64,
    /// Until when it was seen that nothing more came. Who looks late has seen nothing.
    still_ms: i64,
}

/// What came of one person so far.
#[derive(Debug, Default)]
pub struct Presence {
    last: Option<Last>,
}

impl Presence {
    /// `packets` is how many came until `at_ms`, and `None` while none are to come, as from
    /// somebody who is muted. The answer is the time in which nothing came, once it is over.
    pub fn look(&mut self, packets: Option<u64>, at_ms: i64) -> Option<Span> {
        if let (Some(last), Some(packets)) = (&mut self.last, packets) {
            if last.packets == packets {
                last.still_ms = at_ms;
                return None;
            }
        }
        let last = std::mem::replace(
            &mut self.last,
            packets.map(|packets| Last {
                packets,
                at_ms,
                still_ms: at_ms,
            }),
        );
        last.filter(|last| last.still_ms - last.at_ms >= PATIENCE_MS)
            .map(|last| Span {
                start_ms: last.at_ms,
                end_ms: at_ms,
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What it finds when it looks every half a second.
    fn finds(counts: &[Option<u64>]) -> Vec<(i64, i64)> {
        let mut presence = Presence::default();
        let looks = counts.iter().zip((0..).step_by(500));
        looks
            .filter_map(|(packets, at_ms)| presence.look(*packets, at_ms))
            .map(|span| (span.start_ms, span.end_ms))
            .collect()
    }

    #[test]
    fn somebody_who_says_nothing_is_there() {
        let quiet: Vec<_> = (0..60).map(|look| Some(50 + look)).collect();
        assert_eq!(finds(&quiet), []);
    }

    #[test]
    fn a_time_in_which_nothing_comes_is_known_once_it_is_over() {
        let mut counts = vec![Some(10), Some(35)];
        counts.extend([Some(60); 17]);
        assert_eq!(finds(&counts), [], "it is not over");
        counts.push(Some(61));
        assert_eq!(finds(&counts), [(1_000, 9_500)]);
    }

    #[test]
    fn a_moment_is_nothing() {
        assert_eq!(
            finds(&[Some(10), Some(10), Some(10), Some(10), Some(35)]),
            []
        );
    }

    #[test]
    fn nobody_is_missed_while_they_are_muted() {
        let mut counts = vec![Some(10), Some(35)];
        counts.extend([None; 20]);
        // The first words after it take a moment.
        counts.extend([Some(35), Some(35), Some(60)]);
        assert_eq!(finds(&counts), []);
    }

    #[test]
    fn whoever_never_comes_back_is_missed_until_it_ends() {
        let mut counts = vec![Some(10); 9];
        counts.push(None);
        assert_eq!(finds(&counts), [(0, 4_500)]);
    }

    #[test]
    fn to_look_late_is_not_to_miss_somebody() {
        let mut presence = Presence::default();
        assert_eq!(presence.look(Some(10), 0), None);
        assert_eq!(presence.look(Some(400), 8_000), None);
        // They are gone for a second, and the look after that is late as well.
        assert_eq!(presence.look(Some(400), 9_000), None);
        assert_eq!(presence.look(Some(900), 20_000), None);
    }
}
