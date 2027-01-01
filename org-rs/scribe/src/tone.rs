//! Tones, a sound that is easy to make, and easy to find again in what somebody hears, and noise.
use crate::RATE;
use std::f32::consts::TAU;

/// An endless tone. `loudness` is 1 for as loud as it can be.
#[derive(Debug, Clone)]
pub struct Tone {
    turn: f32,
    step: f32,
    height: f32,
}

impl Tone {
    pub fn new(hz: f32, loudness: f32) -> Self {
        Self {
            turn: 0.0,
            step: hz / RATE as f32,
            height: loudness * f32::from(i16::MAX),
        }
    }
}

impl Iterator for Tone {
    type Item = i16;

    fn next(&mut self) -> Option<i16> {
        let sample = (self.turn * TAU).sin() * self.height;
        self.turn = (self.turn + self.step).fract();
        Some(sample as i16)
    }
}

/// An endless noise, as of a room in which nobody speaks. Each `seed` makes another one.
#[derive(Debug, Clone)]
pub struct Noise {
    state: u32,
    loudness: f32,
}

impl Noise {
    pub fn new(seed: u32, loudness: f32) -> Self {
        Self {
            state: seed,
            loudness,
        }
    }
}

impl Iterator for Noise {
    type Item = i16;

    fn next(&mut self) -> Option<i16> {
        let state = self.state.wrapping_mul(1_664_525);
        self.state = state.wrapping_add(1_013_904_223);
        let sample = (self.state >> 16) as f32 + f32::from(i16::MIN);
        Some((sample * self.loudness) as i16)
    }
}

/// How loud the tone `hz` is in these samples, on the same scale.
pub fn loudness(samples: &[i16], hz: f32) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let step = TAU * hz / RATE as f32;
    let (mut along, mut across) = (0.0, 0.0);
    for (place, sample) in samples.iter().enumerate() {
        let sample = f32::from(*sample) / f32::from(i16::MAX);
        let angle = (step * place as f32) % TAU;
        along += sample * angle.cos();
        across += sample * angle.sin();
    }
    2.0 * f32::hypot(along, across) / samples.len() as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tone_is_found_and_another_is_not() {
        let both = Tone::new(440.0, 0.2).zip(Tone::new(660.0, 0.05));
        let both: Vec<i16> = both.map(|(one, other)| one + other).take(3_200).collect();
        assert!((loudness(&both, 440.0) - 0.2).abs() < 0.01);
        assert!((loudness(&both, 660.0) - 0.05).abs() < 0.01);
        assert!(loudness(&both, 550.0) < 0.01);
        assert_eq!(loudness(&[], 440.0), 0.0);
    }
}
