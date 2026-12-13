//! A Gemini function can precede the user's last correction. The model
//! transcribes asynchronously. A new microphone attack can delay a route
//! or ask for clarification, but cannot supply any words or launch work.

use super::{Duration, Instant, TICK};
use clarp_heard::vad::{Detector, Event, FRAME};
use clarp_kernel::oracle::conversation::ROUTE_QUIET_MS;

const QUIET: Duration = Duration::from_millis(ROUTE_QUIET_MS.unsigned_abs());
const LIMIT: Duration = Duration::from_secs(20);

#[derive(Clone, Copy)]
struct Unheard {
    opened: Instant,
    last: Instant,
    covered: bool,
}

/// The decoder calls this on the call task with borrowed PCM. Resampling
/// is for evidence only. The original 24 kHz packets go to the provider.
pub(super) struct SpeechTail {
    vad: Detector,
    frame: [f32; FRAME],
    filled: usize,
    pair: [f32; 2],
    phase: usize,
    last_sound: Option<Instant>,
    heard: Option<Unheard>,
}

impl Default for SpeechTail {
    fn default() -> Self {
        Self {
            vad: Detector::default(),
            frame: [0.; FRAME],
            filled: 0,
            pair: [0.; 2],
            phase: 0,
            last_sound: None,
            heard: None,
        }
    }
}

impl SpeechTail {
    pub(super) fn resolved(&mut self) {
        self.heard = None;
    }

    // A delta accounts for audio already seen. Speech can continue
    // without another Start while the same utterance is still open.
    pub(super) fn transcribed(&mut self) {
        if let Some(tail) = &mut self.heard {
            tail.covered = true;
        }
    }

    pub(super) fn observe(&mut self, bytes: &[u8], audible: bool, pending: bool, now: Instant) {
        // A microphone can disappear before delivering three full frames.
        // Keep a single audible packet after a quiet gap provisional too.
        let resumed = audible
            && self
                .last_sound
                .is_none_or(|last| now.duration_since(last) >= TICK);
        if audible {
            self.last_sound = Some(now);
        }
        let mut start = false;
        let mut voiced = false;
        for &sample in bytes.as_chunks::<2>().0 {
            let x = f32::from(i16::from_le_bytes(sample)) / 32768.;
            if self.phase < 2 {
                self.pair[self.phase] = x;
                self.phase += 1;
                continue;
            }
            // Linear interpolation at source offsets 0, 1.5, 3, 4.5 …
            self.frame[self.filled] = self.pair[0];
            self.frame[self.filled + 1] = (self.pair[1] + x) * 0.5;
            self.phase = 0;
            self.filled += 2;
            if self.filled == FRAME {
                let signal = self.vad.process(&self.frame);
                self.filled = 0;
                start |= signal.event == Event::Start;
                voiced |= signal.voiced_ms > 0;
            }
        }
        if !pending {
            self.resolved();
        } else if resumed || start || (voiced && self.heard.is_some()) {
            let prior = self.heard.get_or_insert(Unheard {
                opened: now,
                last: now,
                covered: false,
            });
            // Words with no tool call can stay in the conversation for
            // minutes. A fully transcribed, quiet turn must not spend the
            // next correction's budget. An unaccounted syllable or a
            // continuous stream of partial results keeps the original cap.
            if prior.covered && now.duration_since(prior.last) >= QUIET + QUIET {
                prior.opened = now;
            }
            prior.last = now;
            prior.covered = false;
        }
    }

    /// Allow a full silence interval to send audioStreamEnd, then one
    /// more for trailing words. A stalled transport cannot keep renewing it.
    pub(super) fn waiting(&self, now: Instant) -> bool {
        self.heard.is_some_and(|tail| {
            !tail.covered && now < (tail.last + QUIET + QUIET).min(tail.opened + LIMIT)
        })
    }

    pub(super) fn unresolved(&self) -> bool {
        self.heard.is_some_and(|tail| !tail.covered)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_syllable_needs_time_for_the_stream_end_and_final_transcript() {
        let mut guard = SpeechTail::default();
        let at = Instant::now();
        guard.observe(&[67, 17], true, false, at);
        guard.observe(&[0; 960], false, true, at + Duration::from_millis(900));
        assert!(!guard.unresolved());
        let late = at + Duration::from_millis(950);
        guard.observe(&[67, 17], true, true, late);
        assert!(guard.waiting(at + QUIET));
        assert!(guard.waiting(late + QUIET));
        assert!(!guard.waiting(late + QUIET + QUIET));
        assert!(guard.unresolved());
        guard.resolved();
        assert!(!guard.waiting(late + QUIET));
        assert!(!guard.unresolved());
    }

    #[test]
    fn a_new_vowel_inside_streaming_noise_survives_odd_packet_lengths() {
        for packet in [1, 7, 240, 479, 480] {
            let mut guard = SpeechTail::default();
            let at = Instant::now();
            guard.observe(&[82, 7], true, false, at);
            let input: Vec<u8> = (0..4_800)
                .flat_map(|i| {
                    let angle = std::f64::consts::TAU * 650. * f64::from(i) / 24_000.;
                    #[allow(clippy::cast_possible_truncation)]
                    let sample = (angle.sin() * 5000.) as i16;
                    sample.to_le_bytes()
                })
                .collect();
            for bytes in input.chunks(packet * 2) {
                guard.observe(bytes, true, true, at + Duration::from_millis(40));
            }
            assert!(guard.waiting(at + QUIET));
            assert_eq!(guard.filled, 0);
            assert_eq!(guard.phase, 1);
            guard.resolved();
            assert!(!guard.unresolved());
        }
    }

    #[test]
    fn a_partial_delta_cannot_certify_the_rest_of_an_open_vowel() {
        let frame: Vec<u8> = (0..480)
            .flat_map(|i| {
                let angle = std::f64::consts::TAU * 650. * f64::from(i) / 24_000.;
                #[allow(clippy::cast_possible_truncation)]
                let sample = (angle.sin() * 5000.) as i16;
                sample.to_le_bytes()
            })
            .collect();
        let mut guard = SpeechTail::default();
        let begin = Instant::now();
        for i in 0..3 {
            guard.observe(&frame, true, true, begin + Duration::from_millis(20 * i));
        }
        assert!(guard.unresolved());
        guard.transcribed();
        assert!(!guard.unresolved());
        for i in 3..23 {
            guard.observe(&frame, true, true, begin + Duration::from_millis(20 * i));
        }
        assert!(guard.waiting(begin + QUIET + QUIET));
        assert!(!guard.waiting(begin + QUIET + QUIET + Duration::from_millis(440)));
        assert!(guard.unresolved());
        guard.transcribed();
        for i in 23..53 {
            guard.observe(
                &[0; 960],
                false,
                true,
                begin + Duration::from_millis(20 * i),
            );
        }
        assert!(!guard.unresolved());
    }

    #[test]
    fn a_completed_exchange_cannot_exhaust_the_next_corrections_wait() {
        let mut guard = SpeechTail::default();
        let at = Instant::now();
        let ms = |offset| at + Duration::from_millis(offset);
        // The first turn produced words without invoking a function.
        guard.observe(&[12, 24], true, false, at);
        guard.transcribed();
        guard.observe(&[12, 24], true, true, ms(500));
        guard.transcribed();
        assert!(!guard.unresolved());

        // Much later a new request, a proposal and then a correction.
        guard.observe(&[12, 24], true, true, ms(21_000));
        guard.transcribed();
        guard.observe(&[12, 24], true, true, ms(21_800));
        assert!(guard.waiting(ms(22_100)));
        assert!(guard.waiting(ms(23_799)));
        assert!(!guard.waiting(ms(23_800)));
        assert!(guard.unresolved());
        guard.transcribed();
        assert!(!guard.unresolved());
    }

    #[test]
    fn partial_transcripts_and_a_stalled_unheard_tail_cannot_renew_the_cap() {
        for partials in [true, false] {
            let mut guard = SpeechTail::default();
            let at = Instant::now();
            guard.observe(&[12, 24], true, true, at);
            if partials {
                for i in 1..20 {
                    guard.transcribed();
                    guard.observe(&[12, 24], true, true, at + Duration::from_secs(i));
                }
            }
            guard.observe(&[12, 24], true, true, at + LIMIT);
            assert!(guard.unresolved());
            assert!(!guard.waiting(at + LIMIT));
        }
    }

    #[test]
    fn a_microphone_timer_has_a_limit_even_when_another_onset_arrives() {
        let mut guard = SpeechTail::default();
        let at = Instant::now();
        for i in 0..20 {
            guard.observe(&[12, 24], true, true, at + Duration::from_secs(i));
        }
        assert!(!guard.waiting(at + LIMIT));
        assert!(guard.unresolved());
        guard.observe(&[12, 24], true, false, at + LIMIT);
        assert!(!guard.unresolved());
    }
}
