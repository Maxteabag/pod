//! Keeps the user's place in an audio artifact on its Host, so that every device goes on
//! from it: a reporter for whichever player has the artifact open, and the in-app player's
//! own watch.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use clarp_core::endpoint::percent_encode_segment;
use clarp_core::listening::{Listening, Stretch};
use clarp_core::playback_progress::{Pace, Place, Report};
use clarp_net::{ApiClient, ApiReply};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use super::{Kind, NOW, Playing, audio, now_ms, places, platform};

/// How long one report may take, and how long quitting waits for the last one.
const ANSWER: Duration = Duration::from_secs(10);
const QUIT: Duration = Duration::from_secs(1);
/// How many of this device's own places are remembered, to know them when the Host tells of them.
const OWN: usize = 16;
/// What was listened to goes along with a place, or this long after it.
const HISTORY: Duration = Duration::from_secs(12);
/// How many stretches wait for a Host that is away; the oldest go first.
const WAITING: usize = 200;
/// How often a place that only this computer keeps is written while it plays.
const HERE: Duration = Duration::from_secs(5);

thread_local! {
    /// Reports still on their way when their player is gone.
    static LEAVING: RefCell<Vec<JoinHandle<()>>> = const { RefCell::new(Vec::new()) };
}

/// Reports one artifact's places to its Host, one at a time and the newest only. Dropping it
/// sends what still waits.
pub(crate) struct Reporter {
    reports: mpsc::UnboundedSender<(Report, Vec<Stretch>)>,
    /// `None` where the Host keeps no history.
    listening: Option<Mutex<Listening>>,
    own: Arc<Mutex<VecDeque<Place>>>,
}

impl Reporter {
    /// `None` where the artifact's Host keeps no places.
    pub fn for_artifact(engine: &clarp_engine::Engine, id: &str) -> Option<Self> {
        let (base, token) = engine.playback_place_endpoint(id)?;
        let history = engine.keeps_playback_history(id);
        Some(Self::start(&platform::runtime::handle(), base, &token, id, history))
    }

    fn start(runtime: &tokio::runtime::Handle, base: url::Url, token: &str, id: &str, history: bool) -> Self {
        let (reports, queue) = mpsc::unbounded_channel();
        let (answer, answers) = mpsc::unbounded_channel();
        let api = ApiClient::new(runtime.clone(), move |reply| {
            let _ = answer.send(reply);
        });
        api.set_endpoint(base, token);
        let path = format!("/artifacts/{}", percent_encode_segment(id));
        let task = runtime.spawn(deliver(queue, Host { api, answers, path, asked: 0 }));
        LEAVING.with_borrow_mut(|tasks| {
            tasks.retain(|task| !task.is_finished());
            tasks.push(task);
        });
        Self { reports, listening: history.then(Mutex::default), own: Arc::default() }
    }

    /// The player is at `place`, and plays on from there at `rate` or not.
    pub fn report(&self, place: Place, settled: bool, playing: bool, rate: f64) {
        let at_ms = now_ms();
        let heard = self.listening.as_ref().map_or_else(Vec::new, |listening| {
            listening.lock().unwrap_or_else(PoisonError::into_inner).hear(&place, playing, rate, at_ms)
        });
        let mut own = self.own.lock().unwrap_or_else(PoisonError::into_inner);
        if own.len() == OWN {
            own.pop_front();
        }
        own.push_back(place);
        let _ = self.reports.send((Report { place, settled, at_ms }, heard));
    }

    /// Whether this device reported this place itself.
    pub fn is_own(&self, place: &Place) -> bool {
        self.own.lock().unwrap_or_else(PoisonError::into_inner).contains(place)
    }
}

/// The app is about to exit: the last places get a moment to arrive.
pub(super) fn drain() {
    let tasks = LEAVING.take();
    if tasks.iter().all(JoinHandle::is_finished) {
        return;
    }
    let (done, wait) = std::sync::mpsc::channel();
    platform::runtime::handle().spawn(async move {
        for task in tasks {
            let _ = task.await;
        }
        let _ = done.send(());
    });
    let _ = wait.recv_timeout(QUIT);
}

struct Host {
    api: ApiClient,
    answers: mpsc::UnboundedReceiver<ApiReply>,
    path: String,
    asked: u64,
}

enum Outcome {
    Kept,
    /// The Host was not reached, or could not store it.
    Failed,
    /// The Host will not take a place from this device.
    Refused,
}

impl Host {
    async fn put(&mut self, what: &str, body: Value) -> Outcome {
        self.asked += 1;
        let asked = self.asked.to_string();
        self.api.put_json(&asked, &format!("{}/{what}", self.path), body);
        let answers = &mut self.answers;
        let answer = tokio::time::timeout(ANSWER, async move {
            while let Some(reply) = answers.recv().await {
                match reply {
                    ApiReply::Json { tag, .. } if tag == asked => return Outcome::Kept,
                    ApiReply::Failed { tag, status, .. } if tag == asked => {
                        return if (400..500).contains(&status) && !matches!(status, 408 | 429) {
                            Outcome::Refused
                        } else {
                            Outcome::Failed
                        };
                    }
                    _ => {}
                }
            }
            Outcome::Failed
        });
        answer.await.unwrap_or(Outcome::Failed)
    }
}

async fn deliver(mut reports: mpsc::UnboundedReceiver<(Report, Vec<Stretch>)>, mut host: Host) {
    let mut pace = Pace::default();
    let mut heard: VecDeque<Stretch> = VecDeque::new();
    let mut heard_due: Option<Instant> = None;
    loop {
        let now = Instant::now();
        let history = heard_due.map(|due| due.saturating_duration_since(now));
        let next = match pace.wait(now).into_iter().chain(history).min() {
            None => Some(reports.recv().await),
            Some(wait) => tokio::time::timeout(wait, reports.recv()).await.ok(),
        };
        let closing = match next {
            Some(Some((report, stretches))) => {
                pace.add(report);
                for stretch in stretches {
                    heard.retain(|waiting| waiting.id != stretch.id);
                    heard.push_back(stretch);
                    heard_due.get_or_insert(Instant::now() + HISTORY);
                }
                heard.drain(..heard.len().saturating_sub(WAITING));
                continue;
            }
            Some(None) => true,
            None => false,
        };
        let now = Instant::now();
        let place_due = closing || pace.wait(now).is_some_and(|wait| wait.is_zero());
        if place_due && let Some((report, late)) = pace.take(now) {
            match host.put("playback-progress", report.place.report(late)).await {
                Outcome::Kept => {}
                Outcome::Failed => pace.failed(report, Instant::now()),
                Outcome::Refused => return,
            }
        }
        if !heard.is_empty() {
            let sessions: Vec<_> = heard.iter().map(Stretch::report).collect();
            heard_due = match host.put("playback-history", json!({ "sessions": sessions })).await {
                Outcome::Failed => Some(Instant::now() + HISTORY),
                Outcome::Kept | Outcome::Refused => {
                    heard.clear();
                    None
                }
            };
        }
        if closing {
            return;
        }
    }
}

/// What the in-app player's audio is doing.
#[derive(Debug, Clone, Copy, PartialEq)]
enum State {
    Playing,
    Paused,
    Ended,
}

#[derive(Debug, Clone, Copy)]
struct Seen {
    state: State,
    place: Place,
    rate: f64,
    at: Instant,
}

/// Whether what is seen now is worth a report, and whether the user settled there. An item
/// that was opened and never played has not moved the user.
fn news(before: Option<&Seen>, now: &Seen) -> Option<bool> {
    let Some(before) = before else {
        return (now.state == State::Playing).then_some(false);
    };
    match now.state {
        State::Playing => {
            let played = if before.state == State::Playing {
                now.at.duration_since(before.at).as_secs_f64() * before.rate
            } else {
                0.0
            };
            let moved = (now.place.position - before.place.position - played).abs() > 3.0;
            Some(moved || before.place.chapter != now.place.chapter)
        }
        State::Paused => (before.state != State::Paused || !before.place.near(&now.place)).then_some(true),
        State::Ended => (before.state != State::Ended).then_some(true),
    }
}

/// Follows the audio item in the in-app player.
pub(super) struct Watch {
    id: String,
    reporter: Option<Reporter>,
    seen: Option<Seen>,
    /// The newest place known from the Host.
    known_ms: i64,
    /// Names the place when only this computer keeps it, and when it was
    /// written last.
    here: Option<(String, Option<Instant>)>,
    _timer: slint::Timer,
}

impl Watch {
    pub(super) fn new(id: &str, known_ms: i64, here: Option<String>) -> Self {
        let timer = slint::Timer::default();
        timer.start(slint::TimerMode::Repeated, Duration::from_secs(1), tick);
        Self { id: id.to_owned(), reporter: None, seen: None, known_ms, here: here.map(|scope| (scope, None)), _timer: timer }
    }
}

fn tick() {
    if let Some(app) = crate::app() {
        look(&app);
    }
}

/// Looks at the player now: on the clock, and once more as it closes.
pub(super) fn look(app: &crate::App) {
    let follow = NOW.with_borrow_mut(|now| {
        let p = now.as_mut()?;
        let id = p.watch.as_ref()?.id.clone();
        let engine = app.engine.try_borrow().ok()?;
        let state = state(p);
        let watch = p.watch.as_mut()?;
        let kept = engine.playback_place(&id);
        let newer = kept.filter(|kept| kept.updated_at_ms > watch.known_ms);
        watch.known_ms = newer.map_or(watch.known_ms, |kept| kept.updated_at_ms);
        let (state, position, duration) = state?;
        let row = engine.artifact_row(&id)?;
        let place = audio::place_at(&row, &p.path, position, duration, state == State::Ended);
        let seen = Seen { state, place, rate: p.rate, at: Instant::now() };
        if state == State::Playing {
            p.start = None;
        }
        // Another device went on from here while this one was paused.
        if state == State::Paused
            && let Some(kept) = newer
            && !watch.reporter.as_ref().is_some_and(|own| own.is_own(&kept.place))
            && !kept.place.finished
            && let Some((path, at)) = audio::kept_media(&row, &kept.place)
            && path == p.path
        {
            let place = Place { position: at, ..place };
            watch.seen = watch.seen.map(|seen| Seen { place, ..seen });
            return Some(at);
        }
        let news = news(watch.seen.as_ref(), &seen);
        if let Some((scope, written)) = &mut watch.here {
            let due = |settled: bool| settled || written.is_none_or(|at| at.elapsed() >= HERE);
            if news.is_some_and(due) {
                places::keep(scope, &place);
                *written = Some(Instant::now());
            }
        } else if let Some(settled) = news {
            if watch.reporter.is_none() {
                watch.reporter = Reporter::for_artifact(&engine, &id);
            }
            if let Some(reporter) = &watch.reporter {
                reporter.report(place, settled, state == State::Playing, p.rate);
            }
        }
        if state == State::Playing || watch.seen.is_some() {
            watch.seen = Some(seen);
        }
        None
    });
    if let Some(at) = follow {
        super::seek_to(at);
    }
}

/// The state, position and length of the item, while they mean where the user is.
fn state(p: &Playing) -> Option<(State, f64, Option<f64>)> {
    use platform::audio::MediaState;
    if p.kind != Kind::Audio || p.drag.is_some() || p.seek.moving() {
        return None;
    }
    let length = |seconds: f64| (seconds > 0.0).then_some(seconds);
    if p.ticker.is_none() {
        let s = &p.state;
        if p.video.is_none() || !s.loaded || s.seeking || s.buffering || s.failed.is_some() {
            return None;
        }
        let state = if s.ended { State::Ended } else if s.paused { State::Paused } else { State::Playing };
        return Some((state, s.position.max(0.0), length(s.duration).or(length(p.length))));
    }
    platform::audio::with(|audio| {
        if let Some(media) = audio.media().filter(|m| m.artifact == p.artifact) {
            let state = match media.state {
                MediaState::Playing => State::Playing,
                MediaState::Paused => State::Paused,
                MediaState::Preparing | MediaState::Failed(_) => return None,
            };
            let at = media.position().as_secs_f64();
            return Some((state, length(p.length).map_or(at, |end| at.min(end)), length(p.length)));
        }
        audio.media_ended(&p.artifact).then(|| (State::Ended, p.length, length(p.length)))
    })
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn place(position: f64) -> Place {
        Place { position, duration: Some(60.0), chapter: None, finished: false }
    }

    #[test]
    fn opening_is_no_news_and_seeks_pauses_and_the_end_settle() {
        let start = Instant::now();
        let seen = |state, position, after| Seen {
            state, place: place(position), rate: 2.0, at: start + Duration::from_secs(after),
        };
        assert_eq!(news(None, &seen(State::Paused, 5.0, 0)), None);
        assert_eq!(news(None, &seen(State::Playing, 5.0, 0)), Some(false));
        let playing = seen(State::Playing, 5.0, 0);
        assert_eq!(news(Some(&playing), &seen(State::Playing, 7.0, 1)), Some(false), "at double speed");
        assert_eq!(news(Some(&playing), &seen(State::Playing, 30.0, 1)), Some(true));
        assert_eq!(news(Some(&playing), &seen(State::Paused, 7.0, 1)), Some(true));
        assert_eq!(news(Some(&playing), &seen(State::Ended, 60.0, 1)), Some(true));
        let paused = seen(State::Paused, 7.0, 1);
        assert_eq!(news(Some(&paused), &seen(State::Paused, 7.1, 9)), None);
        assert_eq!(news(Some(&paused), &seen(State::Paused, 20.0, 9)), Some(true));
        assert_eq!(news(Some(&paused), &seen(State::Playing, 7.0, 99)), Some(false));
    }

    /// Answers each request with the next status, and hands over its first line and body.
    async fn host(listener: tokio::net::TcpListener, statuses: &[u16], heard: mpsc::UnboundedSender<(String, Value)>) {
        for status in statuses {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut part = [0; 1024];
            let (head, body) = loop {
                let read = socket.read(&mut part).await.unwrap();
                request.extend_from_slice(&part[..read]);
                let text = String::from_utf8_lossy(&request).into_owned();
                if let Some((head, body)) = text.split_once("\r\n\r\n")
                    && let Ok(body) = serde_json::from_str(body)
                {
                    break (head.lines().next().unwrap().to_owned(), body);
                }
                assert!(read > 0, "{text}");
            };
            heard.send((head, body)).unwrap();
            let answer = format!(
                "HTTP/1.1 {status} x\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
            );
            socket.write_all(answer.as_bytes()).await.unwrap();
        }
    }

    #[test]
    fn a_closed_player_still_sends_its_newest_place_and_a_refusal_ends_the_reports() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (sender, mut heard) = mpsc::unbounded_channel();
        let listener = runtime.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let base = url::Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        runtime.spawn(host(listener, &[200, 200, 403], sender));
        let mut next = || {
            runtime.block_on(async { tokio::time::timeout(Duration::from_secs(5), heard.recv()).await }).unwrap().unwrap()
        };
        let reporter = Reporter::start(runtime.handle(), base.clone(), "token", "a book", false);
        reporter.report(place(1.0), false, true, 1.0);
        let (line, body) = next();
        assert_eq!(line, "PUT /artifacts/a%20book/playback-progress HTTP/1.1");
        assert_eq!(body, place(1.0).report(None));
        reporter.report(place(2.0), false, true, 1.0);
        reporter.report(place(3.0), false, true, 1.0);
        assert!(reporter.is_own(&place(2.0)) && !reporter.is_own(&place(4.0)));
        drop(reporter);
        assert_eq!(next().1["position_sec"], 3.0, "only the newest, and without the wait");

        let refused = Reporter::start(runtime.handle(), base, "token", "a book", false);
        refused.report(place(5.0), true, true, 1.0);
        assert_eq!(next().1["position_sec"], 5.0);
        runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), refused.reports.closed()).await.unwrap();
        });
    }
    #[test]
    fn what_was_listened_to_goes_with_the_places_and_again_until_the_host_has_it() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (sender, mut heard) = mpsc::unbounded_channel();
        let listener = runtime.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let base = url::Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        runtime.spawn(host(listener, &[200, 503, 200, 200], sender));
        let mut next = || {
            runtime.block_on(async { tokio::time::timeout(Duration::from_secs(5), heard.recv()).await }).unwrap().unwrap()
        };
        let (reports, queue) = mpsc::unbounded_channel();
        let (answer, answers) = mpsc::unbounded_channel();
        let api = ApiClient::new(runtime.handle().clone(), move |reply| {
            let _ = answer.send(reply);
        });
        api.set_endpoint(base, "token");
        runtime.spawn(deliver(queue, Host { api, answers, path: "/artifacts/book".into(), asked: 0 }));
        let mut listening = Listening::default();
        listening.hear(&place(1.0), true, 1.0, 0);
        let mut send = |position: f64, at_ms: i64| {
            let stretches = listening.hear(&place(position), true, 1.0, at_ms);
            reports.send((Report { place: place(position), settled: true, at_ms }, stretches)).unwrap();
        };
        send(6.0, 5_000);
        assert_eq!(next().0, "PUT /artifacts/book/playback-progress HTTP/1.1");
        let (line, first) = next();
        assert_eq!(line, "PUT /artifacts/book/playback-history HTTP/1.1");
        assert_eq!(first["sessions"][0]["position_end_ms"], 6_000);
        send(9.0, 8_000);
        assert_eq!(next().1["position_sec"], 9.0);
        let (_, again) = next();
        assert_eq!(again["sessions"].as_array().unwrap().len(), 1);
        assert_eq!(again["sessions"][0]["session_id"], first["sessions"][0]["session_id"]);
        assert_eq!(again["sessions"][0]["position_end_ms"], 9_000);
    }
}
