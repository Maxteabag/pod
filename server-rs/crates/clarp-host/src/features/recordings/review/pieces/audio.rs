//! A file stays encoded in memory. Decode only a window and its context at a time.
//! 20 ms frames match the Host speech detector. A pause, never a voice label,
//! determines the boundary. Each side owns a disjoint interval of the timeline.
use super::{Audio, Window};
use bytes::Bytes;
use clarp_heard::vad::{Detector, FRAME};
use std::io::{Cursor, ErrorKind};
use symphonia::core::{
    audio::SampleBuffer, errors::Error, formats::FormatOptions, io::MediaSourceStream, probe::Hint,
};

const FRAME_MS: u64 = 20;
const RATE: u64 = 16_000;
const CORE: usize = 1340; // 26.8 seconds plus up to 0.54 s of context at each end.
const PAD: usize = 27;
const PAUSE: usize = 8;

#[derive(Default)]
pub(super) struct Track {
    detector: Detector,
    samples: Vec<i16>,
    activity: Vec<bool>,
    quiet: Vec<bool>,
    offset: u64,
    left: usize,
    silent: bool,
}

impl Track {
    pub(super) fn push(
        &mut self,
        frame: &[i16; FRAME],
        send: &mut impl FnMut(Audio) -> bool,
    ) -> bool {
        self.samples.extend_from_slice(frame);
        // Long digital silence needs no signal analysis. Reset once at
        // the transition so the next voice starts with a clean history.
        let silent = frame == &[0; FRAME];
        self.quiet
            .push(silent || frame.iter().all(|n| n.unsigned_abs() <= 463)); // -37 dBFS
        if silent {
            if !self.silent {
                self.detector.suppress();
            }
            self.activity.push(false);
        } else {
            let signal = frame.map(|n| f32::from(n) / 32768.0);
            self.activity.push(self.detector.process(&signal).speaking);
        }
        self.silent = silent;
        if self.activity.len() < self.left + CORE + PAD {
            return true;
        }
        let end = self.left + CORE;
        let mut best = (0, 0);
        let mut run = 0;
        for i in self.left..end {
            if self.quiet[i] {
                run += 1;
                let center = i + 1 - run / 2;
                if run >= PAUSE && center >= self.left + 650 {
                    best = best.max((run.min(50), center));
                }
            } else {
                run = 0;
            }
        }
        // Constrain repeated audio to the pause where one exists. A continuous
        // utterance has no pause, so keep the context and use provider times.
        let (cut, pad) = if best.0 == 0 {
            (end, PAD)
        } else {
            (best.1, PAD.min(best.0 / 2))
        };
        if !self.emit(cut, pad, send) {
            return false;
        }
        let used = cut - pad;
        self.offset += used as u64 * FRAME_MS;
        self.samples.drain(..used * FRAME);
        self.activity.drain(..used);
        self.quiet.drain(..used);
        self.left = pad;
        true
    }

    pub(super) fn finish(&self, send: &mut impl FnMut(Audio) -> bool) -> bool {
        self.emit(self.activity.len(), 0, send)
    }

    fn emit(&self, cut: usize, pad: usize, send: &mut impl FnMut(Audio) -> bool) -> bool {
        // A zero-filled interval contains no audio. Never omit a nonzero
        // interval on the strength of a detector's guess.
        if self.samples[self.left * FRAME..cut * FRAME]
            .iter()
            .all(|&n| n == 0)
        {
            return true;
        }
        let at = |i: usize| self.offset + i as u64 * FRAME_MS;
        let mut speech = Vec::new();
        let mut start = None;
        for (i, &speaking) in self.activity.iter().enumerate().take(cut).skip(self.left) {
            if speaking {
                start.get_or_insert(at(i));
            } else if let Some(begin) = start.take() {
                speech.push((begin, at(i)));
            }
        }
        if let Some(begin) = start {
            speech.push((begin, at(cut)));
        }
        let window = Window {
            from: at(self.left),
            to: at(cut),
            offset: self.offset,
            speech,
        };
        let pcm: Vec<_> = self.samples[..(cut + pad) * FRAME]
            .iter()
            .flat_map(|x| x.to_le_bytes())
            .collect();
        send(Audio {
            window,
            bytes: clarp_speech::gemini_transcribe::wav_16k_mono(&pcm).into(),
        })
    }
}

/// Downmix and average the source samples in each 16 kHz interval. Carry
/// fractional intervals across packet boundaries so the timeline cannot drift.
#[derive(Default)]
struct Mono {
    phase: u64,
    sum: i64,
    count: i64,
    tail: Vec<i16>,
    track: Track,
}

impl Mono {
    fn add(&mut self, input: &[i16], rate: u64, send: &mut impl FnMut(Audio) -> bool) -> bool {
        self.sum += input.iter().map(|&v| i64::from(v)).sum::<i64>();
        self.count += input.len() as i64;
        self.phase += RATE;
        if self.phase < rate {
            return true;
        }
        let sample = (self.sum / self.count) as i16;
        self.sum = 0;
        self.count = 0;
        while self.phase >= rate {
            self.phase -= rate;
            self.tail.push(sample);
            if self.tail.len() == FRAME {
                let Ok(frame) = self.tail.as_slice().try_into() else {
                    return false;
                };
                if !self.track.push(frame, send) {
                    return false;
                }
                self.tail.clear();
            }
        }
        true
    }
}

pub(super) fn decode(file: Bytes, mut send: impl FnMut(Audio) -> bool) -> Option<()> {
    let stream = MediaSourceStream::new(Box::new(Cursor::new(file)), Default::default());
    let options = FormatOptions {
        enable_gapless: true,
        ..Default::default()
    };
    let mut source = symphonia::default::get_probe()
        .format(&Hint::new(), stream, &options, &Default::default())
        .ok()?
        .format;
    let track = source.default_track()?;
    let id = track.id;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &Default::default())
        .ok()?;
    let mut mono = Mono::default();
    loop {
        let packet = match source.next_packet() {
            Ok(packet) => packet,
            Err(Error::IoError(e)) if e.kind() == ErrorKind::UnexpectedEof => break,
            Err(_) => return None,
        };
        if packet.track_id() != id {
            continue;
        }
        let decoded = decoder.decode(&packet).ok()?;
        let spec = *decoded.spec();
        let channels = spec.channels.count();
        if channels == 0 || spec.rate == 0 {
            return None;
        }
        let mut buf = SampleBuffer::<i16>::new(decoded.capacity() as u64, spec);
        buf.copy_interleaved_ref(decoded);
        if channels == 1 && u64::from(spec.rate) == RATE && mono.phase == 0 {
            // No resampling or mixing. Process whole frames directly.
            mono.tail.extend_from_slice(buf.samples());
            let mut frames = mono.tail.chunks_exact(FRAME);
            for frame in frames.by_ref() {
                if !mono.track.push(frame.try_into().ok()?, &mut send) {
                    return None;
                }
            }
            let used = mono.tail.len() - frames.remainder().len();
            mono.tail.drain(..used);
            continue;
        }
        for frame in buf.samples().chunks_exact(channels) {
            if !mono.add(frame, u64::from(spec.rate), &mut send) {
                return None;
            }
        }
    }
    if !mono.tail.is_empty() {
        mono.tail.resize(FRAME, 0);
        if !mono
            .track
            .push(mono.tail.as_slice().try_into().ok()?, &mut send)
        {
            return None;
        }
    }
    mono.track.finish(&mut send).then_some(())
}
