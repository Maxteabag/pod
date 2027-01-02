//! After a call: makes the files that the two get of it. One holds both, and one each of them
//! alone. All are as long as the call was, with silence where nothing was recorded. So whoever
//! writes out what was said finds the time of it, and who it was.
use crate::capture::GivenUp;
use crate::flac;
use crate::recording::{away, dir_of, forget, is_plain, kept, missing, within, Kept, NOBODY};
use crate::server::{Away, Failure, Job, Missing, Server, Span, Window};
use crate::PER_MS;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::task::spawn_blocking;
use tokio::time::sleep;

/// How much of a call is put together at a time.
const STEP_MS: i64 = 120 * flac::BLOCK_MS;
/// A little longer than a part is. One that begins earlier than this holds nothing of a time.
const PART_MS: i64 = 31_000;
/// A recording begins and ends a moment after the server says so. What is missing for longer than
/// this may have been a word.
const HOLE_MS: i64 = 500;

fn samples_in(ms: i64) -> usize {
    usize::try_from(ms * PER_MS).unwrap_or_default()
}

/// What there is of one person.
struct Voice {
    who: String,
    parts: Vec<Kept>,
    /// Which of the parts cannot be read.
    broken: Vec<bool>,
    /// The times that were to be recorded, and were.
    heard: Vec<Span>,
    /// When nothing came from them.
    away: Vec<Span>,
}

impl Voice {
    /// `None`: nothing of the call is here.
    fn find(dir: &Path, who: &str, windows: &[Window]) -> io::Result<Option<Self>> {
        let Some(parts) = kept(dir, who)? else {
            return Ok(None);
        };
        Ok(Some(Self {
            who: who.to_string(),
            broken: vec![false; parts.len()],
            parts,
            heard: Vec::new(),
            away: away(dir, who, windows)?,
        }))
    }

    /// What was recorded of them in this time, with silence around it.
    fn sound(&mut self, time: Span, windows: &[Window]) -> Vec<i16> {
        let place = |some: Span, whole: Span| {
            samples_in(some.start_ms - whole.start_ms)..samples_in(some.end_ms - whole.start_ms)
        };
        let mut sound = vec![0; place(time, time).end];
        for (part, is_broken) in self.parts.iter().zip(&mut self.broken) {
            let mut whole = Span {
                start_ms: part.start_ms,
                end_ms: part.start_ms + PART_MS,
            };
            if *is_broken || whole.and(time).is_none() {
                continue;
            }
            let samples = match part.read() {
                Ok(samples) => samples,
                Err(err) => {
                    eprintln!("a part of a recording cannot be read: {err}");
                    *is_broken = true;
                    continue;
                }
            };
            whole.end_ms = part.start_ms + samples.len() as i64 / PER_MS;
            for heard in within(whole, windows) {
                self.heard.push(heard);
                // Where two runs recorded the same, it is taken from the one that went on.
                if let Some(now) = heard.and(time) {
                    sound[place(now, time)].copy_from_slice(&samples[place(now, whole)]);
                }
            }
        }
        // What the library plays where nothing arrives is nothing that they said.
        for away in self.away.iter().filter_map(|away| away.and(time)) {
            sound[place(away, time)].fill(0);
        }
        sound
    }

    /// The times of what cannot be read.
    fn lost<'a>(&'a self, windows: &'a [Window]) -> impl Iterator<Item = Span> + 'a {
        let starts = self.parts.iter().map(|part| part.start_ms);
        let next = starts.clone().skip(1).map(Some).chain([None]);
        let parts = starts.zip(next).zip(&self.broken);
        let broken = parts.filter(|(_, is_broken)| **is_broken);
        broken.flat_map(|((start_ms, next_ms), _)| missing(start_ms, next_ms, windows))
    }
}

/// What was to be recorded and is not in `heard`. A run that dies says nothing of it, and neither
/// does one that could not ask in time whether it may go on.
fn holes(windows: &[Window], mut heard: Vec<Span>) -> Vec<Span> {
    heard.sort_by_key(|span| span.start_ms);
    let mut holes = Vec::new();
    for window in windows {
        let window_end = window.end_ms.unwrap_or(window.start_ms);
        let end = Span {
            start_ms: window_end,
            end_ms: window_end,
        };
        let mut start_ms = window.start_ms;
        for next in heard.iter().chain([&end]) {
            let end_ms = next.start_ms.min(window_end);
            if end_ms - start_ms > HOLE_MS {
                holes.push(Span { start_ms, end_ms });
            }
            start_ms = start_ms.max(next.end_ms);
        }
    }
    holes
}

/// One of the files that they get. It has its name when it is whole.
struct Sheet {
    begun: PathBuf,
    path: PathBuf,
    file: flac::Writer,
}

impl Sheet {
    fn begin(dir: &Path, name: &str, run: &str) -> io::Result<Self> {
        let begun = dir.join(format!("{name}.{run}.new"));
        Ok(Self {
            file: flac::Writer::begin(&begun)?,
            begun,
            path: dir.join(format!("{name}.flac")),
        })
    }

    fn finish(self) -> io::Result<()> {
        self.file.finish()?;
        fs::rename(self.begun, self.path)
    }
}

/// Whether it is one of the files that they get, and no part of one.
fn is_whole(path: &Path) -> bool {
    let name = path.file_stem().and_then(|name| name.to_str());
    path.extension().is_some_and(|kind| kind == "flac") && name.is_some_and(is_plain)
}

/// Whether nobody was in the middle of writing it.
fn is_written(path: &Path) -> bool {
    path.extension().is_none_or(|kind| kind != "new")
}

/// Deletes the files that do not stay.
fn clear(dir: &Path, stays: fn(&Path) -> bool) -> io::Result<()> {
    let files = match fs::read_dir(dir) {
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        files => files?,
    };
    for file in files {
        let path = file?.path();
        if !stays(&path) {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

/// Makes the files, and says what is missing in them. `None`: there is nothing of the call here
/// that can be read.
fn put_together(dir: &Path, job: &Job, is_over: &AtomicBool) -> io::Result<Option<Missing>> {
    let wrong = |why: &str| io::Error::new(ErrorKind::InvalidInput, why);
    let span = job.span.ok_or_else(|| wrong("the job names no time"))?;
    let windows = &job.windows;
    let begin = |name: &str| Sheet::begin(dir, name, &job.run);
    let mut voices = Vec::new();
    for speaker in &job.speakers {
        if !is_plain(&speaker.user_id) {
            return Err(wrong("a speaker has another name"));
        }
        let Some(voice) = Voice::find(dir, &speaker.user_id, windows)? else {
            return Ok(None);
        };
        voices.push((begin(&voice.who)?, voice));
    }
    let mut both = begin("call")?;
    for start_ms in (span.start_ms..span.end_ms).step_by(STEP_MS as usize) {
        if is_over.load(Ordering::Relaxed) {
            return Err(io::Error::other("nobody wants the files any more"));
        }
        let end_ms = span.end_ms.min(start_ms + STEP_MS);
        let mut together = vec![0; samples_in(end_ms - start_ms)];
        for (sheet, voice) in &mut voices {
            let sound = voice.sound(Span { start_ms, end_ms }, windows);
            sheet.file.add(&sound)?;
            for (all, one) in together.iter_mut().zip(sound) {
                *all = i16::saturating_add(*all, one);
            }
        }
        both.file.add(&together)?;
    }
    // Nothing is missing where there was no microphone to record.
    let mut heard = away(dir, NOBODY, windows)?;
    let mut missing = Missing::default();
    for (_, voice) in &mut voices {
        heard.append(&mut voice.heard);
        missing.lost.extend(voice.lost(windows));
        missing.away.extend(voice.away.iter().map(|time| Away {
            speaker: voice.who.clone(),
            time: *time,
        }));
    }
    if heard.is_empty() {
        return Ok(None);
    }
    missing.lost.extend(holes(windows, heard));
    missing.lost.sort_by_key(|span| span.start_ms);
    for sheet in voices.into_iter().map(|(sheet, _)| sheet).chain([both]) {
        sheet.finish()?;
    }
    Ok(Some(missing))
}

/// Tells the server that this run is still at it, until it has the job no more.
async fn stay(server: &Server, job: &Job) -> Failure {
    let lease = Duration::from_millis(job.lease_ms);
    let mut held_until = Instant::now() + lease;
    let mut revision = None;
    loop {
        let asked = Instant::now();
        match server.heartbeat(job, false, revision).await {
            Ok(told) if !told.go_on => return Failure::JobLost,
            Ok(told) => {
                held_until = asked + lease;
                revision = Some(told.revision);
            }
            Err(Failure::Other(why)) if Instant::now() < held_until => {
                eprintln!("{}: {why}", job.call_id);
                sleep(Duration::from_millis(500)).await;
            }
            Err(err) => return err,
        }
    }
}

/// Makes the files of a call and tells the server. The parts stay until it has found the files.
pub async fn assemble(server: &Server, job: &Job, audio: &Path) -> Result<(), GivenUp> {
    let dir = dir_of(audio, &job.call_id).map_err(|err| err.to_string())?;
    let is_over = Arc::new(AtomicBool::new(false));
    let (call, place, over) = (job.clone(), dir.clone(), Arc::clone(&is_over));
    let mut work = spawn_blocking(move || {
        // A run that died may have begun some.
        clear(&place, is_written)?;
        let made = put_together(&place, &call, &over);
        if !matches!(made, Ok(Some(_))) {
            clear(&place, is_written)?;
        }
        made
    });
    let made = tokio::select! {
        made = &mut work => made.map_err(|err| err.to_string())??,
        lost = stay(server, job) => {
            // It stops at the next step.
            is_over.store(true, Ordering::Relaxed);
            let _ = work.await;
            return Err(lost.to_string().into());
        }
    };
    let known = {
        let telling = server.recorded(job, made.as_ref());
        tokio::pin!(telling);
        tokio::select! {
            known = &mut telling => known,
            // The job is over as soon as the server knows of the files, and it may say this first.
            _ = stay(server, job) => telling.await,
        }
    };
    known.map_err(|err| err.to_string())?;
    let cleared = if let Some(missing) = &made {
        let lost: i64 = missing
            .lost
            .iter()
            .map(|time| time.end_ms - time.start_ms)
            .sum();
        if lost > 0 {
            eprintln!("{}: {lost} ms are missing", job.call_id);
        }
        clear(&dir, is_whole)
    } else {
        eprintln!("{}: there is no recording", job.call_id);
        forget(&dir)
    };
    // They go with the recording then.
    if let Err(err) = cleared {
        eprintln!("{}: the parts are still there: {err}", job.call_id);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
