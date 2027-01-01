//! What the engine has said of a call so far. With a small one a long call takes hours, and whoever
//! goes on with it after a restart does not begin again. It lies beside the recording, and goes
//! when that goes.
use crate::server::Segment;
use crate::speech::Clip;
use serde::Deserialize;
use serde_json::json;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
struct Written {
    model: String,
    segments: Vec<Segment>,
}

/// The same recording is cut into the same clips each time.
fn place(dir: &Path, who: &str, clip: &Clip) -> PathBuf {
    let (start_ms, length) = (clip.start_ms, clip.samples.len());
    dir.join(format!("{who}.{start_ms}.{length}.text"))
}

/// What this model made of what `who` said in this clip. `None`: nobody has asked it yet, or whoever
/// did died while writing it down.
pub fn written(dir: &Path, who: &str, clip: &Clip, model: &str) -> Option<Vec<Segment>> {
    let written = fs::read(place(dir, who, clip)).ok()?;
    let written: Written = serde_json::from_slice(&written).ok()?;
    (written.model == model).then_some(written.segments)
}

pub fn write(
    dir: &Path,
    who: &str,
    clip: &Clip,
    model: &str,
    segments: &[Segment],
) -> io::Result<()> {
    let mut options = OpenOptions::new();
    let options = options.create(true).write(true).truncate(true).mode(0o600);
    let mut file = options.open(place(dir, who, clip))?;
    let written = json!({"model": model, "segments": segments});
    file.write_all(written.to_string().as_bytes())
}
