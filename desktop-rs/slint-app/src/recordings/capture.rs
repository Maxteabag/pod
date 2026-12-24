//! Stream PCM to a private staging file. Rename only after fixing and
//! syncing the WAV header, so the retry scanner never sees partial audio.
use clarp_core::audio::{PcmFormat, RecordingLease, encode_wav};
use clarp_core::tr;
use std::{
    fs,
    io::{self, BufWriter, Seek, Write},
    path::PathBuf,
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

pub(super) struct Capture {
    pub meeting: bool,
    pub directory: PathBuf,
    state: Arc<State>,
    pub done: mpsc::Receiver<Result<bool, String>>,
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

fn capture(dir: PathBuf, state: &State, mix: bool) -> Result<bool, String> {
    let input = std::env::var("CLARP_AUDIO_INPUT").unwrap_or_default();
    if input == "none" {
        // i18n: Recordings, error: this computer has no microphone
        return Err(tr!("No microphone is available"));
    }
    let fixture = input.strip_prefix("file:");
    let (source, format): (Box<dyn Iterator<Item = f32>>, PcmFormat) = if mix {
        (
            Box::new(super::mix::Mixed::open()?),
            PcmFormat {
                sample_rate: 24000,
                channels: 1,
                bytes_per_sample: 2,
                float: false,
            },
        )
    } else {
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
        (Box::new(source), format)
    };
    let id = uuid::Uuid::new_v4().to_string();
    let tmp = dir.join(format!("{id}.part"));
    let result = (|| -> io::Result<bool> {
        let mut builder = fs::DirBuilder::new();
        let mut options = fs::File::options();
        #[cfg(unix)]
        {
            use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
            builder.mode(0o700);
            options.mode(0o600);
        }
        builder.recursive(true).create(&dir)?;
        let mut file = BufWriter::new(options.write(true).create_new(true).open(&tmp)?);
        file.write_all(&[0; 44])?;
        let mut count = 0u32;
        let rate = u64::from(format.sample_rate) * u64::from(format.channels);
        for sample in source {
            if state.stop.load(Ordering::Acquire) {
                break;
            }
            if state.paused.load(Ordering::Relaxed) {
                continue;
            }
            if count > u32::MAX - 46 {
                return Err(io::Error::other("WAV size limit reached"));
            }
            state
                .level
                .fetch_max((sample.abs() * 3200.).min(1000.) as u64, Ordering::Relaxed);
            file.write_all(&((sample.clamp(-1., 1.) * 32767.).round() as i16).to_le_bytes())?;
            count += 2;
            if count.is_multiple_of(512) {
                state
                    .millis
                    .store(u64::from(count) * 500 / rate, Ordering::Relaxed)
            }
        }
        let duration = u64::from(count) * 500 / rate;
        state.millis.store(duration, Ordering::Relaxed);
        while fixture.is_some() && !state.stop.load(Ordering::Acquire) {
            std::thread::sleep(std::time::Duration::from_millis(10))
        }
        if !state.stop.load(Ordering::Acquire) {
            return Err(io::Error::other(
                // i18n: Recordings, error when the microphone went away while recording
                tr!("Microphone disconnected"),
            ));
        }
        if !state.save.load(Ordering::Relaxed) {
            return Ok(false);
        }
        if count == 0 {
            return Err(io::Error::other(
                // i18n: Recordings, error when the recording holds no sound at all
                tr!("No audio captured"),
            ));
        }
        let mut header = encode_wav(&[0, 0], format);
        header[4..8].copy_from_slice(&(count + 36).to_le_bytes());
        header[40..44].copy_from_slice(&count.to_le_bytes());
        file.rewind()?;
        file.write_all(&header[..44])?;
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
        fs::File::open(&dir)?.sync_all()?;
        Ok(true)
    })();
    if !matches!(result, Ok(true)) {
        let _ = fs::remove_file(tmp);
    }
    result.map_err(|e| e.to_string())
}
