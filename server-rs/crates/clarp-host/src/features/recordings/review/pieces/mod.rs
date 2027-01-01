//! A saved recording gets one request plan, regardless of how many audio
//! uploads it took. The overlap is context, not a second set of words.
use super::*;
use crate::heard::JanitorTranscript;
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
    whole: bool,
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
    retry: bool,
    repeated: bool,
    unheard: bool,
}

impl Piece {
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
    let mut next = 0;
    for part in parts {
        if !raw.is_empty() && !part.raw.is_empty() {
            raw.push('\n');
        }
        raw.push_str(&part.raw);
        times.extend(part.times.iter().cloned());
        // Anonymous numbers are local to one provider response.
        speakers.extend(part.speakers.iter().map(|(n, t)| (n + next, t.clone())));
        next += part.speakers.iter().map(|(n, _)| *n).max().unwrap_or(0);
    }
    let source = parts
        .iter()
        .find(|p| p.backup_for.is_some())
        .unwrap_or(&parts[0]);
    JanitorTranscript {
        raw,
        engine: source.engine.clone(),
        backup_for: source.backup_for.clone(),
        times,
        speakers,
    }
}

async fn checkpoint(app: &App, job: &Review, index: usize) -> Result<(), &'static str> {
    let id = job.id.clone();
    let path = format!("$.pieces[{index}]");
    let data = serde_json::to_string(&job.pieces[index]).map_err(|_| "recording_storage")?;
    let updated = store::access(app, move |_, db| {
        Ok(db.execute(
            "UPDATE recording_reviews SET body=json_set(body,?,json(?)) WHERE id=?",
            params![path, data, id],
        )?)
    })
    .await
    .map_err(|_| "recording_storage")?;
    if updated != 1 {
        return Err("recording_removed");
    }
    Ok(())
}

/// Decode with backpressure. Each completed response is committed separately.
/// A restart can decode the source again without buying its transcript twice.
pub(super) async fn hear(
    app: &App,
    job: &mut Review,
    bytes: Bytes,
    kind: &str,
    verify: bool,
) -> Result<JanitorTranscript, &'static str> {
    let direct =
        || crate::heard::transcribe_for_janitor(app, identity(), bytes.clone(), kind, verify);
    if !crate::heard::split_for_janitor(app, identity()) {
        let result = direct().await?;
        job.pieces.clear();
        return Ok(result);
    }
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let encoded = bytes.clone();
    let decoder = tokio::task::spawn_blocking(move || {
        audio::decode(encoded, |item| tx.blocking_send(item).is_ok())
    });
    let mut n = 0;
    while let Some(audio) = rx.recv().await {
        let i = n;
        n += 1;
        let old = job.pieces.get(i);
        if let Some(part) = old {
            if part.window.from != audio.window.from || part.window.to != audio.window.to {
                return Err("changed_audio");
            }
            if !(part.retry || verify && part.backup_for.is_some()) {
                continue;
            }
        }
        loop {
            if !settings(app).is_some_and(|p| p.enabled)
                || !crate::heard::split_for_janitor(app, identity())
            {
                return Err("speech_settings_changed");
            }
            let repeated = job.pieces.get(i).is_some_and(|p| p.retry);
            if repeated {
                // Keep the original words and a visible gap until the new
                // hearing commits. A crash cannot buy another quality retry.
                let prior = &mut job.pieces[i];
                prior.retry = false;
                prior.repeated = true;
                prior.unheard = true;
                checkpoint(app, job, i).await?;
            } else {
                let id = job.id.clone();
                let present = store::access(app, move |_, db| {
                    Ok(db.query_row(
                        "SELECT EXISTS(SELECT 1 FROM recording_reviews WHERE id=?)",
                        [id],
                        |row| row.get::<_, bool>(0),
                    )?)
                })
                .await
                .map_err(|_| "recording_storage")?;
                if !present {
                    return Err("recording_removed");
                }
            }
            let (payload, mime) = if audio.whole {
                (bytes.clone(), kind)
            } else {
                (audio.bytes.clone(), "audio/wav")
            };
            let answer =
                match crate::heard::transcribe_for_janitor(app, identity(), payload, mime, verify)
                    .await
                {
                    Ok(value) => value,
                    Err(_) if repeated => break,
                    Err(error) => return Err(error),
                };
            let mut part = Piece {
                window: audio.window.clone(),
                engine: answer.engine,
                backup_for: answer.backup_for,
                times: answer.times,
                speakers: answer.speakers,
                raw: answer.raw,
                repeated,
                ..Default::default()
            }
            .trimmed();
            let empty = part.raw.trim().is_empty() && !part.window.speech.is_empty();
            if repeated && empty {
                // A second, empty result cannot replace useful partial text.
                break;
            }
            part.retry = empty && part.backup_for.is_none();
            part.unheard = empty && !part.retry;
            if i == job.pieces.len() {
                job.pieces.push(part);
            } else {
                job.pieces[i] = part;
            }
            checkpoint(app, job, i).await?;
            if !job.pieces[i].retry {
                break;
            }
        }
    }
    let complete = decoder.await.ok().flatten().is_some();
    if n == 0 && job.pieces.is_empty() {
        return direct().await;
    }
    if n != job.pieces.len() || !complete {
        return Err("incomplete_decode");
    }
    Ok(join(&job.pieces))
}
