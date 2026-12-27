//! Stream PCM to a private staging file. Rename only after fixing and
//! syncing the WAV header, so the retry scanner never sees partial audio.
use clarp_core::audio::{PcmFormat, RecordingLease, encode_wav};
use clarp_core::tr;
use std::{
    fs,
    io::{self, BufWriter, Read, Seek, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
};

#[derive(Default)]
struct State {
    level: AtomicU64,
    metadata: std::sync::Mutex<Option<serde_json::Value>>,
    paused: AtomicBool,
    millis: AtomicU64,
    stop: AtomicBool,
    save: AtomicBool,
}

/// How a recording ended: whether it is on disk to be sent, and what went
/// wrong. Both, when the microphone went away or the disk filled up.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Outcome {
    pub saved: bool,
    pub problem: Option<String>,
}

impl Outcome {
    fn failed(problem: String) -> Self {
        Self { saved: false, problem: Some(problem) }
    }
}

pub(super) struct Capture {
    pub meeting: bool,
    pub directory: PathBuf,
    state: Arc<State>,
    pub done: mpsc::Receiver<Outcome>,
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.state.stop.store(true, Ordering::Release)
    }
}

impl Capture {
    pub fn level(&self) -> f32 {
        if self.paused() {
            0.
        } else {
            self.state.level.swap(0, Ordering::Relaxed) as f32 / 1000.
        }
    }
    pub fn metadata(&self, value: serde_json::Value) {
        *self.state.metadata.lock().unwrap() = Some(value);
    }
    pub fn paused(&self) -> bool {
        self.state.paused.load(Ordering::Relaxed)
    }
    pub fn pause(&self, value: bool) {
        self.state.paused.store(value, Ordering::Relaxed)
    }
    pub fn elapsed(&self) -> u64 {
        self.state.millis.load(Ordering::Relaxed)
    }
    pub fn finish(&self, save: bool) {
        self.state.save.store(save, Ordering::Relaxed);
        self.state.stop.store(true, Ordering::Release);
    }
    pub fn stopping(&self) -> bool {
        self.state.stop.load(Ordering::Acquire)
    }
    pub fn start(dir: PathBuf, meeting: bool, mix: bool) -> Result<Self, String> {
        let mut lease = RecordingLease::new(None);
        if !lease.acquire("recordings") {
            // i18n: Recordings and calls, error when something else in the app holds the microphone
            return Err(tr!("Microphone in use"));
        }
        let state = Arc::new(State::default());
        let worker = state.clone();
        let directory = dir.clone();
        let (tx, done) = mpsc::channel();
        std::thread::Builder::new()
            .name("recording".into())
            .spawn(move || {
                let result = capture(dir, &worker, mix);
                drop(lease);
                let _ = tx.send(result);
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            meeting,
            directory,
            state,
            done,
        })
    }
}

fn capture(dir: PathBuf, state: &State, mix: bool) -> Outcome {
    let input = std::env::var("CLARP_AUDIO_INPUT").unwrap_or_default();
    if input == "none" {
        // i18n: Recordings, error: this computer has no microphone
        return Outcome::failed(tr!("No microphone is available"));
    }
    let fixture = input.strip_prefix("file:");
    match open(mix, fixture) {
        Ok((source, format)) => write_clip(&dir, state, source, format, fixture.is_some()),
        Err(problem) => Outcome::failed(problem),
    }
}

type Samples = Box<dyn Iterator<Item = f32>>;

fn open(mix: bool, fixture: Option<&str>) -> Result<(Samples, PcmFormat), String> {
    if mix {
        let format = PcmFormat {
            sample_rate: 24000,
            channels: 1,
            bytes_per_sample: 2,
            float: false,
        };
        return Ok((Box::new(super::mix::Mixed::open()?), format));
    }
    let source: Box<dyn rodio::Source> = if let Some(path) = fixture {
        Box::new(
            rodio::Decoder::try_from(fs::File::open(path).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?,
        )
    } else {
        Box::new(crate::platform::audio_input::open_microphone()?)
    };
    let format = PcmFormat {
        sample_rate: source.sample_rate().get(),
        channels: source.channels().get(),
        bytes_per_sample: 2,
        float: false,
    };
    Ok((Box::new(source), format))
}

fn wav_header(bytes: u32, format: PcmFormat) -> Vec<u8> {
    let mut header = encode_wav(&[0, 0], format);
    header.truncate(HEADER);
    header[4..8].copy_from_slice(&(bytes + 36).to_le_bytes());
    header[40..44].copy_from_slice(&bytes.to_le_bytes());
    header
}

const HEADER: usize = 44;

/// Records until the user stops or the sound ends by itself. What was heard
/// is kept in either case; only the user throws a recording away.
fn write_clip(
    dir: &Path,
    state: &State,
    source: impl Iterator<Item = f32>,
    format: PcmFormat,
    fixture: bool,
) -> Outcome {
    let id = uuid::Uuid::new_v4().to_string();
    let tmp = dir.join(format!("{id}.part"));
    let mut count = 0u32;
    let mut ended = None;
    let written = (|| -> io::Result<bool> {
        let mut builder = fs::DirBuilder::new();
        let mut options = fs::File::options();
        #[cfg(unix)]
        {
            use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
            builder.mode(0o700);
            options.mode(0o600);
        }
        builder.recursive(true).create(dir)?;
        let mut file = BufWriter::new(options.write(true).create_new(true).open(&tmp)?);
        // With the format already in it, `recover` can finish the file should
        // the app end first.
        file.write_all(&wav_header(0, format))?;
        let rate = u64::from(format.sample_rate) * u64::from(format.channels);
        for sample in source {
            if state.stop.load(Ordering::Acquire) {
                break;
            }
            if state.paused.load(Ordering::Relaxed) {
                continue;
            }
            if count > u32::MAX - 46 {
                ended = Some("WAV size limit reached".to_owned());
                break;
            }
            state
                .level
                .fetch_max((sample.abs() * 3200.).min(1000.) as u64, Ordering::Relaxed);
            let bytes = ((sample.clamp(-1., 1.) * 32767.).round() as i16).to_le_bytes();
            if let Err(error) = file.write_all(&bytes) {
                ended = Some(error.to_string());
                break;
            }
            count += 2;
            if count.is_multiple_of(512) {
                state
                    .millis
                    .store(u64::from(count) * 500 / rate, Ordering::Relaxed)
            }
        }
        let duration = u64::from(count) * 500 / rate;
        state.millis.store(duration, Ordering::Relaxed);
        while fixture && !state.stop.load(Ordering::Acquire) {
            std::thread::sleep(std::time::Duration::from_millis(10))
        }
        let stopped = state.stop.load(Ordering::Acquire);
        if !stopped && ended.is_none() {
            // i18n: Recordings, error when the microphone went away while recording
            ended = Some(tr!("Microphone disconnected"));
        }
        if stopped && !state.save.load(Ordering::Relaxed) {
            count = 0;
            ended = None;
            return Ok(false);
        }
        if count == 0 {
            // i18n: Recordings, error when the recording holds no sound at all
            ended.get_or_insert_with(|| tr!("No audio captured"));
            return Ok(false);
        }
        file.rewind()?;
        file.write_all(&wav_header(count, format))?;
        file.flush()?;
        file.get_ref().sync_all()?;
        drop(file);
        let destination = dir.join(format!("{id}_{duration}.wav"));
        if let Some(data) = state.metadata.lock().unwrap().as_ref() {
            let mut side = options.open(destination.with_extension("json"))?;
            serde_json::to_writer(&mut side, data)?;
            side.sync_all()?;
        }
        fs::rename(&tmp, destination)?;
        #[cfg(unix)]
        fs::File::open(dir)?.sync_all()?;
        Ok(true)
    })();
    let saved = matches!(written, Ok(true));
    if let Err(error) = written {
        ended.get_or_insert(error.to_string());
    }
    if !saved && count == 0 {
        let _ = fs::remove_file(tmp);
    }
    Outcome { saved, problem: ended }
}

/// Finishes the recordings an app that ended while recording left behind.
/// True when there was one, none while the microphone is in use: another copy
/// of the app may be writing into this folder, and its file is not ours to end.
pub(super) fn recover(dir: &Path, mut microphone: RecordingLease) -> Option<bool> {
    if !microphone.acquire("recordings") {
        return None;
    }
    let Ok(entries) = fs::read_dir(dir) else { return Some(false) };
    let mut found = false;
    for path in entries.filter_map(|entry| entry.ok().map(|e| e.path())) {
        if path.extension().is_some_and(|e| e == "part") {
            match recover_clip(&path) {
                Ok(done) => found |= done,
                Err(error) => eprintln!("recordings: could not recover {}: {error}", path.display()),
            }
        }
    }
    Some(found)
}

fn recover_clip(path: &Path) -> io::Result<bool> {
    let mut file = fs::File::options().read(true).write(true).open(path)?;
    let mut header = [0; HEADER];
    let length = file.metadata()?.len();
    if length <= HEADER as u64 || length > u64::from(u32::MAX) {
        return Ok(false);
    }
    file.read_exact(&mut header)?;
    let id = path.file_stem().and_then(|s| s.to_str()).filter(|id| uuid::Uuid::parse_str(id).is_ok());
    let channels = u16::from_le_bytes([header[22], header[23]]);
    let sample_rate = u32::from_le_bytes([header[24], header[25], header[26], header[27]]);
    let (Some(id), b"RIFF", 1.., 1..) = (id, &header[..4], channels, sample_rate) else {
        return Ok(false);
    };
    // The last sample may have been cut in two.
    let bytes = (length - HEADER as u64) as u32 & !1;
    let format = PcmFormat { sample_rate, channels, bytes_per_sample: 2, float: false };
    file.rewind()?;
    file.write_all(&wav_header(bytes, format))?;
    file.set_len(HEADER as u64 + u64::from(bytes))?;
    file.sync_all()?;
    let duration = u64::from(bytes) * 500 / (u64::from(sample_rate) * u64::from(channels));
    fs::rename(path, path.with_file_name(format!("{id}_{duration}.wav")))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FORMAT: PcmFormat = PcmFormat { sample_rate: 16_000, channels: 1, bytes_per_sample: 2, float: false };

    fn folder() -> PathBuf {
        std::env::temp_dir().join(format!("clarp-capture-{}", uuid::Uuid::new_v4()))
    }

    fn files(dir: &Path) -> Vec<PathBuf> {
        fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect()
    }

    #[test]
    fn a_microphone_that_goes_away_keeps_what_was_recorded() {
        let dir = folder();
        let outcome = write_clip(&dir, &State::default(), std::iter::repeat_n(0.5, 1600), FORMAT, false);
        assert!(outcome.saved && outcome.problem.is_some());
        let [clip] = &files(&dir)[..] else { panic!("one file") };
        assert!(clip.to_str().unwrap().ends_with("_100.wav"));
        let bytes = fs::read(clip).unwrap();
        assert_eq!(bytes[..HEADER], wav_header(3200, FORMAT));
        assert_eq!(bytes.len(), HEADER + 3200);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_a_discarded_or_empty_recording_leaves_nothing() {
        let dir = folder();
        let state = State::default();
        // The user stops without saving while the sound goes on.
        let source = (0..1600).map(|n| {
            if n == 800 {
                state.stop.store(true, Ordering::Release);
            }
            0.5
        });
        assert_eq!(write_clip(&dir, &state, source, FORMAT, false), Outcome::default());
        let empty = write_clip(&dir, &State::default(), std::iter::empty(), FORMAT, false);
        assert!(!empty.saved && empty.problem.is_some());
        assert!(files(&dir).is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_recording_the_app_did_not_live_to_finish_is_recovered() {
        let dir = folder();
        fs::create_dir_all(&dir).unwrap();
        let id = uuid::Uuid::new_v4();
        let mut part = wav_header(0, FORMAT);
        part.extend([1; 3201]);
        fs::write(dir.join(format!("{id}.part")), part).unwrap();
        // One without a format cannot be played and is left as it is.
        fs::write(dir.join(format!("{}.part", uuid::Uuid::new_v4())), [0; 100]).unwrap();
        let lease = || RecordingLease::new(Some(dir.join("microphone.lock")));
        let mut other = lease();
        assert!(other.acquire("recordings"));
        assert_eq!(recover(&dir, lease()), None, "another copy of the app may be writing it");
        assert!(dir.join(format!("{id}.part")).exists());
        other.release();
        assert_eq!(recover(&dir, lease()), Some(true));
        let bytes = fs::read(dir.join(format!("{id}_100.wav"))).unwrap();
        assert_eq!(bytes[..HEADER], wav_header(3200, FORMAT));
        assert_eq!(bytes.len(), HEADER + 3200);
        assert_eq!(recover(&dir, lease()), Some(false));
        assert_eq!(files(&dir).len(), 3, "the clip, the one left as it is, and the lock");
        fs::remove_dir_all(dir).unwrap();
    }
}
