//! During a call: joins it, hears the microphones of the two people and nothing else, and writes
//! down what they say for as long as the organization server keeps saying that it may.
use crate::goodbye::leave;
use crate::presence::{Played, Presence};
use crate::recording::{self, dir_of, is_plain, Recorder, NOBODY};
use crate::server::{Failure, Job, Server, Span, Speaker};
use crate::{two_connections, RATE};
use futures_util::StreamExt;
use livekit::prelude::*;
use livekit::webrtc::audio_stream::native::{NativeAudioStream, NativeAudioStreamOptions};
use livekit::webrtc::stats::RtcStats;
use std::collections::HashMap;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{self, UnboundedReceiver};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::{interval, sleep, MissedTickBehavior};

/// Sound that waits to be written down, in pieces of ten milliseconds.
const WAITING: usize = 500;
/// How often it looks whether somebody is heard.
const LOOK: Duration = Duration::from_millis(100);
/// How long it waits for the first sound of somebody. If they were cut off just then, the other one
/// is to be recorded all the same.
const FIRST_SOUND: Duration = Duration::from_secs(3);

/// Why a run does not go on.
#[derive(Debug)]
pub enum GivenUp {
    /// What it hears cannot be written down.
    Disk(io::Error),
    Other(String),
}

impl fmt::Display for GivenUp {
    fn fmt(&self, to: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Disk(err) => write!(to, "the recordings: {err}"),
            Self::Other(why) => to.write_str(why),
        }
    }
}

impl From<io::Error> for GivenUp {
    fn from(err: io::Error) -> Self {
        Self::Disk(err)
    }
}

impl From<String> for GivenUp {
    fn from(why: String) -> Self {
        Self::Other(why)
    }
}

/// What the organization server wants of this run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Orders {
    since: Instant,
    /// Until when it may write down what it hears, if the server says no more.
    record_until: Option<Instant>,
    go_on: bool,
}

impl Orders {
    fn over() -> Self {
        Self {
            since: Instant::now(),
            record_until: None,
            go_on: false,
        }
    }
}

/// Tells the server that this run is there and whether it hears, and passes on what the server
/// says. Without an answer for as long as the lease is, the run is over.
async fn stay(
    server: &Server,
    job: &Job,
    mut ready: watch::Receiver<bool>,
    orders: watch::Sender<Orders>,
) {
    let lease = Duration::from_millis(job.lease_ms);
    let mut held_until = Instant::now() + lease;
    let mut revision = None;
    loop {
        let is_ready = *ready.borrow_and_update();
        let asked = Instant::now();
        let answer = tokio::select! {
            answer = server.heartbeat(job, is_ready, revision) => answer,
            // The server is to know of it now and not in a few seconds.
            changed = ready.changed() => {
                if changed.is_err() {
                    return;
                }
                revision = None;
                continue;
            }
        };
        match answer {
            Ok(told) => {
                held_until = asked + lease;
                revision = Some(told.revision);
                orders.send_replace(Orders {
                    since: Instant::now(),
                    record_until: told.recording.then_some(held_until),
                    go_on: told.go_on,
                });
                if !told.go_on {
                    return;
                }
            }
            Err(Failure::Other(why)) if Instant::now() < held_until => {
                eprintln!("{}: {why}", job.call_id);
                sleep(Duration::from_millis(500)).await;
            }
            Err(why) => {
                eprintln!("{}: {why}", job.call_id);
                orders.send_replace(Orders::over());
                return;
            }
        }
    }
}

/// Ten milliseconds of one of the speakers, and when they were heard.
struct Sound {
    who: usize,
    samples: Vec<i16>,
    until: Instant,
}

/// How much was played of one of the speakers so far. `None`: they are muted.
struct Count {
    who: usize,
    played: Option<Played>,
    at: Instant,
}

/// What listens to a microphone, until it is dropped.
struct Ear {
    who: usize,
    since: Instant,
    listening: JoinHandle<()>,
    counting: JoinHandle<()>,
}

impl Drop for Ear {
    fn drop(&mut self) {
        self.listening.abort();
        self.counting.abort();
    }
}

/// Passes on how much was played of a microphone. The library fills the time in which nothing
/// arrives, and the sound does not say it. Whether somebody is muted it keeps with the publication:
/// the track says for ever what was so when it came.
fn count(
    publication: &RemoteTrackPublication,
    track: &RemoteAudioTrack,
    who: usize,
    to: mpsc::Sender<Count>,
) -> JoinHandle<()> {
    let (publication, track) = (publication.clone(), track.clone());
    let mut next = interval(LOOK);
    next.set_missed_tick_behavior(MissedTickBehavior::Delay);
    tokio::spawn(async move {
        loop {
            next.tick().await;
            let Ok(stats) = track.get_stats().await else {
                continue;
            };
            let played = stats.iter().find_map(|one| match one {
                RtcStats::InboundRtp(one) => Some(Played {
                    all: one.inbound.total_samples_received,
                    made_up: one.inbound.concealed_samples,
                }),
                _ => None,
            });
            let count = Count {
                who,
                played: played.filter(|_| !publication.is_muted()),
                at: Instant::now(),
            };
            if to.send(count).await.is_err() {
                return;
            }
        }
    })
}

/// Passes on what a microphone sends, until nobody wants it.
fn listen(track: &RemoteAudioTrack, who: usize, to: mpsc::Sender<Sound>) -> JoinHandle<()> {
    let options = NativeAudioStreamOptions {
        queue_size_frames: Some(WAITING),
    };
    let rate = i32::try_from(RATE).unwrap_or_default();
    let mut stream = NativeAudioStream::with_options(track.rtc_track(), rate, 1, options);
    tokio::spawn(async move {
        while let Some(frame) = stream.next().await {
            let sound = Sound {
                who,
                samples: frame.data.into_owned(),
                until: Instant::now(),
            };
            if to.send(sound).await.is_err() {
                return;
            }
        }
    })
}

/// What is written down of a call.
struct Notes<'a> {
    server: &'a Server,
    job: &'a Job,
    dir: PathBuf,
    /// Of each speaker, what they say and whether they are heard.
    people: Vec<(Recorder, Presence)>,
    began: bool,
    /// Since when there is no microphone to record.
    quiet_since: Option<Instant>,
}

impl<'a> Notes<'a> {
    fn new(server: &'a Server, job: &'a Job, dir: PathBuf) -> Self {
        let recorder = |speaker: &Speaker| Recorder::new(&dir, &speaker.user_id, &job.run);
        let people = job.speakers.iter();
        let people = people
            .map(|speaker| (recorder(speaker), Presence::default()))
            .collect();
        Self {
            server,
            job,
            dir,
            people,
            began: false,
            quiet_since: None,
        }
    }

    fn begin(&mut self) -> io::Result<()> {
        if !self.began {
            recording::begin(&self.dir)?;
            self.began = true;
            eprintln!("{}: recording", self.job.call_id);
        }
        Ok(())
    }

    fn note_away(&self, who: &str, time: Span) -> io::Result<()> {
        recording::note_away(&self.dir, who, &self.job.run, time)
    }

    /// `is_quiet`: it may record, and nobody has a microphone on. Later on nothing could tell that
    /// from a run that had died.
    fn quiet(&mut self, is_quiet: bool) -> io::Result<()> {
        let now = Instant::now();
        if is_quiet {
            self.quiet_since.get_or_insert(now);
            return Ok(());
        }
        let since = self.quiet_since.take();
        let since = since.and_then(|since| self.server.time_at(since));
        match (since, self.server.time_at(now)) {
            (Some(start_ms), Some(end_ms)) => self.note_away(NOBODY, Span { start_ms, end_ms }),
            _ => Ok(()),
        }
    }

    /// Nothing is recorded now. What comes later is no part of what came until now.
    fn pause(&mut self) {
        for (recorder, _) in &mut self.people {
            recorder.close();
        }
    }

    /// Writes it down if that was allowed when it was heard. `before` held until `now` came: it is
    /// chance whether a sound or an order is looked at first.
    fn hear(&mut self, sound: &Sound, before: Orders, now: Orders) -> io::Result<()> {
        let held = if sound.until < now.since { before } else { now };
        let is_allowed = held.record_until.is_some_and(|until| sound.until < until);
        let end_ms = self.server.time_at(sound.until).filter(|_| is_allowed);
        let Some(end_ms) = end_ms else {
            self.people[sound.who].0.close();
            return Ok(());
        };
        self.begin()?;
        self.people[sound.who].0.hear(&sound.samples, end_ms)
    }

    /// Takes everything that waits. Most of it was heard while `before` held.
    fn catch_up(
        &mut self,
        sounds: &mut mpsc::Receiver<Sound>,
        before: Orders,
        now: Orders,
    ) -> io::Result<()> {
        while let Ok(sound) = sounds.try_recv() {
            self.hear(&sound, before, now)?;
        }
        Ok(())
    }

    /// `None`: nothing is to come from this person now.
    fn count(&mut self, who: usize, played: Option<Played>, at: Instant) -> io::Result<()> {
        let Some(at_ms) = self.server.time_at(at) else {
            return Ok(());
        };
        let (_, presence) = &mut self.people[who];
        match presence.look(played, at_ms) {
            Some(time) if self.began => self.note_away(&self.job.speakers[who].user_id, time),
            _ => Ok(()),
        }
    }

    /// All of it is on disk when this returns.
    async fn finish(mut self) -> Result<(), GivenUp> {
        self.quiet(false)?;
        let now = Instant::now();
        for who in 0..self.people.len() {
            self.count(who, None, now)?;
        }
        let mut recorders: Vec<_> = self.people.into_iter().map(|(one, _)| one).collect();
        let written = tokio::task::spawn_blocking(move || {
            recorders.iter_mut().for_each(Recorder::finish);
        });
        written.await.map_err(|err| err.to_string().into())
    }
}

/// Which of the speakers this is. Who somebody is, the media server knows from what the
/// organization server signed, and not from what they call themselves.
fn speaker(speakers: &[Speaker], identity: &ParticipantIdentity) -> Option<usize> {
    speakers
        .iter()
        .position(|speaker| speaker.identity == identity.as_str())
}

/// Asks for this track if it is the microphone of a speaker. Their pictures are not asked for.
fn want(speakers: &[Speaker], who: &RemoteParticipant, track: &RemoteTrackPublication) {
    if track.source() == TrackSource::Microphone && speaker(speakers, &who.identity()).is_some() {
        track.set_subscribed(true);
    }
}

/// What is known of a microphone.
#[derive(Clone, Copy)]
struct Microphone {
    /// Since when its track is there. That comes first, and the way for the sound opens after it.
    since: Option<Instant>,
    is_muted: bool,
    /// Whether any sound of its owner has come.
    came: bool,
}

impl Microphone {
    /// Whether nothing that is said into it from now on would be missing.
    fn is_heard(&self, now: Instant) -> bool {
        self.since
            .is_some_and(|since| self.is_muted || self.came || now >= since + FIRST_SOUND)
    }
}

/// Whether every microphone of a speaker that is there is heard. One who has none on yet is not
/// waited for. `came` says of each speaker whether any sound of theirs has come.
fn hears(room: &Room, speakers: &[Speaker], ears: &HashMap<TrackSid, Ear>, came: &[bool]) -> bool {
    let now = Instant::now();
    let people = room.remote_participants();
    people.values().all(|person| {
        let Some(who) = speaker(speakers, &person.identity()) else {
            return true;
        };
        let tracks = person.track_publications();
        let mut microphones = tracks
            .values()
            .filter(|track| track.source() == TrackSource::Microphone);
        microphones.all(|track| {
            let microphone = Microphone {
                since: ears.get(&track.sid()).map(|ear| ear.since),
                is_muted: track.is_muted(),
                came: came[who],
            };
            microphone.is_heard(now)
        })
    })
}

/// Joins the call of this job and stays as long as the server wants. `media_url` is where this
/// machine reaches the media server, if that is another place than where the apps do.
/// `Ok(false)`: it was cut off, and another run has to go on.
pub async fn capture(
    server: &Server,
    job: &Job,
    audio: &Path,
    media_url: Option<&str>,
    closing: watch::Receiver<bool>,
) -> Result<bool, GivenUp> {
    let (ready, is_ready) = watch::channel(false);
    let (order, orders) = watch::channel(Orders {
        go_on: true,
        ..Orders::over()
    });
    let work = attend(server, job, audio, media_url, ready, orders, closing);
    tokio::pin!(work);
    let stay = stay(server, job, is_ready, order);
    tokio::select! {
        done = &mut work => return done,
        () = stay => {}
    }
    // The server wants no more of it. What is there has to be written down.
    work.await
}

/// Goes in, records, and leaves whatever became of that.
async fn attend(
    server: &Server,
    job: &Job,
    audio: &Path,
    media_url: Option<&str>,
    ready: watch::Sender<bool>,
    mut orders: watch::Receiver<Orders>,
    mut closing: watch::Receiver<bool>,
) -> Result<bool, GivenUp> {
    let dir = dir_of(audio, &job.call_id).map_err(|err| err.to_string())?;
    let mut speakers = job.speakers.iter();
    if !speakers.all(|speaker| is_plain(&speaker.user_id)) {
        return Err("a speaker has another name".to_string().into());
    }
    let join = job.join.as_ref();
    let join = join.ok_or_else(|| "the job names no way in".to_string())?;
    let mut options = two_connections();
    options.auto_subscribe = false;
    let url = media_url.unwrap_or(&join.url);
    let connected = tokio::select! {
        connected = Room::connect(url, &join.token, options) => connected,
        _ = orders.wait_for(|orders| !orders.go_on) => return Ok(true),
        _ = closing.wait_for(|closing| *closing) => return Ok(false),
    };
    // What the library says of it may hold the way in.
    let (room, mut events) = connected.map_err(|_| format!("cannot join the call at {url}"))?;
    let notes = Notes::new(server, job, dir);
    let done = record(notes, &room, &mut events, ready, orders, closing).await;
    if !leave(room, events).await {
        eprintln!(
            "{}: the library did not come back from leaving",
            job.call_id
        );
    }
    done
}

async fn record(
    mut notes: Notes<'_>,
    room: &Room,
    events: &mut UnboundedReceiver<RoomEvent>,
    ready: watch::Sender<bool>,
    mut orders: watch::Receiver<Orders>,
    mut closing: watch::Receiver<bool>,
) -> Result<bool, GivenUp> {
    let (server, job) = (notes.server, notes.job);
    let speakers = &job.speakers;
    let (heard, mut sounds) = mpsc::channel(WAITING);
    let (counted, mut counts) = mpsc::channel(WAITING);
    let mut ears: HashMap<TrackSid, Ear> = HashMap::new();
    for person in room.remote_participants().values() {
        for track in person.track_publications().values() {
            want(speakers, person, track);
        }
    }
    let mut connected = true;
    let mut came = vec![false; speakers.len()];
    let mut heard_all = false;
    let mut held = *orders.borrow();
    let whole = loop {
        heard_all = heard_all || hears(room, speakers, &ears, &came);
        let now_is = connected && heard_all;
        ready.send_if_modified(|was| std::mem::replace(was, now_is) != now_is);
        notes.quiet(orders.borrow().record_until.is_some() && notes.began && ears.is_empty())?;
        tokio::select! {
            changed = orders.changed() => {
                let now = *orders.borrow_and_update();
                if changed.is_err() || !now.go_on {
                    break true;
                }
                notes.catch_up(&mut sounds, held, now)?;
                held = now;
                if now.record_until.is_none() {
                    notes.pause();
                } else {
                    notes.begin()?;
                }
            }
            event = events.recv() => match event {
                Some(RoomEvent::TrackPublished { publication, participant }) => {
                    want(speakers, &participant, &publication);
                }
                Some(RoomEvent::TrackSubscribed { track, participant, publication }) => {
                    let who = speaker(speakers, &participant.identity());
                    if let (RemoteTrack::Audio(track), Some(who)) = (&track, who) {
                        let ear = Ear {
                            who,
                            since: Instant::now(),
                            listening: listen(track, who, heard.clone()),
                            counting: count(&publication, track, who, counted.clone()),
                        };
                        ears.insert(publication.sid(), ear);
                    }
                }
                Some(RoomEvent::TrackUnsubscribed { publication, .. }) => {
                    if let Some(ear) = ears.remove(&publication.sid()) {
                        notes.count(ear.who, None, Instant::now())?;
                    }
                }
                Some(RoomEvent::Reconnecting) => connected = false,
                Some(RoomEvent::Reconnected) => connected = true,
                Some(RoomEvent::Disconnected { .. }) | None => break false,
                Some(_) => {}
            },
            Some(sound) = sounds.recv() => {
                came[sound.who] = true;
                let now = *orders.borrow();
                notes.hear(&sound, held, now)?;
            }
            Some(Count { who, played, at }) = counts.recv() => notes.count(who, played, at)?,
            _ = closing.wait_for(|closing| *closing) => break false,
        }
    };
    ready.send_replace(false);
    drop(ears);
    let now = *orders.borrow();
    notes.catch_up(&mut sounds, held, now)?;
    let began = notes.began;
    notes.finish().await?;
    // Whoever is put out does not know yet whether the call is over: the media server may be faster
    // to say so than the organization server. What this one hears now is when the recording ended.
    let whole =
        whole || matches!(server.heartbeat(job, false, None).await, Ok(told) if !told.go_on);
    if whole && began {
        // It can be put together now. If this does not arrive, that begins a little later.
        let _ = server.captured(job).await;
    }
    Ok(whole)
}

#[cfg(test)]
mod tests;
