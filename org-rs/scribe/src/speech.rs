//! Finds where somebody speaks. An engine that is given silence makes words up for it, so it is
//! given none.
use crate::server::Window;
use crate::PER_MS;
use earshot::{segments, SegmenterOptions};
use std::ops::Range;

/// Whoever is silent for this long has said something, and says something else next.
const PAUSE_MS: i64 = 1_000;
/// What is left around the words, so that none loses its beginning.
const MARGIN_MS: i64 = 200;
/// Sound of which nothing is missing in between, though the clocks were not quite even.
const EVEN_MS: i64 = 40;
/// How long a voice is to be there, in steps of 16 milliseconds and with what is added at its ends.
/// At the beginning of a recording mere noise is taken for a voice for a moment. No word is as
/// short as that.
const SHORTEST: u16 = 20;
/// How much is looked at at once. Nobody speaks for so long without a pause.
const LOOK_MS: i64 = 300_000;

/// Something that somebody said, from one pause to the next.
#[derive(Debug, Clone, PartialEq)]
pub struct Clip {
    pub start_ms: i64,
    pub samples: Vec<i16>,
}

fn length_ms(samples: &[i16]) -> i64 {
    samples.len() as i64 / PER_MS
}

fn samples_in(ms: i64) -> usize {
    usize::try_from(ms * PER_MS).unwrap_or_default()
}

impl Clip {
    pub fn end_ms(&self) -> i64 {
        self.start_ms + length_ms(&self.samples)
    }
}

/// Cuts what one person was heard to say into clips, as it is read.
#[derive(Default)]
pub struct Cutter {
    start_ms: i64,
    samples: Vec<i16>,
}

impl Cutter {
    /// Adds what was heard from `start_ms` on, which is later than everything before it.
    pub fn add(&mut self, start_ms: i64, samples: &[i16]) -> Vec<Clip> {
        let mut clips = Vec::new();
        let missing_ms = start_ms - self.start_ms - length_ms(&self.samples);
        if self.samples.is_empty() || !(-EVEN_MS..PAUSE_MS).contains(&missing_ms) {
            clips = self.finish();
            self.start_ms = start_ms;
        } else if missing_ms > EVEN_MS {
            // An engine knows a sentence with a hole in it better than two pieces of one.
            let whole = self.samples.len() + samples_in(missing_ms);
            self.samples.resize(whole, 0);
        }
        self.samples.extend_from_slice(samples);
        if length_ms(&self.samples) >= LOOK_MS {
            clips.extend(self.cut(false));
        }
        clips
    }

    /// Nothing comes after it.
    pub fn finish(&mut self) -> Vec<Clip> {
        self.cut(true)
    }

    fn cut(&mut self, is_all: bool) -> Vec<Clip> {
        let samples = std::mem::take(&mut self.samples);
        let start_ms = self.start_ms;
        let margin = samples_in(MARGIN_MS);
        let mut said = spoken(&samples);
        let mut done = samples.len();
        if !is_all {
            // The last words may go on in what comes next, and what is just beginning is not
            // heard as words yet.
            done = done.saturating_sub(margin);
            let pause = samples_in(PAUSE_MS);
            if let Some(last) = said.pop_if(|last| samples.len() - last.end < pause) {
                let begins = last.start.saturating_sub(margin);
                if begins == 0 {
                    said.push(last);
                    done = samples.len();
                } else {
                    done = begins;
                }
            }
            self.start_ms = start_ms + done as i64 / PER_MS;
            self.samples = samples[done..].to_vec();
        }
        let clip = |words: Range<usize>| {
            let start = words.start.saturating_sub(margin);
            let end = (words.end + margin).min(done.max(words.end));
            Clip {
                start_ms: start_ms + start as i64 / PER_MS,
                samples: samples[start..end].to_vec(),
            }
        };
        said.into_iter().map(clip).collect()
    }
}

/// Where there are words, with those joined that no pause separates.
fn spoken(samples: &[i16]) -> Vec<Range<usize>> {
    let mut said: Vec<Range<usize>> = Vec::new();
    let options = SegmenterOptions::default().with_min_duration(SHORTEST);
    for voice in segments(samples, &options) {
        let voice = voice.as_sample_range();
        match said.last_mut() {
            Some(last) if voice.start < last.end + samples_in(PAUSE_MS) => last.end = voice.end,
            _ => said.push(voice),
        }
    }
    said
}

/// The part of `samples`, which were heard from `start_ms` on, that falls into this time.
pub fn within(start_ms: i64, samples: &[i16], window: Window) -> (i64, &[i16]) {
    let end_ms = window.end_ms.unwrap_or(i64::MAX);
    let place = |ms: i64| samples_in((ms - start_ms).clamp(0, length_ms(samples)));
    let range = place(window.start_ms)..place(end_ms.max(window.start_ms));
    (start_ms.max(window.start_ms), &samples[range])
}

#[cfg(test)]
mod tests;
