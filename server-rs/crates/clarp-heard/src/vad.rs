//! Per-stream, allocation-free acoustic evidence. Speech in a radio broadcast is
//! still speech. This detector cannot identify a speaker or authorize delivery.
//! Inputs are consecutive 20 ms frames of normalized 16 kHz mono samples.

/// Samples in one 20 ms frame.
pub const FRAME: usize = 320;

#[derive(Default, Clone, Copy)]
struct Filter {
    s1: f32,
    s2: f32,
}

impl Filter {
    fn step(&mut self, x: f32, b0: f32, b1: f32, a1: f32, a2: f32) -> f32 {
        let y = b0 * x + self.s1;
        self.s1 = b1 * x - a1 * y + self.s2;
        self.s2 = b0 * x - a2 * y;
        y
    }
}

#[derive(Default)]
struct SpeechBand {
    high: Filter,
    high2: Filter,
    low: Filter,
}

impl SpeechBand {
    // An 8 kHz source loses much of the high-frequency evidence for wind.
    // Check that periodicity also survives above 740 Hz on these routes.
    fn upper(&mut self, x: f32) -> f32 {
        let y = self
            .high
            .step(x, 0.68299896, -1.3659979, -1.5150821, 0.581385);
        let y = self.high2.step(y, 1.0, -2.0, -1.7268047, 0.80237305);
        self.low
            .step(y, 0.22711796, 0.45423594, -0.2766646, 0.18513647)
    }

    fn sample(&mut self, x: f32) -> f32 {
        // Fourth-order 300 Hz high pass rejects rumble before the 3400 Hz low pass.
        let y = self
            .high
            .step(x, 0.8572461, -1.7144922, -1.7915877, 0.8040928);
        let y = self.high2.step(y, 1.0, -2.0, -1.9006466, 0.91391295);
        self.low
            .step(y, 0.22711796, 0.45423594, -0.2766646, 0.18513647)
    }
}

/// Optional reference for streams that supply synchronous loudspeaker PCM.
/// Match 40 ms of speech over 0–200 ms of path delay at 4 kHz. A match
/// blocks acoustic claims. It never opens a route closed by output policy.
pub struct PlaybackReference {
    mic: [f32; 160],
    playback: [f32; 960],
    mic_band: ReferenceBand,
    far_band: ReferenceBand,
    coupling: Filter,
    seen_playback: bool,
}

#[derive(Default)]
struct ReferenceBand {
    high: Filter,
    low: Filter,
}

impl ReferenceBand {
    fn sample(&mut self, x: f32) -> f32 {
        let y = self.high.cut_bass(x);
        self.low
            .step(y, 0.06745527, 0.13491055, -1.1429805, 0.4128016)
    }
}

impl Filter {
    fn cut_bass(&mut self, x: f32) -> f32 {
        self.step(x, 0.94073737, -1.8814747, -1.8779595, 0.88498986)
    }
}

impl Default for PlaybackReference {
    fn default() -> Self {
        Self {
            mic: [0.0; 160],
            playback: [0.0; 960],
            mic_band: ReferenceBand::default(),
            far_band: ReferenceBand::default(),
            coupling: Filter::default(),
            seen_playback: false,
        }
    }
}

fn normalized(x: f32) -> f32 {
    if x.is_finite() {
        x.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

impl PlaybackReference {
    /// Advance both histories even on silent frames. Reset together with the
    /// detector on route changes. Never substitute mic audio for missing PCM.
    pub fn matches(&mut self, mic: &[f32; FRAME], far: &[f32; FRAME]) -> bool {
        self.seen_playback |= far.iter().any(|&sample| normalized(sample) != 0.0);
        self.mic.copy_within(80.., 0);
        self.playback.copy_within(80.., 0);
        for i in 0..FRAME {
            let a = self.mic_band.sample(normalized(mic[i]));
            let b = if self.seen_playback {
                self.far_band
                    .sample(self.coupling.cut_bass(normalized(far[i])))
            } else {
                0.0
            };
            if i % 4 == 3 {
                self.mic[80 + i / 4] = a;
                self.playback[880 + i / 4] = b;
            }
        }
        if !self.seen_playback {
            return false;
        }
        let energy: f32 = self.mic.iter().map(|v| v * v).sum();
        if energy < 1e-7 {
            return false;
        }
        // Adjacent delays share the microphone sample. Keep a separate
        // accumulator per delay so the sample summation order is unchanged.
        for base in (0..800).step_by(16) {
            let mut dots = [0.0; 16];
            let mut powers = [0.0; 16];
            for (i, &a) in self.mic.iter().enumerate() {
                let frame = &self.playback[base + i..base + i + 16];
                for j in 0..16 {
                    dots[j] += a * frame[j];
                    powers[j] += frame[j] * frame[j];
                }
            }
            if (0..16).any(|j| powers[j] > 1e-7 && dots[j] * dots[j] >= 0.4 * energy * powers[j]) {
                return true;
            }
        }
        let (mut dot, mut power) = (0.0, 0.0);
        for (&a, &b) in self.mic.iter().zip(&self.playback[800..]) {
            dot += a * b;
            power += b * b;
        }
        power > 1e-7 && dot * dot >= 0.4 * energy * power
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Event {
    None,
    Start,
    End,
}

#[derive(Debug, Clone, Copy)]
pub struct Evidence {
    pub event: Event,
    pub power: f32,
    pub fraction: f32,
    pub periodicity: f32,
    pub contrast: f32,
    pub speaking: bool,
    /// Continuous voiced time before the extra playback checks. During
    /// hangover this is zero even though the detector remains active.
    pub voiced_ms: u16,
    /// Consecutive evidence eligible for a shorter playback wait.
    /// Neither hangover nor a low, sustained tone earns credit.
    pub confirmed_ms: u16,
}

#[derive(Clone, Copy)]
enum State {
    Quiet(u8),
    Speaking(u8),
}

/// A detector belongs to one capture generation. Replace it on discontinuity.
pub struct Detector {
    band: SpeechBand,
    upper: Option<(SpeechBand, [f32; FRAME])>,
    history: [f32; FRAME],
    floor: f32,
    powers: [f32; 12],
    slopes: [f32; 12],
    harmonic: u8,
    vowel: u8,
    observed: u8,
    previous_pitch: f32,
    raw_silence: u8,
    suppressed: bool,
    state: State,
    recent_band: u8,
    diffuse_frames: u8,
    texture: u8,
    pitched: u8,
    recent_voice: u8,
    confirmed_ms: u16,
}

impl Default for Detector {
    fn default() -> Self {
        Self {
            band: SpeechBand::default(),
            upper: None,
            history: [0.0; FRAME],
            floor: 1e-6,
            powers: [-1.0; 12],
            slopes: [0.0; 12],
            harmonic: 0,
            vowel: 0,
            observed: 0,
            previous_pitch: 0.,
            raw_silence: 0,
            suppressed: false,
            state: State::Quiet(0),
            recent_band: 0,
            diffuse_frames: 0,
            texture: 0,
            pitched: 0,
            recent_voice: 0,
            confirmed_ms: 0,
        }
    }
}

impl Detector {
    /// For input resampled from a narrowband (8 kHz) source. The frame
    /// rate here remains 16 kHz, irrespective of hardware rate.
    pub fn narrowband() -> Self {
        Self {
            upper: Some((SpeechBand::default(), [0.0; FRAME])),
            ..Self::default()
        }
    }

    /// Coupled playback is a hard barrier, even with reported echo cancellation.
    /// No samples from the barrier carry over into later pitch or attack evidence.
    pub fn suppress(&mut self) -> Event {
        let active = matches!(self.state, State::Speaking(_));
        *self = if self.upper.is_some() {
            Self::narrowband()
        } else {
            Self::default()
        };
        if active { Event::End } else { Event::None }
    }

    pub fn process(&mut self, samples: &[f32; FRAME]) -> Evidence {
        self.process_frame(samples, false)
    }

    pub fn process_with_playback(
        &mut self,
        samples: &[f32; FRAME],
        playback: &[f32; FRAME],
        reference: &mut PlaybackReference,
    ) -> Evidence {
        self.process_frame(samples, reference.matches(samples, playback))
    }

    fn process_frame(&mut self, samples: &[f32; FRAME], echo: bool) -> Evidence {
        let mut total = 0.0;
        let mut sum = 0.0;
        let mut quarter = [0.0; 4];
        let mut last = (0.0, 0.0);
        let (mut raw_diff, mut band_diff) = (0.0, 0.0);
        let (mut last_step, mut curvature) = (0.0, 0.0);
        self.history.copy_within(FRAME / 2.., 0);
        for (i, &x) in samples.iter().enumerate() {
            let x = normalized(x);
            total += x * x;
            let y = self.band.sample(x);
            sum += y * y;
            quarter[i / 80] += y * y;
            if i > 0 {
                raw_diff += (x - last.0) * (x - last.0);
                let step = y - last.1;
                band_diff += step * step;
                if i > 1 {
                    curvature += (step - last_step) * (step - last_step);
                }
                last_step = step;
            }
            last = (x, y);
            if i % 2 == 1 {
                self.history[FRAME / 2 + i / 2] = y;
            }
        }
        let upper = self.upper.as_mut().map(|(filter, history)| {
            history.copy_within(FRAME / 2.., 0);
            for (i, &sample) in samples.iter().enumerate() {
                let y = filter.upper(normalized(sample));
                if i % 2 == 1 {
                    history[FRAME / 2 + i / 2] = y;
                }
            }
            Self::periodicity(history)
        });
        let power = sum / FRAME as f32;
        let fraction = sum / total.max(1e-10);
        let contrast = power / self.floor;
        let periodicity = if power > 1e-7 {
            Self::periodicity(&self.history)
        } else {
            0.0
        };
        // Require energy throughout the frame (a click tends to occupy just
        // one quarter). The first differences expose rumble and broadband
        // gusts. Allow extra high-frequency energy for strongly voiced speech.
        let eligible = !echo
            && quarter.iter().all(|&v| v > 0.001 * sum)
            && band_diff > 0.032 * sum
            && (raw_diff < 0.58 * sum
                || (periodicity > 0.55 && fraction > 0.35 && raw_diff < 2.5 * sum));
        let above_motor = band_diff > 0.055 * sum;
        let strong = eligible
            && power > 1e-6
            && periodicity > 0.33
            && contrast > 1.4
            && upper.map_or(fraction > 0.28, |p| {
                fraction > 0.22
                    && (fraction >= 0.85 || p >= 0.43 || (periodicity > 0.7 && above_motor))
            });
        let weak = eligible
            && power > 5e-7
            && fraction > 0.22
            && periodicity > 0.30
            && contrast > 1.2
            && upper.is_none_or(|p| {
                fraction >= 0.85 || p >= 0.344 || (periodicity > 0.64 && above_motor)
            });
        // Steady low harmonics can survive both pitch and rumble checks.
        // Defer just the decision edge. Keep the accumulated evidence so
        // a later vowel can still trigger on its own frame.
        let slope = band_diff / sum.max(1e-10);
        if self.powers[0] < 0.0 {
            self.powers.fill(power);
            self.slopes.fill(slope);
        }
        self.slopes.rotate_left(1);
        self.slopes[11] = slope;
        self.powers.rotate_left(1);
        self.powers[11] = power;
        let maximum = self.powers[6..].iter().fold(0_f32, |a, b| a.max(*b));
        let minimum = self.powers[6..].iter().fold(f32::MAX, |a, b| a.min(*b));
        let low = minimum.min(self.powers[4]).min(self.powers[5]);
        let changing = maximum.max(self.powers[4]).max(self.powers[5]) > 4.0 * low;
        let varying = maximum > 1.4 * minimum || fraction > 0.8 || band_diff > 0.09 * sum;
        // Hiss and gusts can produce accidental pitch peaks. High energy
        // outside the speech band or sharp changes in its first differences
        // are grounds to defer an onset for as long as all three frames
        // show poor pitch coherence. An 8 kHz input lacks the comparison band.
        let diffuse = self.upper.is_none()
            && !echo
            && ((periodicity < 0.75 && raw_diff > 5.0 * band_diff)
                || (periodicity < 0.6 && curvature > 0.7 * band_diff));
        self.diffuse_frames = if diffuse {
            (self.diffuse_frames + 1).min(3)
        } else {
            0
        };
        // Moving air can hold a weak pitch through an entire drive. A
        // voiced peak or an upper harmonic within the last 160 ms allows
        // entry. Silence and matching speaker output supply no evidence.
        let distinct = periodicity >= 0.8
            || band_diff >= 0.12 * sum
            || (band_diff > 1e-10 && curvature >= 0.5 * band_diff);
        self.texture = if !echo && sum > 1e-10 && distinct {
            8
        } else {
            self.texture.saturating_sub(1)
        };
        // A quiet low vowel can still stand out above a steady noise
        // bed. Allow 6 dB of level movement with a correlated frame.
        self.pitched = if !echo && periodicity >= 0.65 {
            8
        } else {
            self.pitched.saturating_sub(1)
        };
        // A fast onset can precede clear pitch in wind or during overlap.
        // An energy rise concentrated in the band, a decaying harmonic
        // or a sharp upper consonant can complete the attack. Such frames
        // by themselves cannot prolong a weak pitch during hangover.
        let fresh = raw_diff < band_diff
            || (power > 3.0 * low && slope < 0.055)
            || (power > 4.0 * low && raw_diff < 1.25 * band_diff)
            || (band_diff > 0.08 * sum && curvature > 0.30 * band_diff);
        // Road hiss can sit almost entirely inside the voice band. Defer
        // high, stationary spectra until a harmonic, a threefold power change
        // or a change of spectral shape breaks that steady background.
        self.harmonic = if !echo && periodicity >= 0.7 {
            12
        } else {
            self.harmonic.saturating_sub(1)
        };
        let valley = self.slopes.iter().copied().fold(f32::MAX, f32::min);
        let peak = self.slopes.iter().copied().fold(0.0, f32::max);
        let floor = self.powers.iter().copied().fold(f32::MAX, f32::min);
        let ceiling = self.powers.iter().copied().fold(0.0, f32::max);
        let steady =
            valley >= 0.10 && self.harmonic == 0 && ceiling < 3.0 * floor && peak < 2.0 * valley;
        let clear = self.diffuse_frames < 3 && !steady;
        let plausible =
            self.upper.is_some() || (clear && (self.texture > 0 || (changing && self.pitched > 0)));
        // A moving low vowel can arrive just as the gust ends.
        let onset = plausible || (clear && fresh) || (changing && slope < 0.055);
        // A motor can be strongly periodic throughout the whole window.
        // Veto low steady tones only after observing a full history.
        // A falling pitch score releases the veto at the first mixed frame.
        // A playback match is not independent evidence of a cabin motor.
        // Require a full uncorrelated window after the reference diverges.
        self.observed = if echo { 0 } else { (self.observed + 1).min(12) };
        let motor = self.upper.is_none()
            && self.observed == 12
            && slope < 0.12
            && ceiling <= 6.0 * floor
            && self.previous_pitch - periodicity <= 0.10
            && periodicity >= 0.55
            && peak - valley < 0.30 * valley.max(0.04);
        self.previous_pitch = periodicity;
        // Closing on a sustained background must not repeatedly reopen
        // on that same sound. Re-arm after quiet or a clear new vowel.
        self.vowel = if !echo && periodicity > 0.8 {
            8
        } else {
            self.vowel.saturating_sub(1)
        };
        self.raw_silence = if weak {
            0
        } else {
            (self.raw_silence + 1).min(24)
        };
        if self.raw_silence == 24 || self.vowel > 0 {
            self.suppressed = false;
        }
        // Never let a weak residual pitch hold a stream indefinitely.
        // Preserve the ordinary hangover after this evidence runs out.
        self.recent_voice = if plausible {
            48
        } else {
            self.recent_voice.saturating_sub(1)
        };
        // Count the onset frames while the attack is still accumulating.
        // They can only earn pause credit after admission.
        let continuing = weak && (self.recent_voice > 0 || matches!(self.state, State::Quiet(_)));
        let event = self.transition(
            strong,
            continuing,
            !self.suppressed && !motor && onset && (varying || self.upper.is_some()),
        );
        if event == Event::End {
            self.suppressed = self.raw_silence < 24;
        }
        // A two-note horn can be more periodic than a vowel. To adjust a
        // playback wait, require some higher-frequency energy within 60 ms.
        // This does not change either speech edge.
        // Telephone filtering can leave a low vowel with the same slope
        // as a horn. Its periodic upper harmonics can still carry 10% of
        // the energy. The upper history samples every other input.
        let upper_voice = upper.is_some_and(|p| p >= 0.8)
            && self.upper.as_ref().is_some_and(|(_, samples)| {
                samples[FRAME / 2..].iter().map(|x| x * x).sum::<f32>() > 0.05 * sum
            });
        self.recent_band = if !echo && power > 1e-7 && (band_diff > 0.045 * sum || upper_voice) {
            3
        } else {
            self.recent_band.saturating_sub(1)
        };
        self.confirmed_ms = if continuing {
            (self.confirmed_ms + 20).min(200)
        } else {
            0
        };
        // Fall quickly in gaps, follow rising background slowly and cap the
        // influence of impulses. Avoid learning vowels as cabin noise.
        let alpha = if power < self.floor {
            0.14
        } else if weak {
            0.001
        } else {
            0.06
        };
        self.floor = (self.floor + alpha * (power.min(5.0 * self.floor) - self.floor)).max(1e-7);
        let speaking = matches!(self.state, State::Speaking(_));
        let voiced_ms = if speaking { self.confirmed_ms } else { 0 };
        Evidence {
            event,
            power,
            fraction,
            periodicity,
            contrast,
            speaking,
            voiced_ms,
            confirmed_ms: if self.recent_band > 0 { voiced_ms } else { 0 },
        }
    }

    // Normalized autocorrelation at 8 kHz. Use a constant 20 ms window for all
    // lags so longer lags cannot win merely because they have fewer samples.
    fn periodicity(history: &[f32; FRAME]) -> f32 {
        // Vectorize across lags, never across the samples of one sum.
        // The 81 lanes cover delays of 100 through 20 samples in order.
        let mut corr = [0_f32; 81];
        let mut energy = [0_f32; 81];
        for i in FRAME / 2..FRAME {
            let a = history[i];
            let delayed = &history[i - 100..=i - 20];
            for j in 0..81 {
                let b = delayed[j];
                corr[j] += a * b;
                energy[j] += a * a + b * b;
            }
        }
        (0..81)
            .map(|j| 2.0 * corr[j] / energy[j].max(1e-10))
            .fold(0_f32, f32::max)
    }

    fn transition(&mut self, strong: bool, weak: bool, can_start: bool) -> Event {
        match self.state {
            State::Quiet(n) if strong && n >= 2 && can_start => {
                self.state = State::Speaking(0);
                Event::Start
            }
            State::Quiet(n) => {
                self.state = State::Quiet(if strong {
                    (n + 1).min(2)
                } else {
                    n.saturating_sub(1)
                });
                Event::None
            }
            State::Speaking(n) if !weak && n >= 23 => {
                self.state = State::Quiet(0);
                Event::End
            }
            State::Speaking(n) => {
                self.state = State::Speaking(if weak { 0 } else { n + 1 });
                Event::None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(hz: f32) -> [f32; FRAME] {
        std::array::from_fn(|i| (std::f32::consts::TAU * hz * i as f32 / 16_000.0).sin() * 0.1)
    }

    #[test]
    fn silent_far_end_preserves_the_preceding_microphone_history() {
        let mut detector = Detector::default();
        let mut reference = PlaybackReference::default();
        let tone = tone(550.0);
        let near = tone.map(|v| v * 2.0);
        for _ in 0..2 {
            detector.process_with_playback(&near, &[0.0; FRAME], &mut reference);
        }
        let step = detector.process_with_playback(&tone, &tone, &mut reference);
        assert_eq!(step.event, Event::Start);
    }

    #[test]
    fn steady_harmonics_cannot_accumulate_an_unbounded_attack() {
        let mut detector = Detector::default();
        let rumble = tone(100.0);
        let harmonic = tone(600.0);
        let motor = std::array::from_fn(|i| rumble[i] + harmonic[i]);
        // More than 255 frames would overflow an unsaturated attack.
        for _ in 0..300 {
            let evidence = detector.process(&motor);
            assert_eq!(evidence.event, Event::None);
            assert!(!evidence.speaking);
        }
        assert_eq!(detector.process(&tone(950.0)).event, Event::Start);
        assert_eq!(detector.suppress(), Event::End);
        for _ in 0..10 {
            assert_eq!(detector.process(&motor).event, Event::None);
        }
    }

    #[test]
    fn correlation_search_matches_the_scalar_formula_including_both_limits() {
        let mut signal = 8191_u32;
        for period in [20, 21, 49, 96, 100] {
            let mut history = [0.0_f32; FRAME];
            // Independent per-period values avoid ties with the shorter lags.
            for i in 0..FRAME {
                signal = signal.wrapping_mul(1664525).wrapping_add(1013904223);
                history[i] = if i < period {
                    signal as f32 / u32::MAX as f32 - 0.5
                } else {
                    history[i - period]
                };
            }
            let mut best = 0.0_f32;
            for lag in 20..=100 {
                let mut corr = 0.0;
                let mut energy = 0.0;
                for i in 160..320 {
                    let (a, b) = (history[i], history[i - lag]);
                    corr += a * b;
                    energy += a * a + b * b;
                }
                best = best.max(2.0 * corr / energy.max(1e-10));
            }
            assert_eq!(Detector::periodicity(&history), best);
            assert!(best > 0.99);
        }
    }

    #[test]
    fn low_motor_click_and_nonfinite_input_do_not_poison_the_next_utterance() {
        let mut detector = Detector::default();
        let mut click = [0.0; FRAME];
        click[95] = 1.0;
        for frame in [
            tone(100.0),
            click,
            [f32::NAN; FRAME],
            [f32::INFINITY; FRAME],
        ] {
            for _ in 0..25 {
                let e = detector.process(&frame);
                assert_eq!(e.event, Event::None);
                assert_eq!(e.confirmed_ms, 0);
                assert!(e.power.is_finite() && e.contrast.is_finite());
            }
        }
        assert!((0..6).any(|_| detector.process(&tone(650.0)).event == Event::Start));
    }

    #[test]
    fn changing_the_gain_of_a_periodic_motor_does_not_supply_a_new_voice() {
        let mut detector = Detector::default();
        let low = tone(100.);
        let high = tone(600.);
        let engine = std::array::from_fn(|i| low[i] + high[i]);
        for _ in 0..48 {
            assert_eq!(detector.process(&engine).event, Event::None);
        }
        let rising = engine.map(|v| 1.5 * v);
        for _ in 0..5 {
            assert_eq!(detector.process(&rising).event, Event::None);
        }
        // Previous attack votes still count at this distinct edge.
        assert_eq!(detector.process(&tone(950.)).event, Event::Start);
    }

    #[test]
    fn a_long_noisy_tail_closes_once_and_rearms_for_the_next_vowel() {
        let mut detector = Detector::default();
        let first = tone(650.0);
        let second = tone(950.0);
        // Two voiced bursts separated by 4.8 s of low-pass air noise.
        // Without a separate release rule it holds one capture throughout.
        let mut rng = 1_u32;
        let (mut a, mut b) = (0.0_f32, 0.0_f32);
        let mut starts = Vec::new();
        let mut stops = Vec::new();
        for i in 0..286 {
            let frame = match i {
                0..6 => first,
                6..246 => std::array::from_fn(|_| {
                    rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let x = ((rng >> 16) as f32 - 32_768.0) / 32_768.0;
                    a = 0.32 * x + 0.68 * a;
                    b = 0.32 * a + 0.68 * b;
                    0.25 * b
                }),
                246..256 => second,
                _ => [0.0; FRAME],
            };
            match detector.process(&frame).event {
                Event::Start => starts.push(i + 1),
                Event::End => stops.push(i + 1),
                Event::None => {}
            }
        }
        assert_eq!(starts, [3, 249]);
        assert!(matches!(stops.as_slice(), [30..=110, 280]));
    }

    #[test]
    fn diffuse_gust_defers_only_the_entry_edge() {
        let mut detector = Detector::default();
        let mut rng = 1_u32;
        for _ in 0..3 {
            let frame = std::array::from_fn(|i| {
                rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let air = ((rng >> 16) as f32 - 32_768.0) / 32_768.0;
                let wave = (std::f32::consts::TAU * 350.0 * i as f32 / 16_000.0).sin();
                0.08 * (wave + 1.1 * air)
            });
            let evidence = detector.process(&frame);
            assert!(evidence.periodicity > 0.55);
            assert_eq!(evidence.event, Event::None);
        }
        assert_eq!(detector.process(&tone(950.0)).event, Event::Start);
    }

    #[test]
    fn release_requires_twenty_four_consecutive_quiet_frames() {
        for mut detector in [Detector::default(), Detector::narrowband()] {
            let voice = tone(650.0);
            let quiet = [0.0; FRAME];
            for i in 1..=12 {
                let expected = if i == 3 { Event::Start } else { Event::None };
                assert_eq!(detector.process(&voice).event, expected);
            }
            for _ in 0..23 {
                let step = detector.process(&quiet);
                assert!(step.speaking && step.event == Event::None && step.confirmed_ms == 0);
            }
            for _ in 0..9 {
                assert_eq!(detector.process(&voice).event, Event::None);
            }
            for _ in 0..23 {
                assert_eq!(detector.process(&quiet).event, Event::None);
            }
            assert_eq!(detector.process(&quiet).event, Event::End);
            assert_eq!(detector.process(&quiet).event, Event::None);
        }
    }

    #[test]
    fn a_low_tone_can_open_speech_without_shortening_the_playback_wait() {
        let mut detector = Detector::default();
        let note = tone(500.0);
        for _ in 0..12 {
            detector.process(&note);
        }
        let low = detector.process(&note);
        assert!(low.speaking && low.periodicity > 0.95);
        assert_eq!(low.voiced_ms, 200);
        assert_eq!(low.confirmed_ms, 0);
        for _ in 0..12 {
            detector.process(&tone(950.0));
        }
        assert_eq!(detector.process(&tone(950.0)).confirmed_ms, 200);
        for _ in 0..6 {
            detector.process(&note);
        }
        let returned = detector.process(&note);
        assert!(returned.speaking);
        assert_eq!(returned.confirmed_ms, 0);
    }

    #[test]
    fn only_narrowband_credit_can_use_an_isolated_upper_harmonic() {
        let (low, overtone) = (tone(400.0), tone(800.0));
        let sound = std::array::from_fn(|i| low[i] + 0.5 * overtone[i]);
        for (mut detector, credit) in [(Detector::default(), 0), (Detector::narrowband(), 200)] {
            for _ in 0..12 {
                detector.process(&sound);
            }
            let evidence = detector.process(&sound);
            assert!(evidence.speaking);
            assert_eq!(evidence.confirmed_ms, credit);
            for _ in 0..6 {
                detector.process(&tone(500.0));
            }
            assert_eq!(detector.process(&tone(500.0)).confirmed_ms, 0);
        }
    }

    #[test]
    fn suppression_discards_pitch_history_and_never_shares_a_floor_between_streams() {
        let mut one = Detector::default();
        let mut other = Detector::default();
        for _ in 0..12 {
            one.process(&tone(650.0));
        }
        assert_eq!(one.process(&tone(650.0)).confirmed_ms, 200);
        assert_eq!(one.suppress(), Event::End);
        assert_eq!(one.suppress(), Event::None);
        for _ in 0..2 {
            let e = one.process(&tone(650.0));
            assert_eq!(e.event, Event::None);
            assert_eq!(e.power, other.process(&tone(650.0)).power);
        }
    }

    #[test]
    fn a_short_pause_does_not_split_but_gets_no_barge_in_credit() {
        let mut detector = Detector::default();
        let vowel = tone(650.0);
        for _ in 0..10 {
            detector.process(&vowel);
        }
        for _ in 0..8 {
            let e = detector.process(&[0.0; FRAME]);
            assert!(e.speaking);
            assert_eq!(e.confirmed_ms, 0);
        }
        assert_eq!(detector.process(&vowel).event, Event::None);
        let mut ends = 0;
        for _ in 0..40 {
            let e = detector.process(&[0.0; FRAME]);
            ends += usize::from(e.event == Event::End);
        }
        assert_eq!(ends, 1);
    }

    #[test]
    fn a_playback_match_cannot_seed_the_motor_veto() {
        for mut detector in [Detector::default(), Detector::narrowband()] {
            let mut reference = PlaybackReference::default();
            let note = tone(650.);
            // The microphone level and tone do not change. Only the
            // independent reference reveals the sound no longer matches.
            for _ in 0..12 {
                let e = detector.process_with_playback(&note, &note, &mut reference);
                assert!(!e.speaking);
                assert_eq!(e.confirmed_ms, 0);
            }
            let other = tone(950.);
            let mut openings = 0;
            for _ in 12..64 {
                let e = detector.process_with_playback(&note, &other, &mut reference);
                openings += usize::from(e.event == Event::Start);
            }
            assert_eq!(openings, 1);
            let mut ends = 0;
            for _ in 64..128 {
                let e = detector.process_with_playback(&[0.; FRAME], &other, &mut reference);
                ends += usize::from(e.event == Event::End);
            }
            assert_eq!(ends, 1);
        }
    }

    #[test]
    fn referenced_playback_is_rejected_and_the_next_near_voice_can_start() {
        let mut detector = Detector::default();
        let mut reference = PlaybackReference::default();
        let far = tone(650.0);
        let near = tone(950.0);
        let silence = [0.0; FRAME];
        for _ in 0..24 {
            let e = detector.process_with_playback(&far, &far, &mut reference);
            assert!(!e.speaking);
            assert_eq!(e.confirmed_ms, 0);
        }
        for _ in 0..20 {
            detector.process_with_playback(&silence, &silence, &mut reference);
        }
        assert!((0..10).any(|_| {
            detector
                .process_with_playback(&near, &silence, &mut reference)
                .event
                == Event::Start
        }));
    }

    #[test]
    fn narrowband_profile_survives_a_route_barrier_and_discarded_pitch_does_not() {
        let mut detector = Detector::narrowband();
        for _ in 0..2 {
            for _ in 0..10 {
                assert_eq!(detector.process(&tone(100.0)).event, Event::None);
            }
            for _ in 0..10 {
                detector.process(&tone(900.0));
            }
            assert_eq!(detector.suppress(), Event::End);
            assert!(detector.upper.is_some());
            assert_eq!(detector.process(&[0.0; FRAME]).confirmed_ms, 0);
        }
    }
}
