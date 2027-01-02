//! After a call: what was recorded of each person goes to the engine, and what comes of it to the
//! organization server. Each was recorded alone, so nobody has to guess who spoke.
use crate::engine::Engine;
use crate::recording::{away, dir_of, forget, kept, missing, NOBODY};
use crate::server::{Away, Failure, Heard, Job, Server, Span, Window};
use crate::speech::{within, without, Clip, Cutter};
use crate::written::{write, written};
use crate::PER_MS;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::sync::{Semaphore, SemaphorePermit};
use tokio::time::sleep;

/// A little longer than a file is. One that begins earlier than this holds nothing of a time.
const FILE_MS: i64 = 31_000;
/// A recording begins and ends a moment after the server says so. What is missing for longer than
/// this may have been a word.
const HOLE_MS: i64 = 500;

/// What there is of one person.
#[derive(Debug, Default, PartialEq)]
pub struct Spoken {
    pub clips: Vec<Clip>,
    /// The times of which there is a recording.
    pub kept: Vec<Span>,
    /// What there was, and cannot be read.
    pub lost: Vec<Span>,
    /// When they were not heard.
    pub away: Vec<Span>,
}

/// Reads what was recorded of `who` in these times. `None`: nothing of the call is here.
pub fn spoken(dir: &Path, who: &str, windows: &[Window]) -> std::io::Result<Option<Spoken>> {
    let Some(files) = kept(dir, who)? else {
        return Ok(None);
    };
    let mut spoken = Spoken {
        away: away(dir, who, windows)?,
        ..Spoken::default()
    };
    let mut broken = vec![false; files.len()];
    for window in without(&spoken.away, windows) {
        let mut cutter = Cutter::default();
        for (place, file) in files.iter().enumerate() {
            let is_before = file.start_ms + FILE_MS < window.start_ms;
            if is_before || window.end_ms.is_some_and(|end| file.start_ms >= end) {
                continue;
            }
            match file.read() {
                Ok(samples) => {
                    spoken.kept.push(Span {
                        start_ms: file.start_ms,
                        end_ms: file.start_ms + samples.len() as i64 / PER_MS,
                    });
                    let (start_ms, samples) = within(file.start_ms, &samples, window);
                    if !samples.is_empty() {
                        spoken.clips.extend(cutter.add(start_ms, samples));
                    }
                }
                Err(err) => {
                    if !broken[place] {
                        eprintln!("a recording cannot be read: {err}");
                    }
                    broken[place] = true;
                }
            }
        }
        spoken.clips.extend(cutter.finish());
    }
    for (place, file) in files.iter().enumerate().filter(|(place, _)| broken[*place]) {
        let next = files.get(place + 1).map(|next| next.start_ms);
        spoken.lost.extend(missing(file.start_ms, next, windows));
    }
    Ok(Some(spoken))
}

/// What was to be recorded and is not in `kept`. A run that dies says nothing of it, and neither
/// does one that could not ask in time whether it may go on.
fn holes(windows: &[Window], mut kept: Vec<Span>) -> Vec<Span> {
    kept.sort_by_key(|span| span.start_ms);
    let mut holes = Vec::new();
    for window in windows {
        let window_end = window.end_ms.unwrap_or(window.start_ms);
        let end = Span {
            start_ms: window_end,
            end_ms: window_end,
        };
        let mut start_ms = window.start_ms;
        for next in kept.iter().chain([&end]) {
            let end_ms = next.start_ms.min(window_end);
            if end_ms - start_ms > HOLE_MS {
                holes.push(Span { start_ms, end_ms });
            }
            start_ms = start_ms.max(next.end_ms);
        }
    }
    holes
}

/// Whose turn it is at the engine. An engine does one thing after the other. Calls wait here for it
/// and not there, where each would lose patience in the end.
pub struct Turns {
    at_once: Semaphore,
    /// For how long a call goes on while others wait. A short one is done by then, and a long one
    /// does not hold them up for hours.
    keeps: Duration,
}

impl Turns {
    /// `at_once` is how many may ask it something at the same time.
    pub fn new(at_once: usize) -> Self {
        Self {
            at_once: Semaphore::new(at_once),
            keeps: Duration::from_secs(300),
        }
    }
}

/// The turn of one call, for as long as it has it.
#[derive(Default)]
struct Turn<'a>(Option<(SemaphorePermit<'a>, Instant)>);

impl<'a> Turn<'a> {
    async fn take(&mut self, turns: &'a Turns) {
        let since = self.0.as_ref().map(|(_, since)| since.elapsed());
        if since.is_some_and(|since| since < turns.keeps) {
            return;
        }
        // It goes to whoever has waited longest, if somebody has.
        self.0 = None;
        if let Ok(turn) = turns.at_once.acquire().await {
            self.0 = Some((turn, Instant::now()));
        }
    }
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

/// Makes the text of a call, or says why there is none now. All calls have the same `turns`.
pub async fn transcribe(
    server: &Server,
    job: &Job,
    audio: &Path,
    key: Option<&str>,
    turns: &Turns,
) -> Result<(), Failure> {
    let other = |why: String| Failure::Other(why);
    let dir = dir_of(audio, &job.call_id).map_err(|err| other(err.to_string()))?;
    let at = job.engine.as_ref();
    let at = at.ok_or_else(|| other("the job names no engine".to_string()))?;
    let engine = Engine::new(at, key).map_err(other)?;
    let heard = tokio::select! {
        heard = listen(job, &dir, &engine, turns) => heard?,
        lost = stay(server, job) => return Err(lost),
    };
    let heard = match heard {
        Ok(heard) => heard,
        Err(reason) => return server.failed(job, reason).await,
    };
    let state = {
        let handed_in = server.transcript(job, &heard);
        tokio::pin!(handed_in);
        tokio::select! {
            state = &mut handed_in => state?,
            // The job is over as soon as the server has the text, and it may say this first.
            _ = stay(server, job) => handed_in.await?,
        }
    };
    let pieces = heard.segments.len();
    eprintln!("{}: {state}, {pieces} pieces of speech", job.call_id);
    // The server does it as well, if both of them have the recordings in the same place.
    if let Err(err) = forget(&dir) {
        eprintln!("{}: the recording is still there: {err}", job.call_id);
    }
    Ok(())
}

/// What everybody said. The inner failure is the reason why nobody can say it now.
async fn listen(
    job: &Job,
    dir: &Path,
    engine: &Engine,
    turns: &Turns,
) -> Result<Result<Heard, &'static str>, Failure> {
    let read = |who: &str| read(dir.to_path_buf(), who.to_string(), job.windows.clone());
    let Some(nobody) = read(NOBODY).await? else {
        eprintln!("{}: there is no recording", job.call_id);
        return Ok(Err("recording_lost"));
    };
    let mut kept = nobody.away;
    let mut heard = Heard::default();
    let mut turn = Turn::default();
    for speaker in &job.speakers {
        let who = &speaker.user_id;
        let spoken = read(who).await?.unwrap_or_default();
        kept.extend(spoken.kept);
        heard.lost.extend(spoken.lost);
        heard.away.extend(spoken.away.into_iter().map(|time| Away {
            speaker: who.clone(),
            time,
        }));
        for clip in spoken.clips {
            if let Some(said) = written(dir, who, &clip, engine.model()) {
                heard.segments.extend(said);
                continue;
            }
            turn.take(turns).await;
            let said = match engine.hear(who, &clip).await {
                Ok(said) => said,
                Err(err) => {
                    eprintln!("{}: {}", job.call_id, err.why());
                    return Ok(Err(err.reason()));
                }
            };
            if let Err(err) = write(dir, who, &clip, engine.model(), &said) {
                eprintln!("{}: this has to be asked again: {err}", job.call_id);
            }
            heard.segments.extend(said);
        }
    }
    let holes = holes(&job.windows, kept);
    if !holes.is_empty() {
        let missing: i64 = holes.iter().map(|hole| hole.end_ms - hole.start_ms).sum();
        eprintln!("{}: {missing} ms were not recorded", job.call_id);
    }
    heard.lost.extend(holes);
    let segments = &mut heard.segments;
    segments.sort_by_key(|segment| (segment.start_ms, segment.end_ms));
    heard.lost.sort_by_key(|span| span.start_ms);
    Ok(Ok(heard))
}

/// It takes a while, and the server hears meanwhile that somebody is at it.
async fn read(dir: PathBuf, who: String, windows: Vec<Window>) -> Result<Option<Spoken>, Failure> {
    let reading = tokio::task::spawn_blocking(move || spoken(&dir, &who, &windows));
    let read = reading.await.map_err(|err| Failure::Other(err.to_string()));
    read?.map_err(|err| Failure::Other(format!("the recordings: {err}")))
}

#[cfg(test)]
mod tests;
