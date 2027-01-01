//! Finds where somebody speaks. An engine that is given silence makes words up for it, so it is
//! given none.
use crate::server::{Span, Window};
use crate::PER_MS;
use earshot::{segments, Segment, SegmenterOptions, FRAME_SIZE};
use std::ops::Range;

/// Whoever is silent for this long has said something, and says something else next.
const PAUSE_MS: i64 = 1_000;
/// What is left around the words, so that none loses its beginning.
const MARGIN_MS: i64 = 200;
/// Sound of which nothing is missing in between, though the clocks were not quite even.
const EVEN_MS: i64 = 40;
/// How far the sound may have been ahead of the clock when that was set right. It goes on where it
/// was all the same, and the words after that have a time which is this much late. What begins
/// earlier still is another recording of the same time.
const AHEAD_MS: i64 = 500;
/// How long a voice is to be there, in steps of 16 milliseconds and with what is added at its ends.
/// No word is shorter than that.
const SHORTEST: u16 = 20;
/// For how long one has to hear a room to know it.
const ROOM_MS: i64 = 2_000;
/// What is not louder than this is silence, where 32,767 is as loud as it can be.
const SILENCE: i64 = 32;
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
        if self.samples.is_empty() || !(-AHEAD_MS..PAUSE_MS).contains(&missing_ms) {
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

/// Where there are words, with those joined that no pause separates. Where one of them is a voice
/// for sure, the others stay with it.
fn spoken(samples: &[i16]) -> Vec<Range<usize>> {
    let options = SegmenterOptions::default().with_min_duration(SHORTEST);
    let voices: Vec<_> = segments(samples, &options).collect();
    if voices.is_empty() {
        return Vec::new();
    }
    let sure = sure(samples);
    let is_sure = |voice: &Segment| sure[voice.as_frame_range()].contains(&true);
    voices
        .chunk_by(|one, next| next.start_sample() < one.end_sample() + samples_in(PAUSE_MS))
        .filter(|words| words.iter().any(is_sure))
        .map(|words| words[0].start_sample()..words[words.len() - 1].end_sample())
        .collect()
}

/// Of each step, whether it is in a voice for one who knows the room and hears no silence. Noise
/// that begins all at once is taken for a voice: at the beginning of a recording, after each moment
/// in which nothing arrived and the library played silence, and when a microphone is turned on
/// again. So silence is left out here, and the first sound after a pause is heard twice.
fn sure(samples: &[i16]) -> Vec<bool> {
    let (steps, _) = samples.as_chunks::<FRAME_SIZE>();
    let mut sure = vec![false; steps.len()];
    let sound: Vec<usize> = (0..steps.len())
        .filter(|place| !is_silent(&steps[*place]))
        .collect();
    let mut next = &sound[..];
    for part in sound.chunk_by(|one, next| next - one < samples_in(PAUSE_MS) / FRAME_SIZE) {
        let room = &next[..next.len().min(samples_in(ROOM_MS) / FRAME_SIZE)];
        next = &next[part.len()..];
        let heard = room.iter().chain(part).flat_map(|place| steps[*place]);
        let heard: Vec<i16> = heard.collect();
        for voice in segments(&heard[..], &SegmenterOptions::default()) {
            for place in voice.start_frame().max(room.len())..voice.end_frame() {
                sure[part[place - room.len()]] = true;
            }
        }
    }
    sure
}

fn is_silent(step: &[i16]) -> bool {
    let power: i64 = step.iter().map(|one| i64::from(*one).pow(2)).sum();
    power <= SILENCE.pow(2) * step.len() as i64
}

/// The part of `samples`, which were heard from `start_ms` on, that falls into this time.
pub fn within(start_ms: i64, samples: &[i16], window: Window) -> (i64, &[i16]) {
    let end_ms = window.end_ms.unwrap_or(i64::MAX);
    let place = |ms: i64| samples_in((ms - start_ms).clamp(0, length_ms(samples)));
    let range = place(window.start_ms)..place(end_ms.max(window.start_ms));
    (start_ms.max(window.start_ms), &samples[range])
}

/// What is left of these times without those in which somebody was not heard, which are in order.
/// What they said before such a time and after it is not one sentence, and the scraps in between are
/// no words. An engine would make some up.
pub fn without(away: &[Span], windows: &[Window]) -> Vec<Window> {
    let mut parts = Vec::new();
    for window in windows {
        let mut start_ms = window.start_ms;
        let ends = |at_ms: i64| window.end_ms.is_some_and(|end_ms| end_ms <= at_ms);
        for span in away.iter().filter(|span| !ends(span.start_ms)) {
            if start_ms < span.start_ms {
                parts.push(Window {
                    start_ms,
                    end_ms: Some(span.start_ms),
                });
            }
            start_ms = start_ms.max(span.end_ms);
        }
        if !ends(start_ms) {
            parts.push(Window {
                start_ms,
                ..*window
            });
        }
    }
    parts
}

#[cfg(test)]
mod tests;
