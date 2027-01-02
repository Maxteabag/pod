//! A saved recording gets one request plan, regardless of how many audio
//! uploads it took. A whole reply is authoritative outside verified repairs.
use super::*;
use crate::heard::{JanitorTranscript, RecordingUpload};
use bytes::Bytes;

mod audio;
#[cfg(test)]
mod tests;

#[derive(Clone, Default, Serialize, Deserialize, PartialEq)]
struct Window {
    from: u64,
    to: u64,
    offset: u64,
    speech: Vec<(u64, u64)>,
}

impl Window {
    fn owns(&self, start: f64, end: f64) -> bool {
        let center = self
            .offset
            .saturating_add(((start + end) * 500.0).round() as u64);
        (self.from..self.to).contains(&center)
    }
}

struct Audio {
    window: Window,
    bytes: Bytes,
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Piece {
    window: Window,
    raw: String,
    engine: String,
    backup_for: Option<String>,
    speakers: Vec<(usize, String)>,
    times: Vec<(f64, f64, String)>,
    #[serde(default)]
    uploading: bool,
    retry: bool,
    repeated: bool,
    unheard: bool,
}

impl Piece {
    fn needs_upload(&self, verify: bool) -> bool {
        self.uploading || self.retry || (verify && self.backup_for.is_some())
    }

    /// The interval is in the original recording's time base. Keep original
    /// speaker numbers when projecting its words onto local analysis windows.
    fn project(window: Window, whole: &JanitorTranscript) -> Self {
        let offset = window.offset;
        let mut part = Self {
            window: Window {
                offset: 0,
                ..window
            },
            raw: whole.raw.clone(),
            engine: whole.engine.clone(),
            speakers: whole.speakers.clone(),
            times: whole.times.clone(),
            ..Self::default()
        }
        .trimmed();
        part.window.offset = offset;
        part
    }

    fn reserved(window: Window) -> Self {
        Self {
            window,
            unheard: true,
            repeated: true,
            ..Self::default()
        }
    }

    /// A fresh response's label is local to that response. There is no
    /// identity evidence connecting it to a voice in the original recording.
    fn replacement(window: Window, answer: JanitorTranscript, repeated: bool) -> Self {
        Self {
            window,
            engine: answer.engine,
            backup_for: answer.backup_for,
            times: answer.times,
            raw: answer.raw,
            repeated,
            ..Self::default()
        }
        .trimmed()
    }

    fn trimmed(mut self) -> Self {
        if self.times.is_empty() {
            return self;
        }
        let offset = self.window.offset as f64 / 1000.0;
        let mut retained = Vec::new();
        let mut labels = Vec::new();
        let mut text = String::new();
        let mut cursor = 0;
        let mut aligned = true;
        let mut first = None;
        let mut last = 0;
        for (idx, (start, end, word)) in self.times.iter().enumerate() {
            let position = self.raw[cursor..].find(word).map(|i| cursor + i);
            if let Some(i) = position {
                cursor = i + word.len();
            } else {
                aligned = false;
            }
            if !self.window.owns(*start, *end) {
                continue;
            }
            if first.is_none() {
                first = position;
            }
            last = cursor;
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(word);
            retained.push((start + offset, end + offset, word.clone()));
            if self.speakers.len() == self.times.len() {
                labels.push(self.speakers[idx].clone());
            }
        }
        if retained.len() != self.times.len() {
            self.raw = match first {
                Some(i) if aligned => self.raw[i..last].to_owned(),
                _ => text,
            };
            self.speakers = labels;
        }
        self.times = retained;
        self
    }

    pub(super) fn local_range(&self) -> Option<(u64, u64, String)> {
        self.backup_for
            .as_ref()
            .map(|_| (self.window.from, self.window.to, self.engine.clone()))
    }

    pub(super) fn gap(&self) -> Option<(u64, u64)> {
        self.unheard.then_some((self.window.from, self.window.to))
    }

    pub(super) fn evidence(&self, index: usize) -> Value {
        json!({"index":index,"start_ms":self.window.from,"end_ms":self.window.to,
            "speech_ms":self.window.speech,"text":self.raw,"engine":self.engine,
            "local_backup":self.backup_for.is_some(),"repeated":self.repeated})
    }
}

pub(super) fn check(parts: &mut [Piece], missing: &[usize]) -> Result<bool, &'static str> {
    let mut seen = std::collections::HashSet::new();
    if missing.iter().any(|&i| i >= parts.len() || !seen.insert(i)) {
        return Err("invalid_missing_piece");
    }
    for &i in missing {
        let part = &mut parts[i];
        if part.repeated || part.backup_for.is_some() {
            part.unheard = true;
        } else {
            part.retry = true;
        }
    }
    Ok(parts.iter().any(|p| p.retry))
}

fn join(parts: &[Piece]) -> JanitorTranscript {
    let mut raw = String::new();
    let mut speakers = Vec::new();
    let mut times = Vec::new();
    let labeled = parts.iter().any(|p| !p.speakers.is_empty());
    for part in parts {
        if !raw.is_empty() && !part.raw.is_empty() {
            raw.push('\n');
        }
        raw.push_str(&part.raw);
        times.extend(part.times.iter().cloned());
        if labeled && part.speakers.is_empty() && !part.raw.is_empty() {
            speakers.push((0, part.raw.clone()));
        } else {
            speakers.extend(part.speakers.iter().cloned());
        }
    }
    let source = parts
        .iter()
        .find(|p| p.backup_for.is_some())
        .or_else(|| parts.iter().find(|p| !p.engine.is_empty()))
        .unwrap_or(&parts[0]);
    JanitorTranscript {
        raw,
        engine: source.engine.clone(),
        backup_for: source.backup_for.clone(),
        times,
        speakers,
    }
}

async fn log_replay(app: &App, job: &Review, part: Option<usize>) -> Result<(), &'static str> {
    let member = janitor(app).ok_or("janitor_unavailable")?;
    let (what, key) = match part {
        Some(i) => (
            format!("part {} of the recording", i + 1),
            format!("part-{i}"),
        ),
        None => ("the recording".into(), "whole".into()),
    };
    let title = job.id.clone();
    let title = store::access(app, move |_, db| Ok(store::find(db, &title)?.title))
        .await
        .map_err(|_| "recording_removed")?;
    member.agent.note(
        format!("review-replay:{}:{key}",job.id),
        format!("{title} · After a restart I sent {what} again because the first reply wasn’t saved.")
    ).await.map_err(|_|"journal_unavailable")?;
    Ok(())
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Source {
    Started,
    Complete(JanitorTranscript),
    Split,
}

impl Source {
    fn needs_upload(&self, verify: bool) -> bool {
        matches!(self, Self::Started)
            || matches!(self,Self::Complete(heard) if verify && heard.backup_for.is_some())
    }
}

async fn checkpoint(app: &App, job: &Review, index: Option<usize>) -> Result<(), &'static str> {
    let id = job.id.clone();
    let (path, data) = match index {
        Some(i) => (
            format!("$.pieces[{i}]"),
            serde_json::to_string(&job.pieces[i]),
        ),
        None => ("$.source".to_string(), serde_json::to_string(&job.source)),
    };
    let data = data.map_err(|_| "recording_storage")?;
    let retry = job.upload_timed_out.to_string();
    let updated = store::access(app, move |_, db| {
        Ok(db.execute(
            "UPDATE recording_reviews SET body=json_set(body,?,json(?),'$.upload_timed_out',json(?)) WHERE id=?",
            params![path, data, retry, id],
        )?)
    })
    .await
    .map_err(|_| "recording_storage")?;
    if updated != 1 {
        return Err("recording_removed");
    }
    Ok(())
}

/// Record the reservation before network I/O and the receipt before analysis.
/// A restart can resend only the work with no saved result.
async fn original(
    app: &App,
    job: &mut Review,
    bytes: &Bytes,
    kind: &str,
    verify: bool,
    can_split: bool,
) -> Result<(), &'static str> {
    // Resume a previously committed piece plan without submitting the whole file.
    if job.source.is_none() && !job.pieces.is_empty() {
        job.source = Some(Source::Split);
    }
    if matches!(job.source, Some(Source::Started)) {
        log_replay(app, job, None).await?;
    }
    if job.source.as_ref().is_some_and(|s| !s.needs_upload(verify)) {
        return Ok(());
    }
    let previous = job.source.replace(Source::Started);
    checkpoint(app, job, None).await?;
    let result = crate::heard::transcribe_for_janitor(
        app,
        identity(),
        bytes.clone(),
        kind,
        verify,
        RecordingUpload::Whole {
            allow_split: can_split,
            after_timeout: job.upload_timed_out,
        },
    )
    .await;
    job.upload_timed_out = matches!(&result, Err("speech_upload_timeout"));
    job.source = match result {
        Ok(heard) => Some(Source::Complete(heard)),
        Err("speech_upload_timeout" | "retry_smaller") if can_split => Some(Source::Split),
        Err(error) => {
            job.source = previous;
            return Err(error);
        }
    };
    checkpoint(app, job, None).await
}

fn finish_gap(part: &mut Piece) {
    part.uploading = false;
    part.retry = false;
    part.unheard = true;
    part.repeated = true;
}

/// Only an interval requested by the reader, a provisional local interval
/// awaiting verification, or an unprocessed part of a rejected upload crosses
/// the network. Split responses never acquire the whole recording's labels.
async fn request(
    app: &App,
    job: &mut Review,
    index: usize,
    audio: Audio,
    verify: bool,
) -> Result<(), &'static str> {
    let inserted = index == job.pieces.len();
    if inserted {
        job.pieces.push(Piece {
            window: audio.window.clone(),
            ..Default::default()
        });
    } else if job.pieces[index].uploading {
        log_replay(app, job, Some(index)).await?;
    }
    loop {
        let previous = &mut job.pieces[index];
        let retry = previous.retry;
        if !settings(app).is_some_and(|s| s.enabled)
            || !crate::heard::split_for_janitor(app, identity())
        {
            if inserted && !retry {
                job.pieces.pop();
            }
            return Err("speech_settings_changed");
        }
        // Preserve the requested operation and any provisional text until
        // the receipt commits. A reservation alone is never a receipt.
        previous.uploading = true;
        checkpoint(app, job, Some(index)).await?;
        let result = crate::heard::transcribe_for_janitor(
            app,
            identity(),
            audio.bytes.clone(),
            "audio/wav",
            verify || retry,
            RecordingUpload::Part {
                after_timeout: job.upload_timed_out,
            },
        )
        .await;
        job.upload_timed_out = matches!(&result, Err("speech_upload_timeout")) && !retry;
        let answer = match result {
            Ok(value) => value,
            Err(_) if retry => {
                finish_gap(&mut job.pieces[index]);
                return checkpoint(app, job, Some(index)).await;
            }
            Err(error) => {
                if inserted || job.pieces[index].engine.is_empty() {
                    job.pieces.pop();
                } else {
                    job.pieces[index].uploading = false;
                }
                return Err(error);
            }
        };
        let mut part = Piece::replacement(audio.window.clone(), answer, retry);
        let empty = part.raw.trim().is_empty() && !part.window.speech.is_empty();
        if retry && empty {
            finish_gap(&mut job.pieces[index]);
            return checkpoint(app, job, Some(index)).await;
        }
        part.retry = empty && part.backup_for.is_none();
        part.unheard = empty && !part.retry;
        job.pieces[index] = part;
        checkpoint(app, job, Some(index)).await?;
        if !job.pieces[index].retry {
            return Ok(());
        }
    }
}

/// A successful whole hearing is analyzed locally. Its text and voices remain
/// unchanged unless the model identifies an interval needing another hearing.
pub(super) async fn hear(
    app: &App,
    job: &mut Review,
    bytes: Bytes,
    kind: &str,
    verify: bool,
    duration_ms: u64,
) -> Result<JanitorTranscript, &'static str> {
    let can_split = crate::heard::split_for_janitor(app, identity());
    original(app, job, &bytes, kind, verify, can_split).await?;
    let whole = match &job.source {
        Some(Source::Complete(answer)) => Some(answer.clone()),
        Some(Source::Split) => None,
        _ => return Err("missing_speech_receipt"),
    };
    if let Some(answer) = &whole
        && (!can_split
            || answer.backup_for.is_some()
            || (answer.times.is_empty() && !answer.raw.is_empty()))
    {
        return Ok(answer.clone());
    }
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let decoder = tokio::task::spawn_blocking(move || {
        audio::decode(bytes, |item| tx.blocking_send(item).is_ok())
    });
    let mut count = 0;
    while let Some(audio) = rx.recv().await {
        let i = count;
        count += 1;
        if let Some(part) = job.pieces.get(i) {
            if part.window.from != audio.window.from || part.window.to != audio.window.to {
                return Err("changed_audio");
            }
            if !part.needs_upload(verify) {
                continue;
            }
        } else if let Some(original) = &whole {
            job.pieces.push(Piece::project(audio.window, original));
            continue;
        }
        request(app, job, i, audio, verify).await?;
    }
    let complete = decoder.await.ok().flatten().is_some();
    if !complete || count == 0 || count != job.pieces.len() {
        if let Some(original) = whole {
            job.pieces.clear();
            return Ok(original);
        }
        // The whole request was refused and the decoder could not
        // finish. Keep the completed prefix and make the gap explicit.
        // A zero-width final interval denotes an unknown end.
        if count == job.pieces.len() {
            let from = job.pieces.last().map_or(0, |p| p.window.to);
            job.pieces.push(Piece::reserved(Window {
                from,
                to: duration_ms.max(from),
                offset: from,
                speech: Vec::new(),
            }));
        }
    }
    if let Some(answer) = whole
        && !job.pieces.iter().any(|p| p.repeated && !p.unheard)
    {
        return Ok(answer);
    }
    Ok(join(&job.pieces))
}
