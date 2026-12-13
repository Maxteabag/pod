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
mod tests;
