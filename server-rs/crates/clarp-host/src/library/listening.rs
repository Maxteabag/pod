//! What the user has listened to, chapter by chapter. The place in `playback` says where to
//! go on; this says what was played, when, and how much of it all has been heard.
//!
//! A device names each stretch it plays and reports it as it grows, so a report sent twice,
//! or late, is still one stretch.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use clarp_artifacts::projection::{LISTED_TITLE, in_a_list};
use clarp_store_sqlite::listening::{LONGEST_MS, Query as Window, Session, Store};

use super::*;
use crate::bound_privacy::{Reader, may_read, reader_of};

/// The path under an artifact its stretches are reported at.
pub(super) const PATH: &str = "/playback-history";

const MOST_REPORTED: usize = 500;
const MOST_LISTED: usize = 1000;
const LISTED: usize = 100;
/// A stretch this near the end of its chapter reached it.
const END_MS: i64 = 2_000;
/// A chapter counts as heard with its last silence or outro skipped.
const HEARD_PERCENT: f64 = 95.0;

/// The history's own database, opened when first needed.
pub struct Desk {
    path: PathBuf,
    store: Arc<tokio::sync::Mutex<Option<Store>>>,
}

impl Desk {
    pub fn new(path: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            path,
            store: Arc::default(),
        })
    }

    async fn call<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&mut Store) -> Result<T, String> + Send + 'static,
    ) -> Result<T, ApiError> {
        let mut store = self.store.clone().lock_owned().await;
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || {
            if store.is_none() {
                *store = Some(Store::open(&path)?);
            }
            operation(store.as_mut().ok_or("not open")?)
        })
        .await
        .map_err(|error| error.to_string())
        .flatten()
        .map_err(|why| {
            eprintln!("clarp-host: listening history: {why}");
            refused(
                StatusCode::SERVICE_UNAVAILABLE,
                "listening history unavailable",
            )
        })
    }

    pub(crate) async fn maintain(&self) -> Result<(), String> {
        let mut store = self.store.clone().lock_owned().await;
        tokio::task::spawn_blocking(move || match store.as_mut() {
            Some(store) => store.maintain().map_err(|error| error.to_string()),
            None => Ok(()),
        })
        .await
        .map_err(|error| error.to_string())?
    }
}

/// A chapter as something to listen to: a range in a media file.
#[derive(Debug, Clone, PartialEq)]
struct Chapter {
    index: u32,
    title: Option<String>,
    /// Its own file; `None` is the artifact's main one.
    file: Option<String>,
    start_ms: i64,
    duration_ms: Option<i64>,
}

/// The chapters of an audio artifact. One without any is a single range with no title.
struct Book {
    chapters: Vec<Chapter>,
    chaptered: bool,
}

impl Book {
    fn of(artifact: &Artifact) -> Self {
        let payload = artifact.public_payload();
        let whole = payload.get("duration_ms").and_then(Value::as_i64);
        let main = payload.get("url").and_then(Value::as_str);
        let rows = payload.get("chapters").and_then(Value::as_array);
        let mut chapters: Vec<Chapter> = rows
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(index, row)| Chapter {
                index: u32::try_from(index).unwrap_or(u32::MAX),
                title: row["title"].as_str().map(str::to_owned),
                file: row["url"]
                    .as_str()
                    .filter(|url| !url.is_empty() && Some(*url) != main)
                    .map(str::to_owned),
                start_ms: row["start_ms"].as_i64().unwrap_or(0),
                duration_ms: row["duration_ms"].as_i64(),
            })
            .collect();
        if chapters.is_empty() {
            let only = Chapter {
                index: 0,
                title: None,
                file: None,
                start_ms: 0,
                duration_ms: whole,
            };
            return Self {
                chapters: vec![only],
                chaptered: false,
            };
        }
        // A chapter that does not say its length lasts until the next in its file. The last
        // one lasts until the end, which the artifact's length is only where it has one file.
        let one_file = chapters.iter().all(|chapter| chapter.file.is_none());
        let ends: Vec<Option<i64>> = chapters
            .iter()
            .map(|chapter| {
                chapters
                    .iter()
                    .filter(|other| other.file == chapter.file && other.start_ms > chapter.start_ms)
                    .map(|other| other.start_ms)
                    .min()
                    .or(whole.filter(|_| one_file))
            })
            .collect();
        for (chapter, end) in chapters.iter_mut().zip(ends) {
            chapter.duration_ms = chapter
                .duration_ms
                .or_else(|| end.map(|end| (end - chapter.start_ms).max(0)));
        }
        Self {
            chapters,
            chaptered: true,
        }
    }

    /// What the stretches themselves say of an artifact that is gone.
    fn remembered(sessions: &[Session]) -> Self {
        let mut chapters = BTreeMap::new();
        for s in sessions {
            // The latest is first, and is what stands.
            chapters.entry(s.chapter_index).or_insert_with(|| Chapter {
                index: s.chapter_index.unwrap_or(0),
                title: s.chapter_title.clone(),
                // Whether chapters shared a file is not known any more.
                file: s.chapter_index.map(|index| index.to_string()),
                start_ms: s.chapter_start_ms,
                duration_ms: s.chapter_duration_ms,
            });
        }
        Self {
            chaptered: chapters.keys().any(Option::is_some),
            chapters: chapters.into_values().collect(),
        }
    }

    fn chapter(&self, index: Option<u32>) -> Option<&Chapter> {
        match index {
            Some(index) => self.chapters.iter().find(|chapter| chapter.index == index),
            None if self.chaptered => None,
            None => self.chapters.first(),
        }
    }

    /// The chapter of the main file that has this position.
    fn at(&self, position_ms: i64) -> Option<&Chapter> {
        self.chapters
            .iter()
            .filter(|chapter| chapter.file.is_none() && chapter.start_ms <= position_ms)
            .max_by_key(|chapter| chapter.start_ms)
    }
}

/// One stretch as a device reports it.
#[derive(Debug, Clone, PartialEq)]
struct Reported {
    session_id: String,
    chapter_index: Option<u32>,
    started_at_ms: i64,
    ended_at_ms: i64,
    position_start_ms: i64,
    position_end_ms: i64,
    listened_ms: i64,
    duration_ms: Option<i64>,
    completed: bool,
}

impl Reported {
    fn parse(value: &Value) -> Result<Self, String> {
        let whole = |key: &str| {
            value[key]
                .as_i64()
                .filter(|number| (0..=1 << 53).contains(number))
                .ok_or(format!("{key} must be a non-negative integer"))
        };
        let optional = |key: &str| (!value[key].is_null()).then(|| whole(key)).transpose();
        let session_id = value["session_id"]
            .as_str()
            .filter(|id| {
                (1..=64).contains(&id.len())
                    && id
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            })
            .ok_or("session_id must be 1 to 64 letters, digits, - or _")?;
        let reported = Self {
            session_id: session_id.to_owned(),
            chapter_index: optional("chapter_index")?
                .map(|index| {
                    u32::try_from(index)
                        .map_err(|_| "chapter_index must be a non-negative integer".to_owned())
                })
                .transpose()?,
            started_at_ms: whole("started_at_ms")?,
            ended_at_ms: whole("ended_at_ms")?,
            position_start_ms: whole("position_start_ms")?,
            position_end_ms: whole("position_end_ms")?,
            listened_ms: whole("listened_ms")?,
            duration_ms: optional("duration_ms")?,
            completed: match &value["completed"] {
                Value::Null => false,
                Value::Bool(completed) => *completed,
                _ => return Err("completed must be a boolean".into()),
            },
        };
        let lasted = reported.ended_at_ms - reported.started_at_ms;
        if !(0..=LONGEST_MS).contains(&lasted) {
            return Err("ended_at_ms must be 0 to 24 hours after started_at_ms".into());
        }
        if reported.position_end_ms < reported.position_start_ms {
            return Err("position_end_ms must not be before position_start_ms".into());
        }
        Ok(reported)
    }

    /// The stretch as it is kept. A time ahead of the Host's clock ends now.
    fn kept(self, book: &Book, now_ms: i64) -> Session {
        let chapter = match self.chapter_index {
            Some(index) => book.chapter(Some(index)),
            None if book.chaptered => book.at(self.position_start_ms),
            None => book.chapter(None),
        };
        let start_ms = chapter.map_or(0, |chapter| chapter.start_ms);
        let duration_ms = chapter.and_then(|chapter| chapter.duration_ms).or_else(|| {
            self.duration_ms
                .map(|duration| (duration - start_ms).max(0))
        });
        let ahead = (self.ended_at_ms - now_ms).max(0);
        let lasted = self.ended_at_ms - self.started_at_ms;
        let reached = duration_ms.is_some_and(|duration| {
            self.position_end_ms > self.position_start_ms
                && self.position_end_ms >= start_ms + duration - END_MS
        });
        Session {
            chapter_index: self
                .chapter_index
                .or_else(|| chapter.filter(|_| book.chaptered).map(|c| c.index)),
            chapter_title: chapter.and_then(|chapter| chapter.title.clone()),
            chapter_start_ms: start_ms,
            chapter_duration_ms: duration_ms,
            started_at_ms: self.started_at_ms - ahead,
            ended_at_ms: self.ended_at_ms - ahead,
            position_start_ms: self.position_start_ms,
            position_end_ms: self.position_end_ms,
            listened_ms: self.listened_ms.min(lasted),
            completed: self.completed || reached,
            session_id: self.session_id,
            device_id: String::new(),
            client: String::new(),
            artifact_id: String::new(),
            artifact_title: String::new(),
            agent_id: String::new(),
        }
    }
}

/// How much of a range these stretches cover together: what was heard twice counts once.
fn covered(range: (i64, i64), stretches: impl Iterator<Item = (i64, i64)>) -> i64 {
    let mut parts: Vec<_> = stretches
        .map(|(from, to)| (from.max(range.0), to.min(range.1)))
        .filter(|(from, to)| from < to)
        .collect();
    parts.sort_unstable();
    let mut heard = 0;
    let mut reached = range.0;
    for (from, to) in parts {
        heard += (to - from.max(reached)).max(0);
        reached = reached.max(to);
    }
    heard
}

/// To a tenth of a percent, and never 100 while something is unheard.
fn percent(heard_ms: i64, duration_ms: Option<i64>) -> Option<f64> {
    let duration = duration_ms.filter(|duration| *duration > 0)?;
    Some((heard_ms.min(duration) as f64 * 1000.0 / duration as f64).floor() / 10.0)
}

/// How much of one artifact its stretches cover, chapter by chapter.
fn coverage(book: &Book, sessions: &[Session]) -> Value {
    let file_of = |s: &Session| {
        book.chapter(s.chapter_index)
            .and_then(|chapter| chapter.file.as_deref())
    };
    let known = |s: &&Session| s.chapter_index.is_none() || book.chapter(s.chapter_index).is_some();
    let (mut heard_ms, mut whole_ms, mut completed) = (0, Some(0), 0);
    let mut chapters = Vec::new();
    for chapter in &book.chapters {
        let own = || {
            let index = book.chaptered.then_some(chapter.index);
            sessions.iter().filter(move |s| s.chapter_index == index)
        };
        let duration_ms = chapter
            .duration_ms
            .or_else(|| own().find_map(|s| s.chapter_duration_ms));
        let end = duration_ms.map_or(i64::MAX, |duration| chapter.start_ms + duration);
        let of_file = || {
            sessions
                .iter()
                .filter(known)
                .filter(|s| file_of(s) == chapter.file.as_deref())
                .filter(|s| s.position_end_ms > chapter.start_ms && s.position_start_ms < end)
        };
        let heard = covered(
            (chapter.start_ms, end),
            of_file().map(|s| (s.position_start_ms, s.position_end_ms)),
        );
        let share = percent(heard, duration_ms);
        let done = match share {
            Some(share) => share >= HEARD_PERCENT,
            None => own().any(|s| s.completed),
        };
        whole_ms = whole_ms
            .zip(duration_ms)
            .map(|(sum, duration)| sum + duration);
        heard_ms += heard;
        completed += usize::from(done);
        if heard > 0 || own().next().is_some() {
            chapters.push(json!({
                "chapter_index": chapter.index,
                "chapter_title": chapter.title,
                "duration_ms": duration_ms,
                "heard_ms": heard,
                "heard_percent": share,
                "listened_ms": own().map(|s| s.listened_ms).sum::<i64>(),
                "completed": done,
                "last_played_at_ms": own().chain(of_file()).map(|s| s.ended_at_ms).max(),
            }));
        }
    }
    json!({
        "duration_ms": whole_ms,
        "heard_ms": heard_ms,
        "heard_percent": percent(heard_ms, whole_ms),
        "listened_ms": sessions.iter().map(|s| s.listened_ms).sum::<i64>(),
        "completed": completed == book.chapters.len(),
        "first_played_at_ms": sessions.iter().map(|s| s.started_at_ms).min(),
        "last_played_at_ms": sessions.iter().map(|s| s.ended_at_ms).max(),
        "chapter_count": if book.chaptered { book.chapters.len() } else { 0 },
        "chapters_completed": if book.chaptered { completed } else { 0 },
        "chapters": if book.chaptered { chapters } else { Vec::new() },
    })
}

fn shown(s: &Session, title: &str) -> Value {
    json!({
        "session_id": s.session_id,
        "artifact_id": s.artifact_id,
        "artifact_title": title,
        "agent_id": s.agent_id,
        "chapter_index": s.chapter_index,
        "chapter_title": s.chapter_title,
        "chapter_start_ms": s.chapter_start_ms,
        "chapter_duration_ms": s.chapter_duration_ms,
        "started_at_ms": s.started_at_ms,
        "ended_at_ms": s.ended_at_ms,
        "position_start_ms": s.position_start_ms,
        "position_end_ms": s.position_end_ms,
        "listened_ms": s.listened_ms,
        "completed": s.completed,
        "device_id": s.device_id,
        "client": s.client,
    })
}

/// What is asked of the history.
#[derive(Default)]
pub(crate) struct Asked {
    pub artifact_id: Option<String>,
    /// Part of a title, in any case.
    pub search: String,
    pub since_ms: Option<i64>,
    pub until_ms: Option<i64>,
    pub limit: Option<usize>,
}

/// The history as this reader may see it: what they may not read the audio of is left out.
pub(crate) async fn history(app: &App, reader: &Reader, asked: Asked) -> Result<Value, ApiError> {
    let limit = asked.limit.unwrap_or(LISTED);
    if !(1..=MOST_LISTED).contains(&limit) {
        return Err(refused(
            StatusCode::BAD_REQUEST,
            format!("limit must be 1 to {MOST_LISTED}"),
        ));
    }
    let window = Window {
        artifact_id: asked.artifact_id,
        since_ms: asked.since_ms,
        until_ms: asked.until_ms,
    };
    let sessions = app
        .listening
        .call(move |store| store.sessions(&window).map_err(|error| error.to_string()))
        .await?;

    let mut of: HashMap<&str, Vec<Session>> = HashMap::new();
    for session in &sessions {
        of.entry(&session.artifact_id)
            .or_default()
            .push(session.clone());
    }
    let mut fleet = Fleet::of(app);
    let directory = app.fleet.directory();
    let makers: BTreeSet<&str> = of
        .iter()
        .filter(|(id, _)| fleet.holder(id, true).is_none())
        .filter_map(|(_, sessions)| Some(sessions.first()?.agent_id.as_str()))
        .collect();
    if !makers.is_empty() {
        // An archived agent's library is read when it is asked for.
        for member in makers.into_iter().filter_map(|id| directory.by_id(id)) {
            if member.agent.books_if_loaded().is_none() && may_read(reader, &member.record) {
                member.agent.queue().await?;
            }
        }
        libraries::load_owners(app, reader, "").await?;
        fleet = Fleet::of(app);
    }
    let needle = asked.search.to_lowercase();
    // An agent is not told here what the sender of a link calls a thing: it may read that framed.
    let mut unnamed = BTreeSet::new();
    let mut titles: HashMap<&str, String> = HashMap::new();
    let mut summaries = Vec::new();
    for (id, sessions) in &of {
        let Some(latest) = sessions.first() else {
            continue;
        };
        let holder = fleet.holder(id, true);
        let maker = holder.map(|member| &member.record).or_else(|| {
            directory
                .by_id(&latest.agent_id)
                .map(|member| &member.record)
        });
        let readable =
            *reader == Reader::Owner || maker.is_some_and(|maker| may_read(reader, maker));
        if !readable {
            continue;
        }
        let view = holder.map(|member| member.agent.view());
        let artifact = view.as_ref().and_then(|view| view.books.artifacts.any(id));
        let artifact = artifact.map(|artifact| artifact.for_side(side_of(reader)));
        let artifact = artifact.as_deref();
        let title = artifact.map_or(&latest.artifact_title, |artifact| &artifact.title);
        if !title.to_lowercase().contains(&needle) {
            continue;
        }
        let theirs = artifact.is_some_and(|artifact| artifact.from_outside.is_some());
        let theirs = theirs && *reader != Reader::Owner;
        let title = match theirs {
            true => crate::share_links::UNNAMED,
            false => title.as_str(),
        };
        titles.insert(id, in_a_list(title, LISTED_TITLE).into_owned());
        let mut book = artifact.map_or_else(|| Book::remembered(sessions), Book::of);
        if theirs {
            unnamed.insert(*id);
            book.chapters
                .iter_mut()
                .for_each(|chapter| chapter.title = None);
        }
        let mut summary = coverage(&book, sessions);
        summary["artifact_id"] = json!(id);
        summary["artifact_title"] = json!(title);
        summary["agent_id"] = json!(latest.agent_id);
        summaries.push(summary);
    }
    summaries.sort_by_key(|summary| std::cmp::Reverse(summary["last_played_at_ms"].as_i64()));
    let mut rows = sessions.iter().filter_map(|s| {
        let id = s.artifact_id.as_str();
        let mut row = shown(s, titles.get(id)?);
        if unnamed.contains(id) {
            row["chapter_title"] = Value::Null;
        }
        Some(row)
    });
    let listed: Vec<Value> = rows.by_ref().take(limit).collect();
    let more = rows.next().is_some();
    Ok(json!({ "sessions": listed, "more": more, "coverage": summaries }))
}

/// `GET /artifacts/playback-history`.
pub(super) async fn read(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let text = |key: &str| {
        query
            .get(key)
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
    };
    let number = |key: &str| {
        text(key)
            .map(|value| {
                value
                    .parse::<i64>()
                    .ok()
                    .filter(|n| *n >= 0)
                    .ok_or_else(|| {
                        refused(
                            StatusCode::BAD_REQUEST,
                            format!("{key} must be a non-negative integer"),
                        )
                    })
            })
            .transpose()
    };
    let asked = Asked {
        artifact_id: text("artifact_id").map(str::to_owned),
        search: text("search").unwrap_or_default().to_owned(),
        since_ms: number("since_ms")?,
        until_ms: number("until_ms")?,
        limit: number("limit")?.map(|limit| usize::try_from(limit).unwrap_or(usize::MAX)),
    };
    let reader = reader_of(&app, Some(&principal), &headers).await?;
    history(&app, &reader, asked).await.map(Json)
}

/// `PUT /artifacts/<id>/playback-history`: a device's stretches of this artifact.
pub(super) async fn write(
    app: &App,
    id: &str,
    body: &[u8],
    principal: &Principal,
    headers: &HeaderMap,
) -> Result<Value, ApiError> {
    let (member, device_id) = playback::listened_by_user(app, id, principal, headers).await?;
    let fields = object(body)?;
    let reported = fields
        .get("sessions")
        .and_then(Value::as_array)
        .filter(|sessions| (1..=MOST_REPORTED).contains(&sessions.len()))
        .ok_or_else(|| {
            refused(
                StatusCode::BAD_REQUEST,
                format!("sessions must be a list of 1 to {MOST_REPORTED}"),
            )
        })?
        .iter()
        .enumerate()
        .map(|(at, value)| {
            Reported::parse(value)
                .map_err(|why| refused(StatusCode::BAD_REQUEST, format!("sessions[{at}].{why}")))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let client = match crate::client_events::telemetry_client(headers) {
        Ok(Some(client)) => client.platform.chars().take(32).collect(),
        _ => String::new(),
    };
    let view = member.agent.view();
    let artifact = view
        .books
        .artifacts
        .get(id)
        .ok_or_else(|| refused(StatusCode::NOT_FOUND, "artifact not found"))?;
    // The times are of what was played. The words are the artifact's own: its agent may read this
    // history, and is given none of what others in an organization wrote.
    let (book, own) = (Book::of(&artifact.as_shown()), Book::of(artifact));
    let now = app.clock.now_ms();
    let kept = |stretch: Reported| {
        let stretch = stretch.kept(&book, now);
        let chapter = own.chapter(stretch.chapter_index);
        Session {
            device_id: device_id.clone(),
            client: client.clone(),
            artifact_id: id.to_owned(),
            artifact_title: in_a_list(&artifact.title, LISTED_TITLE).into_owned(),
            agent_id: member.record.agent_id.clone(),
            chapter_title: chapter.and_then(|chapter| chapter.title.clone()),
            ..stretch
        }
    };
    let sessions: Vec<Session> = reported.into_iter().map(kept).collect();
    let named: BTreeSet<_> = sessions.iter().map(|s| &s.session_id).collect();
    let recorded = named.len();
    app.listening
        .call(move |store| store.record(&sessions).map_err(|error| error.to_string()))
        .await?;
    Ok(json!({ "recorded": recorded }))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn book(payload: Value) -> Book {
        let artifact: Artifact = serde_json::from_value(json!({
            "artifact_id": "book", "agent_id": "a", "session": "s", "type": "audio",
            "title": "Book", "summary": "", "status": "ready", "reference_id": "",
            "created_at": 1, "updated_at": 2, "payload": payload
        }))
        .unwrap();
        Book::of(&Artifact {
            audio_chapters_validated: true,
            ..artifact
        })
    }

    fn heard(book: &Book, chapter: Option<u32>, from: i64, to: i64) -> Session {
        let id = format!("{chapter:?}-{from}-{to}").replace(['(', ')'], "");
        let value = json!({"session_id": id, "chapter_index": chapter,
            "started_at_ms": 1_000_000, "ended_at_ms": 1_000_000 + (to - from) / 2,
            "position_start_ms": from, "position_end_ms": to, "listened_ms": (to - from) / 2});
        Reported::parse(&value).unwrap().kept(book, 9_000_000)
    }

    #[test]
    fn what_was_heard_twice_counts_once_in_each_chapter_of_a_file() {
        let book = book(
            json!({"url": "/media/m", "duration_ms": 100_000, "chapters": [
                {"title": "One", "start_ms": 0}, {"title": "Two", "start_ms": 40_000},
                {"title": "Three", "start_ms": 60_000}
            ]}),
        );
        let sessions = [
            heard(&book, Some(0), 0, 20_000),
            heard(&book, Some(0), 10_000, 30_000),
            // Reported under the first chapter, and on into the second.
            heard(&book, Some(0), 35_000, 60_000),
            // The Host finds the chapter where the device does not say.
            heard(&book, None, 45_000, 50_000),
        ];
        assert_eq!(sessions[3].chapter_index, Some(1));
        assert_eq!(sessions[3].chapter_title.as_deref(), Some("Two"));
        let all = coverage(&book, &sessions);
        assert_eq!(all["duration_ms"], 100_000);
        assert_eq!(all["heard_ms"], 55_000);
        assert_eq!(all["heard_percent"], 55.0);
        assert_eq!(all["listened_ms"], 35_000);
        assert_eq!(all["chapter_count"], 3);
        assert_eq!(all["chapters_completed"], 1);
        assert_eq!(all["completed"], false);
        let chapters = all["chapters"].as_array().unwrap();
        assert_eq!(chapters.len(), 2, "the third was never played");
        assert_eq!(chapters[0]["heard_ms"], 35_000);
        assert_eq!(chapters[0]["heard_percent"], 87.5);
        assert_eq!(chapters[1]["heard_percent"], 100.0);
        assert_eq!(chapters[1]["listened_ms"], 2_500);
        assert_eq!(chapters[1]["completed"], true);
    }

    #[test]
    fn chapters_in_their_own_files_and_audio_without_chapters_are_measured_apart() {
        let tracks = book(
            json!({"url": "/media/a", "duration_ms": 30_000, "chapters": [
                {"title": "One", "start_ms": 0, "duration_ms": 10_000, "url": "/media/a"},
                {"title": "Two", "start_ms": 0, "url": "/media/b"}
            ]}),
        );
        let mut second = heard(&tracks, Some(1), 0, 5_000);
        assert_eq!(second.chapter_duration_ms, None);
        second.chapter_duration_ms = Some(20_000);
        let all = coverage(&tracks, &[heard(&tracks, Some(0), 0, 9_000), second]);
        assert_eq!(all["chapters"][0]["heard_percent"], 90.0);
        assert_eq!(all["chapters"][1]["heard_percent"], 25.0);
        assert_eq!(all["heard_ms"], 14_000);
        // A chapter that is gone is history, not coverage.
        let gone = coverage(&tracks, &[heard(&tracks, Some(7), 0, 9_000)]);
        assert_eq!(
            (&gone["heard_ms"], &gone["listened_ms"]),
            (&json!(0), &json!(4_500))
        );

        let song = book(json!({"url": "/media/s", "duration_ms": 10_000}));
        let whole = heard(&song, None, 0, 9_800);
        assert!(whole.completed && whole.chapter_index.is_none());
        let all = coverage(&song, std::slice::from_ref(&whole));
        assert_eq!(
            (&all["completed"], &all["chapters"]),
            (&json!(true), &json!([]))
        );
        assert_eq!(all["heard_percent"], 98.0);
        // The stretches alone still say it when the artifact is gone.
        let left = coverage(&Book::remembered(std::slice::from_ref(&whole)), &[whole]);
        assert_eq!(left["heard_percent"], 98.0);
    }

    #[test]
    fn a_wrong_clock_ends_now_and_malformed_stretches_are_refused() {
        let song = book(json!({"url": "/media/s"}));
        let good = json!({"session_id": "a-1", "started_at_ms": 5_000, "ended_at_ms": 8_000,
            "position_start_ms": 0, "position_end_ms": 6_000, "listened_ms": 9_999, "duration_ms": 60_000});
        let kept = Reported::parse(&good).unwrap().kept(&song, 7_000);
        assert_eq!((kept.started_at_ms, kept.ended_at_ms), (4_000, 7_000));
        assert_eq!(
            (kept.listened_ms, kept.chapter_duration_ms),
            (3_000, Some(60_000))
        );
        assert!(!kept.completed);
        for (key, bad) in [
            ("session_id", json!("")),
            ("session_id", json!("a b")),
            ("session_id", json!("x".repeat(65))),
            ("started_at_ms", Value::Null),
            ("ended_at_ms", json!(4_999)),
            ("ended_at_ms", json!(5_001 + LONGEST_MS)),
            ("position_start_ms", json!(6_001)),
            ("position_end_ms", json!(1.5)),
            ("listened_ms", json!(-1)),
            ("duration_ms", json!("1")),
            ("chapter_index", json!(1_u64 << 32)),
            ("completed", json!(1)),
        ] {
            let mut value = good.clone();
            value[key] = bad;
            assert!(Reported::parse(&value).is_err(), "{value}");
        }
    }
}
