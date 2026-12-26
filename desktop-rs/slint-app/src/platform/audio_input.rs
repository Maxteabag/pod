//! Where dictation is recorded from: the default microphone through rodio,
//! 16 kHz mono when the device offers it (C++ `AudioController`). For tests,
//! `CLARP_AUDIO_INPUT=file:<wav>` "records" a fixture and `none` has no
//! microphone, so probes never open the user's microphone.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::Duration;

use clarp_core::audio::PcmFormat;
use clarp_core::transcription::Pcm16kChunker;

use super::live_dictation::LiveAudioPipe;

fn no_microphone() -> String {
    // i18n: dictation error: this computer has no microphone
    clarp_core::tr!("No microphone is available")
}

fn not_started() -> String {
    // i18n: dictation error: the microphone did not start
    clarp_core::tr!("The microphone could not be started")
}

/// How long Stop waits for the microphone thread before it takes what is there.
const FINISH_WAIT: Duration = Duration::from_millis(500);

/// A running recording; `finish` stops it and returns 16-bit PCM.
pub struct Recording {
    stop: Arc<AtomicBool>,
    /// Everything heard so far. The thread may be stuck in a device that went
    /// quiet, so what it recorded is not only in its hands.
    heard: Arc<Mutex<Vec<f32>>>,
    format: PcmFormat,
    /// Closed when the thread is done with `heard`.
    done: mpsc::Receiver<()>,
}

impl Recording {
    pub fn finish(self) -> (Vec<u8>, PcmFormat) {
        self.stop.store(true, Ordering::SeqCst);
        if self.done.recv_timeout(FINISH_WAIT) == Err(mpsc::RecvTimeoutError::Timeout) {
            eprintln!("AudioController: the microphone gives no sound; stopped without it");
        }
        let heard = std::mem::take(&mut *self.heard.lock().unwrap_or_else(PoisonError::into_inner));
        (to_pcm16(heard.into_iter()), self.format)
    }

    /// Stops and throws the audio away.
    pub fn cancel(self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn to_pcm16(samples: impl Iterator<Item = f32>) -> Vec<u8> {
    samples.flat_map(|s| ((s.clamp(-1.0, 1.0) * 32_767.0).round() as i16).to_le_bytes()).collect()
}

/// `lost` is called, on the microphone's thread, when the sound ends before
/// anybody stopped the recording.
pub fn start(live_pipe: Option<Arc<LiveAudioPipe>>, lost: impl FnOnce() + Send + 'static) -> Result<Recording, String> {
    match std::env::var("CLARP_AUDIO_INPUT") {
        Ok(input) if input == "none" => Err(no_microphone()),
        Ok(input) if input.starts_with("file:") => from_file(input.trim_start_matches("file:"), live_pipe),
        _ => from_microphone(live_pipe, lost),
    }
}

fn from_file(path: &str, live_pipe: Option<Arc<LiveAudioPipe>>) -> Result<Recording, String> {
    use rodio::Source;
    let bytes = std::fs::read(path).map_err(|error| format!("{}: {path}: {error}", no_microphone()))?;
    let decoder = rodio::Decoder::new(std::io::Cursor::new(bytes)).map_err(|error| format!("{}: {error}", not_started()))?;
    let format = PcmFormat { sample_rate: decoder.sample_rate().get(), channels: decoder.channels().get(), bytes_per_sample: 2, float: false };
    let raw: Vec<f32> = decoder.collect();
    if let Some(pipe) = live_pipe {
        let mut chunker = Pcm16kChunker::new(format.sample_rate, format.channels);
        chunker.push_f32(&raw, &mut |chunk| pipe.push_chunk(chunk));
        chunker.flush(&mut |chunk| pipe.push_chunk(chunk));
    }
    // The whole fixture is "recorded" by the time recording stops.
    Ok(Recording { stop: Arc::default(), heard: Arc::new(Mutex::new(raw)), format, done: mpsc::channel().1 })
}

fn from_microphone(live_pipe: Option<Arc<LiveAudioPipe>>, lost: impl FnOnce() + Send + 'static) -> Result<Recording, String> {
    let (stop, heard) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(Vec::new())));
    let (done, finished) = mpsc::channel::<()>();
    let (started, opened) = mpsc::channel();
    let (stopping, hearing) = (stop.clone(), heard.clone());
    // The input stream is not Send: open it and read it on its own thread.
    let spawned = std::thread::Builder::new().name("clarp-microphone".into()).spawn(move || {
        use rodio::Source;
        let microphone = match open_microphone() {
            Ok(source) => source,
            Err(message) => {
                let _ = started.send(Err(message));
                return;
            }
        };
        let format = PcmFormat {
            sample_rate: microphone.sample_rate().get(),
            channels: microphone.channels().get(),
            bytes_per_sample: 2,
            float: false,
        };
        let _ = started.send(Ok(format));
        listen(microphone, format, &stopping, &hearing, live_pipe.as_deref(), lost);
        drop(done);
    });
    if let Err(error) = spawned {
        eprintln!("AudioController: could not start the microphone thread: {error}");
        return Err(not_started());
    }
    match opened.recv() {
        Ok(Ok(format)) => Ok(Recording { stop, heard, format, done: finished }),
        Ok(Err(message)) => Err(message),
        Err(_) => Err(not_started()),
    }
}

/// Reads the microphone into `heard`, and to the Host as it comes, until the
/// recording is stopped or the sound ends by itself.
fn listen(
    microphone: impl Iterator<Item = f32>,
    format: PcmFormat,
    stopping: &AtomicBool,
    heard: &Mutex<Vec<f32>>,
    live_pipe: Option<&LiveAudioPipe>,
    lost: impl FnOnce(),
) {
    let mut chunker = live_pipe.map(|pipe| (pipe, Pcm16kChunker::new(format.sample_rate, format.channels)));
    let mut batch = Vec::with_capacity(BATCH);
    let mut keep = |batch: &mut Vec<f32>| {
        if let Some((pipe, chunker)) = &mut chunker {
            chunker.push_f32(batch, &mut |chunk| pipe.push_chunk(chunk));
        }
        heard.lock().unwrap_or_else(PoisonError::into_inner).append(batch);
    };
    for sample in microphone {
        if stopping.load(Ordering::SeqCst) {
            break;
        }
        batch.push(sample);
        if batch.len() >= BATCH {
            keep(&mut batch);
        }
    }
    keep(&mut batch);
    if let Some((pipe, chunker)) = &mut chunker {
        chunker.flush(&mut |chunk| pipe.push_chunk(chunk));
    }
    if !stopping.load(Ordering::SeqCst) {
        lost();
    }
}

/// Samples passed on at a time.
const BATCH: usize = 256;

/// How often a microphone that failed is opened again before it is given up.
const REOPENINGS: u32 = 3;

/// A microphone that survives a hiccup. The stream ends at any error, also at
/// one the device recovers from, such as an overrun under load, a short sleep
/// or another device becoming the default one.
struct Steady<S, F> {
    source: Option<S>,
    open: F,
    channels: rodio::ChannelCount,
    rate: rodio::SampleRate,
    /// Tries since it last gave a second of sound, and the samples since the last one.
    tries: u32,
    since: u32,
    /// Before the second try and later ones.
    pause: Duration,
}

impl<S: rodio::Source, F: FnMut() -> Result<S, String>> Steady<S, F> {
    fn new(mut open: F, pause: Duration) -> Result<Self, String> {
        let source = open()?;
        let (channels, rate) = (source.channels(), source.sample_rate());
        Ok(Self { source: Some(source), open, channels, rate, tries: 0, since: 0, pause })
    }
}

impl<S: rodio::Source, F: FnMut() -> Result<S, String>> Iterator for Steady<S, F> {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        loop {
            if let Some(sample) = self.source.as_mut().and_then(Iterator::next) {
                self.since = self.since.saturating_add(1);
                if self.since >= self.rate.get() {
                    self.tries = 0;
                }
                return Some(sample);
            }
            // The device may allow one stream only: close it before the next.
            self.source = None;
            if self.tries == REOPENINGS {
                return None;
            }
            if self.tries > 0 {
                std::thread::sleep(self.pause);
            }
            self.tries += 1;
            self.since = 0;
            // What was recorded so far has one format, so the rest must have it too.
            self.source = (self.open)().ok().filter(|s| s.channels() == self.channels && s.sample_rate() == self.rate);
        }
    }
}

impl<S: rodio::Source, F: FnMut() -> Result<S, String>> rodio::Source for Steady<S, F> {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> rodio::ChannelCount {
        self.channels
    }
    fn sample_rate(&self) -> rodio::SampleRate {
        self.rate
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

pub(crate) fn open_microphone() -> Result<impl rodio::Source, String> {
    Steady::new(open_stream, Duration::from_millis(300))
}

fn open_stream() -> Result<rodio::microphone::Microphone, String> {
    let builder = rodio::microphone::MicrophoneBuilder::new()
        .default_device().and_then(|b| b.default_config()).map_err(|error| {
            eprintln!("AudioController: no microphone: {error}");
            no_microphone()
        })?;
    let preferred = std::num::NonZero::new(16_000).and_then(|rate| builder.try_sample_rate(rate).ok());
    let builder = preferred.unwrap_or(builder);
    let builder = std::num::NonZero::new(1).and_then(|mono| builder.try_channels(mono).ok()).unwrap_or(builder);
    builder.open_stream().map_err(|error| {
        eprintln!("AudioController: the microphone did not open: {error}");
        not_started()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rodio::buffer::SamplesBuffer;
    use std::num::NonZero;

    const FORMAT: PcmFormat = PcmFormat { sample_rate: 100, channels: 1, bytes_per_sample: 2, float: false };

    fn sound(rate: u32, samples: usize) -> SamplesBuffer {
        SamplesBuffer::new(NonZero::new(1).unwrap(), NonZero::new(rate).unwrap(), vec![0.5; samples])
    }

    #[test]
    fn a_microphone_that_hiccups_is_opened_again_but_not_for_ever() {
        let mut streams = vec![Ok(sound(100, 7)), Err("busy".to_owned()), Ok(sound(100, 150))].into_iter();
        let mut opened = 0;
        let microphone = Steady::new(
            || {
                opened += 1;
                streams.next().unwrap_or_else(|| Err("gone".into()))
            },
            Duration::ZERO,
        );
        assert_eq!(microphone.unwrap().count(), 157);
        // A second of sound starts the count again; three failures end it.
        assert_eq!(opened, 3 + 3);
    }

    #[test]
    fn a_stream_in_another_format_is_not_joined_to_the_recording() {
        let mut streams = vec![sound(100, 7), sound(200, 50)].into_iter();
        let microphone = Steady::new(|| streams.next().ok_or_else(String::new), Duration::ZERO);
        assert_eq!(microphone.unwrap().count(), 7);
    }

    #[test]
    fn sound_that_ends_by_itself_is_reported_and_kept() {
        for (stopped, expected) in [(false, (300, true)), (true, (0, false))] {
            let (heard, mut lost) = (Mutex::default(), false);
            listen(sound(100, 300), FORMAT, &AtomicBool::new(stopped), &heard, None, || lost = true);
            assert_eq!((heard.lock().unwrap().len(), lost), expected);
        }
    }

    #[test]
    fn stop_does_not_wait_for_a_microphone_that_went_quiet() {
        let (_stuck, done) = mpsc::channel();
        let heard = Arc::new(Mutex::new(vec![0.5; 10]));
        let recording = Recording { stop: Arc::default(), heard, format: FORMAT, done };
        assert_eq!(recording.finish().0.len(), 20);
    }
}
