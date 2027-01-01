//! What was heard, on disk until it is text. Each file is half a minute of one person, and its name
//! says of whom, from when by the server's clock, and by which run. So a run that dies takes
//! nothing with it, and the next one goes on beside it.
use crate::server::{Span, Window};
use crate::{PER_MS, RATE};
use flacenc::bitsink::ByteSink;
use flacenc::component::BitRepr;
use flacenc::error::Verify;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, BufReader, ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;

const PART_MS: i64 = 30_000;
/// How far the sound may be from the clock.
const OFF_MS: i64 = 200;
/// For how long it may be farther than that. Sound that was held up comes all at once, and then
/// it is not any more. What was lost on the way does not come.
const PATIENCE_MS: i64 = 1_000;

/// Whether a name of the server's can be one of a file.
pub fn is_plain(name: &str) -> bool {
    let plain = |sign: char| sign.is_ascii_alphanumeric() || sign == '_' || sign == '-';
    !name.is_empty() && name.chars().all(plain)
}

/// Where the recording of a call is kept. Nobody else on this machine reads it.
pub fn dir_of(audio: &Path, call_id: &str) -> io::Result<PathBuf> {
    if is_plain(call_id) {
        return Ok(audio.join(call_id));
    }
    Err(io::Error::new(
        ErrorKind::InvalidInput,
        "a call has another name",
    ))
}

/// It is there from the moment that something may be recorded, whether or not anybody speaks.
pub fn begin(dir: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir)
}

pub fn forget(dir: &Path) -> io::Result<()> {
    match fs::remove_dir_all(dir) {
        Err(err) if err.kind() != ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

struct Part {
    start_ms: i64,
    samples: i64,
    path: PathBuf,
    file: File,
}

impl Part {
    fn end_ms(&self) -> i64 {
        self.start_ms + self.samples / PER_MS
    }
}

/// Writes down what one person says.
pub struct Recorder {
    dir: PathBuf,
    who: String,
    run: String,
    part: Option<Part>,
    /// When something came last.
    last_ms: i64,
    /// Since when the sound and the clock do not agree.
    off_since: Option<i64>,
    packing: Vec<JoinHandle<()>>,
}

impl Recorder {
    pub fn new(dir: &Path, who: &str, run: &str) -> Self {
        Self {
            dir: dir.to_path_buf(),
            who: who.to_string(),
            run: run.to_string(),
            part: None,
            last_ms: 0,
            off_since: None,
            packing: Vec::new(),
        }
    }

    /// `samples` were heard until `end_ms`.
    pub fn hear(&mut self, samples: &[i16], end_ms: i64) -> io::Result<()> {
        let start_ms = end_ms - samples.len() as i64 / PER_MS;
        let mut next_ms = start_ms;
        if let Some(part) = &self.part {
            let off = (start_ms - part.end_ms()).abs() > OFF_MS;
            let since = *self.off_since.get_or_insert(end_ms);
            if !off {
                self.off_since = None;
            }
            let for_long = end_ms - since >= PATIENCE_MS || end_ms - self.last_ms >= PATIENCE_MS;
            if off && for_long {
                self.close();
            } else if part.end_ms() - part.start_ms >= PART_MS {
                // It goes on where this one ends, and nothing is between them.
                next_ms = part.end_ms();
                self.close();
            }
        }
        self.last_ms = end_ms;
        if self.part.is_none() {
            self.open(next_ms)?;
        }
        let Some(part) = &mut self.part else {
            return Ok(());
        };
        let bytes: Vec<u8> = samples.iter().flat_map(|one| one.to_le_bytes()).collect();
        part.file.write_all(&bytes)?;
        part.samples += samples.len() as i64;
        Ok(())
    }

    fn open(&mut self, start_ms: i64) -> io::Result<()> {
        let name = format!("{}.{start_ms}.{}.pcm", self.who, self.run);
        let path = self.dir.join(name);
        let mut options = OpenOptions::new();
        let file = options
            .create_new(true)
            .append(true)
            .mode(0o600)
            .open(&path)?;
        self.off_since = None;
        self.part = Some(Part {
            start_ms,
            samples: 0,
            path,
            file,
        });
        Ok(())
    }

    /// What comes next is no part of what came until now.
    pub fn close(&mut self) {
        if let Some(part) = self.part.take() {
            // It takes a moment, and meanwhile more is heard.
            self.packing.push(std::thread::spawn(move || {
                if let Err(err) = pack(&part.path) {
                    eprintln!("a recording stays as large as it is: {err}");
                }
            }));
        }
    }

    /// All of it is written down when this returns.
    pub fn finish(&mut self) {
        self.close();
        for packing in self.packing.drain(..) {
            let _ = packing.join();
        }
    }
}

/// Makes a smaller file of it that says the same. Until the smaller one is whole, both are there.
fn pack(path: &Path) -> io::Result<()> {
    let samples = plain(path)?;
    if samples.is_empty() {
        return fs::remove_file(path);
    }
    let packed = flac(&samples).map_err(io::Error::other)?;
    let beside = path.with_extension("new");
    let mut options = OpenOptions::new();
    let mut file = options
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&beside)?;
    file.write_all(&packed)?;
    file.sync_all()?;
    fs::rename(&beside, path.with_extension("flac"))?;
    fs::remove_file(path)
}

fn flac(samples: &[i16]) -> Result<Vec<u8>, String> {
    let config = flacenc::config::Encoder::default()
        .into_verified()
        .map_err(|(_, err)| err.to_string())?;
    let samples: Vec<i32> = samples.iter().map(|one| i32::from(*one)).collect();
    let source = flacenc::source::MemSource::from_samples(&samples, 1, 16, RATE as usize);
    let stream = flacenc::encode_with_fixed_block_size(&config, source, config.block_size)
        .map_err(|err| format!("{err:?}"))?;
    let mut sink = ByteSink::new();
    stream.write(&mut sink).map_err(|err| err.to_string())?;
    Ok(sink.into_inner())
}

/// The samples of a file that somebody may have been writing when they died.
fn plain(path: &Path) -> io::Result<Vec<i16>> {
    let bytes = fs::read(path)?;
    let (pairs, _) = bytes.as_chunks();
    Ok(pairs.iter().map(|pair| i16::from_le_bytes(*pair)).collect())
}

/// Reads sound that is kept as whole numbers of 16 bits, one voice, at the rate of [`RATE`].
pub fn read_flac(path: &Path) -> io::Result<Vec<i16>> {
    let mut reader = claxon::FlacReader::new(BufReader::new(File::open(path)?))
        .map_err(|err| io::Error::new(ErrorKind::InvalidData, err))?;
    let info = reader.streaminfo();
    if (info.sample_rate, info.channels, info.bits_per_sample) != (RATE, 1, 16) {
        return Err(io::Error::new(ErrorKind::InvalidData, "other sound"));
    }
    let samples = reader.samples().map(|one| {
        let one = one.map_err(|err| io::Error::new(ErrorKind::InvalidData, err))?;
        i16::try_from(one).map_err(|err| io::Error::new(ErrorKind::InvalidData, err))
    });
    samples.collect()
}

/// One of the files of a person.
#[derive(Debug)]
pub struct Kept {
    pub start_ms: i64,
    path: PathBuf,
}

impl Kept {
    pub fn read(&self) -> io::Result<Vec<i16>> {
        if self.path.extension().is_some_and(|kind| kind == "flac") {
            read_flac(&self.path)
        } else {
            plain(&self.path)
        }
    }
}

/// What there is of this person, by when it begins. `None`: nothing of this call was ever
/// recorded here.
pub fn kept(dir: &Path, who: &str) -> io::Result<Option<Vec<Kept>>> {
    let files = match fs::read_dir(dir) {
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        files => files?,
    };
    let mut kept: Vec<Kept> = Vec::new();
    for file in files {
        let path = file?.path();
        let name = path.file_name().and_then(|name| name.to_str());
        let parts: Vec<&str> = name.unwrap_or_default().split('.').collect();
        let [whose, start_ms, _run, "pcm" | "flac"] = parts[..] else {
            continue;
        };
        let packed = path.with_extension("flac");
        // The run died between making the smaller file and taking the larger one away.
        let twice = path != packed && packed.exists();
        if let Ok(start_ms) = start_ms.parse() {
            if whose == who && !twice {
                kept.push(Kept { start_ms, path });
            }
        }
    }
    kept.sort_by_key(|one| one.start_ms);
    Ok(Some(kept))
}

/// What of a time was to be recorded.
fn within(time: Span, windows: &[Window]) -> impl Iterator<Item = Span> + '_ {
    let within = windows.iter().map(move |window| Span {
        start_ms: time.start_ms.max(window.start_ms),
        end_ms: time.end_ms.min(window.end_ms.unwrap_or(i64::MAX)),
    });
    within.filter(|span| span.start_ms < span.end_ms)
}

/// The time that a file which cannot be read may have held, as far as it was to be used.
pub fn missing(start_ms: i64, next_ms: Option<i64>, windows: &[Window]) -> Vec<Span> {
    let end_ms = next_ms.map_or(start_ms + PART_MS, |next| next.min(start_ms + PART_MS));
    within(Span { start_ms, end_ms }, windows).collect()
}

/// Takes the place of a person where there was no microphone to record. Nothing is missing then.
pub const NOBODY: &str = "nobody";

/// Notes that nothing came from this person in that time, so that whoever makes the text can say
/// so. The name of the file says all of it.
pub fn note_away(dir: &Path, who: &str, run: &str, time: Span) -> io::Result<()> {
    let name = format!("{who}.{}.{run}.{}.away", time.start_ms, time.end_ms);
    let mut options = OpenOptions::new();
    let options = options.create(true).append(true).mode(0o600);
    options.open(dir.join(name)).map(drop)
}

/// When nothing came from this person, as far as something was to be recorded.
pub fn away(dir: &Path, who: &str, windows: &[Window]) -> io::Result<Vec<Span>> {
    let mut away = Vec::new();
    for file in fs::read_dir(dir)? {
        let name = file?.file_name();
        let parts: Vec<&str> = name.to_str().unwrap_or_default().split('.').collect();
        let [whose, start_ms, _run, end_ms, "away"] = parts[..] else {
            continue;
        };
        if let (true, Ok(start_ms), Ok(end_ms)) = (whose == who, start_ms.parse(), end_ms.parse()) {
            away.extend(within(Span { start_ms, end_ms }, windows));
        }
    }
    away.sort_by_key(|span| span.start_ms);
    Ok(away)
}

#[cfg(test)]
pub(crate) mod tests;
