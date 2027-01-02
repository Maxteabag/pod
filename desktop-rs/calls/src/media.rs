//! The process that carries a call. It is this app's own program, started
//! once more with [`ARGUMENT`]: what the app asks for comes in by the line,
//! and what becomes of it goes out in frames.
//!
//! The library's own words name addresses and secrets of the connection, so
//! nobody hears them.

mod camera;

use std::io::{BufRead, Stdout, stdin, stdout};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use livekit::options::TrackPublishOptions;
use livekit::prelude::*;
use livekit::webrtc::prelude::*;
use livekit::webrtc::stats::RtcStats;
use livekit::webrtc::video_source::{RtcVideoSource, VideoResolution};
use livekit::webrtc::video_source::native::NativeVideoSource;
use livekit::webrtc::video_stream::native::NativeVideoStream;
use livekit::{DisconnectReason, PlatformAudio};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tokio::task::JoinHandle;

use super::points::{self, Planes};
use super::pulse::{Arrived, Dead, Pulse};
use super::voice::Voice;
use super::wishes::Wishes;
use super::{Ask, Heard, Out, Picture, PATIENCE, Them, Trouble, WayIn, Whose, write_heard, write_picture};
use camera::{Camera, Size};

/// Started with this, the app is the process of a call and nothing else.
pub const ARGUMENT: &str = "--call-media";

/// Whoever writes a call down is in its room by a name that begins so.
const SCRIBE: &str = "scribe:";
/// No window draws the other person wider.
const THEIRS: usize = 1_280;
/// One's own picture stands in the corner.
const MINE: usize = 320;
/// How often it is said how loud somebody is.
const LEVELS: Duration = Duration::from_millis(120);
/// How often it is looked whether anything still comes.
const BEAT: Duration = Duration::from_secs(1);
/// How long it may take to go in.
const ENTERS: Duration = Duration::from_secs(15);

/// The way back to the app. It ends when the app is gone.
#[derive(Clone)]
struct Back(Arc<Mutex<Stdout>>);

impl Back {
    fn say(&self, what: Heard) {
        let mut out = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if write_heard(&mut *out, what).is_err() {
            std::process::exit(0);
        }
    }

    fn show(&self, whose: Whose, picture: &Picture) {
        let mut out = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if write_picture(&mut *out, whose, picture).is_err() {
            std::process::exit(0);
        }
    }
}

/// Carries one call, and then ends the process.
pub fn serve() -> ! {
    let (tell, asks) = unbounded_channel();
    std::thread::spawn(move || {
        for line in stdin().lock().lines().map_while(Result::ok) {
            if Ask::read(&line).is_some_and(|ask| tell.send(ask).is_err()) {
                return;
            }
        }
        // That nobody asks any more also tells it to leave.
    });
    let back = Back(Arc::new(Mutex::new(stdout())));
    if let Ok(runtime) = tokio::runtime::Runtime::new() {
        runtime.block_on(carry(asks, back.clone()));
    } else {
        back.say(Heard::Out(Out::Failed));
    }
    // The library's threads may still be at it, and have nothing more to do.
    std::process::exit(0);
}

async fn carry(mut asks: UnboundedReceiver<Ask>, back: Back) {
    let (way_in, wishes) = loop {
        match asks.recv().await {
            Some(Ask::Join { way_in, muted, camera }) => break (way_in, Wishes { muted, speaker: true, camera }),
            Some(Ask::Leave) | None => return back.say(Heard::Out(Out::Left)),
            Some(_) => {}
        }
    };
    let why = match Carried::enter(way_in, wishes, &mut asks, &back).await {
        Ok(mut call) => {
            let why = call.go_on(&mut asks).await;
            call.leave().await;
            why
        }
        Err(why) => why,
    };
    back.say(Heard::Out(why));
}

/// Where the camera's pictures go in, and its track.
type Film = (NativeVideoSource, LocalVideoTrack);

/// A call this process is in.
struct Carried {
    room: Arc<Room>,
    events: UnboundedReceiver<RoomEvent>,
    /// How much has come, once a second.
    arrived: UnboundedReceiver<Arrived>,
    pulse: Pulse,
    dead: Dead,
    voice: Voice,
    /// The library looks for its connection.
    broken: bool,
    /// What was last said of this device's line.
    away: bool,
    audio: Option<PlatformAudio>,
    /// The track, and not what it is published as: where the library has to
    /// go in anew, it publishes the same track once more.
    microphone: Option<LocalAudioTrack>,
    wishes: Wishes,
    /// What would be sent is not what a microphone hears.
    no_microphone: bool,
    camera: Option<Camera>,
    /// It stays when the camera goes off.
    film: Option<Film>,
    /// The same on its way to the others.
    filming: Option<JoinHandle<Option<Film>>>,
    them: Option<Them>,
    levels: (f32, f32),
    back: Back,
}

fn is_person(one: &RemoteParticipant) -> bool {
    !one.identity().as_str().starts_with(SCRIBE)
}

/// Whether there is no microphone. Where a Linux computer has none, what it
/// names first, as its default one, is the sound of its speakers.
fn has_no_microphone(audio: &PlatformAudio) -> bool {
    audio.recording_devices().next().is_none_or(|first| first.name.ends_with(".monitor"))
}

/// Says how much has come so far, for as long as there is a room.
fn count(room: &Arc<Room>) -> UnboundedReceiver<Arrived> {
    let (tell, arrived) = unbounded_channel();
    let room = Arc::downgrade(room);
    tokio::spawn(async move {
        let mut beat = tokio::time::interval(BEAT);
        beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            beat.tick().await;
            let Some(room) = room.upgrade() else { return };
            let Ok(Ok(numbers)) = tokio::time::timeout(BEAT, room.get_stats()).await else { continue };
            if tell.send(so_far(&room, numbers.publisher_stats.iter().chain(&numbers.subscriber_stats))).is_err() {
                return;
            }
        }
    });
    arrived
}

fn so_far<'a>(room: &Room, numbers: impl Iterator<Item = &'a RtcStats>) -> Arrived {
    let other = room.remote_participants().into_values().find(is_person);
    let voice = other.and_then(|other| {
        let voice = other.track_publications().into_values().find(|track| track.source() == TrackSource::Microphone && !track.is_muted())?;
        match voice.track()? {
            RemoteTrack::Audio(voice) => Some(voice.rtc_track().id()),
            RemoteTrack::Video(_) => None,
        }
    });
    let mut so_far = Arrived { all: 0, theirs: None };
    for number in numbers {
        match number {
            RtcStats::Transport(line) => so_far.all += line.transport.packets_received,
            // The media server asks whether this device is there, and answers the same.
            RtcStats::CandidatePair(line) => so_far.all += line.candidate_pair.requests_received + line.candidate_pair.responses_received,
            RtcStats::InboundRtp(track) if Some(&track.inbound.track_identifier) == voice.as_ref() => {
                so_far.theirs = Some(track.received.packets_received);
            }
            _ => {}
        }
    }
    so_far
}

fn why(reason: DisconnectReason) -> Out {
    match reason {
        DisconnectReason::ClientInitiated => Out::Left,
        DisconnectReason::DuplicateIdentity => Out::Replaced,
        // The organization closes the room, or takes somebody out of it.
        DisconnectReason::RoomDeleted | DisconnectReason::RoomClosed | DisconnectReason::ParticipantRemoved => Out::Closed,
        DisconnectReason::JoinFailure => Out::Failed,
        _ => Out::Lost,
    }
}

/// What the camera says next. Without one that is nothing.
async fn said_by(camera: &mut Option<Camera>) -> Option<Size> {
    match camera {
        Some(camera) => camera.says().await,
        None => std::future::pending().await,
    }
}

/// The track, once the others can have it. None where that went wrong.
async fn sent(filming: &mut Option<JoinHandle<Option<Film>>>) -> Option<Film> {
    let Some(on_its_way) = filming else { return std::future::pending().await };
    let film = on_its_way.await.ok().flatten();
    *filming = None;
    film
}

impl Carried {
    /// Goes in, and does what this person wanted by then. Otherwise it says
    /// why not.
    async fn enter(way_in: WayIn, mut wishes: Wishes, asks: &mut UnboundedReceiver<Ask>, back: &Back) -> Result<Self, Out> {
        // Its echo, noise and level are the library's own to take care of.
        let audio = PlatformAudio::new().ok();
        let no_microphone = audio.as_ref().is_none_or(has_no_microphone);
        if no_microphone {
            back.say(Heard::Trouble(Trouble::NoMicrophone));
        }
        if audio.as_ref().is_none_or(|audio| audio.playout_devices().next().is_none()) {
            back.say(Heard::Trouble(Trouble::NoSpeaker));
        }
        let mut options = RoomOptions::default();
        // With one for both directions the other person's picture sometimes
        // stays away after one's own camera went on.
        options.single_peer_connection = false;
        let goes_in = tokio::time::timeout(ENTERS, Room::connect(way_in.url(), way_in.token(), options));
        let entered = wishes.during(asks, goes_in, |_| {}).await.ok_or(Out::Left)?;
        drop(way_in);
        let (room, events) = entered.ok().and_then(Result::ok).ok_or(Out::Failed)?;
        let room = Arc::new(room);
        let mut call = Self {
            arrived: count(&room), room, events, pulse: Pulse::default(), dead: Dead::default(), voice: Voice::default(), broken: false, away: false,
            audio, microphone: None, wishes, no_microphone, camera: None, film: None, filming: None, them: None, levels: (0., 0.), back: back.clone(),
        };
        if !call.speak(asks).await {
            call.leave().await;
            return Err(Out::Left);
        }
        back.say(Heard::In);
        call.look();
        if call.wishes.camera {
            call.film(true);
        }
        Ok(call)
    }

    /// False when this person leaves meanwhile.
    async fn speak(&mut self, asks: &mut UnboundedReceiver<Ask>) -> bool {
        let Some(audio) = &self.audio else { return true };
        let track = LocalAudioTrack::create_audio_track("microphone", audio.rtc_source());
        let (heard, no_microphone) = (track.clone(), self.no_microphone);
        // Nothing is sent from the moment on that nobody is to hear it, also
        // while the track is on its way.
        let or_not = |wishes: Wishes| if wishes.muted || no_microphone { heard.mute() } else { heard.unmute() };
        or_not(self.wishes);
        let options = TrackPublishOptions { source: TrackSource::Microphone, ..Default::default() };
        let person = self.room.local_participant();
        let Some(sent) = self.wishes.during(asks, person.publish_track(LocalTrack::Audio(track), options), or_not).await else { return false };
        self.microphone = sent.is_ok().then_some(heard);
        if self.microphone.is_none() {
            self.back.say(Heard::Trouble(Trouble::NoMicrophone));
        }
        self.speak_or_not();
        true
    }

    fn is_silent(&self) -> bool {
        self.wishes.muted || self.no_microphone
    }

    fn speak_or_not(&self) {
        match &self.microphone {
            Some(microphone) if self.is_silent() => microphone.mute(),
            Some(microphone) => microphone.unmute(),
            None => {}
        }
    }

    /// One can be plugged in or pulled out while the call goes on.
    fn find_microphone(&mut self) {
        let (Some(audio), Some(_)) = (&self.audio, &self.microphone) else { return };
        let none = has_no_microphone(audio);
        if std::mem::replace(&mut self.no_microphone, none) != none {
            self.speak_or_not();
            self.back.say(if none { Heard::Trouble(Trouble::NoMicrophone) } else { Heard::Microphone });
        }
    }

    /// Until somebody leaves. Why it is over. Nothing that takes its time is
    /// waited for here: this person wants to be muted at once.
    async fn go_on(&mut self, asks: &mut UnboundedReceiver<Ask>) -> Out {
        let (mut beat, mut finds) = (tokio::time::interval(LEVELS), tokio::time::interval(BEAT));
        for often in [&mut beat, &mut finds] {
            often.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        }
        loop {
            tokio::select! {
                ask = asks.recv() => match ask {
                    Some(Ask::Leave) | None => return Out::Left,
                    Some(Ask::Mute(on)) => {
                        self.wishes.muted = on;
                        self.speak_or_not();
                    }
                    Some(Ask::Speaker(on)) => self.listen(on),
                    Some(Ask::Camera(on)) => self.film(on),
                    Some(Ask::Join { .. }) => {}
                },
                event = self.events.recv() => match event {
                    Some(RoomEvent::Disconnected { reason }) => return why(reason),
                    None => return Out::Lost,
                    Some(event) => self.hear(event),
                },
                Some(arrived) = self.arrived.recv() => self.feel(arrived),
                size = said_by(&mut self.camera) => self.sees(size),
                film = sent(&mut self.filming) => self.is_sent(film),
                _ = beat.tick() => self.measure(),
                _ = finds.tick() => self.find_microphone(),
            }
        }
    }

    fn hear(&mut self, event: RoomEvent) {
        match event {
            RoomEvent::Reconnecting => return self.breaks(true),
            RoomEvent::Reconnected => self.breaks(false),
            RoomEvent::TrackSubscribed { track: RemoteTrack::Audio(track), participant, .. } if is_person(&participant) => {
                track.rtc_track().set_enabled(self.wishes.speaker);
            }
            RoomEvent::TrackSubscribed { track: RemoteTrack::Video(track), participant, .. } if is_person(&participant) => {
                let (mut frames, back) = (NativeVideoStream::new(track.rtc_track()), self.back.clone());
                tokio::spawn(async move {
                    while let Some(frame) = frames.next().await {
                        let (turn, frame) = (frame.rotation as u32, frame.buffer.to_i420());
                        let ((y, u, v), rows) = (frame.data(), frame.strides());
                        let (width, height) = (frame.width() as usize, frame.height() as usize);
                        let rows = (rows.0 as usize, rows.1 as usize, rows.2 as usize);
                        if let Some(picture) = points::shown(&Planes { y, u, v, rows, width, height }, THEIRS) {
                            back.show(Whose::Theirs, &points::upright(picture, turn));
                        }
                    }
                });
            }
            _ => {}
        }
        self.look();
    }

    /// The library says itself that its connection broke, or is there again.
    fn breaks(&mut self, broken: bool) {
        self.broken = broken;
        (self.pulse, self.dead) = Default::default();
        self.say_line();
    }

    /// It does so late, and a person who hears nothing wants to know why.
    fn feel(&mut self, arrived: Arrived) {
        self.dead = self.pulse.beat(arrived);
        self.say_line();
        self.look();
    }

    /// Says whether this device is in, when that is something else now.
    fn say_line(&mut self) {
        let away = self.broken || self.dead.mine;
        if std::mem::replace(&mut self.away, away) != away {
            self.back.say(if away { Heard::Reconnecting } else { Heard::In });
        }
    }

    /// Says what the other person does, when that is something else now.
    fn look(&mut self) {
        let other = self.room.remote_participants().into_values().find(is_person);
        let them = other.map(|other| {
            let tracks = other.track_publications();
            let is = |source| tracks.values().find(|track| track.source() == source).map(RemoteTrackPublication::is_muted);
            let muted = self.voice.is_off(is(TrackSource::Microphone), Instant::now());
            Them { muted, camera: is(TrackSource::Camera) == Some(false), lost: self.dead.theirs }
        });
        if them.is_none() {
            self.voice = Voice::default();
        }
        if self.them != them {
            self.them = them;
            self.back.say(Heard::Them(them));
        }
    }

    fn measure(&mut self) {
        // The last thing that was heard of somebody stays, also when nothing comes any more.
        let other = self.room.remote_participants().into_values().find(is_person).filter(|_| !self.away && !self.dead.theirs);
        let theirs = other.map_or(0., |other| other.audio_level());
        let muted = self.microphone.as_ref().is_none_or(LocalAudioTrack::is_muted);
        let now = (if muted { 0. } else { self.room.local_participant().audio_level() }, theirs);
        if (now.0 - self.levels.0).abs() > 0.02 || (now.1 - self.levels.1).abs() > 0.02 {
            self.levels = now;
            self.back.say(Heard::Levels { mine: now.0, theirs: now.1 });
        }
    }

    fn listen(&mut self, on: bool) {
        self.wishes.speaker = on;
        for other in self.room.remote_participants().into_values().filter(is_person) {
            for track in other.track_publications().into_values() {
                if let Some(RemoteTrack::Audio(track)) = track.track() {
                    track.rtc_track().set_enabled(on);
                }
            }
        }
    }

    /// The camera itself is off whenever nobody sees through it.
    fn film(&mut self, on: bool) {
        if !on {
            self.camera = None;
            self.show();
            return self.back.say(Heard::Camera(false));
        }
        if self.camera.is_none() {
            let shown = self.back.clone();
            self.camera = Some(Camera::open(move |own| shown.show(Whose::Mine, &points::smaller(own, MINE))));
        }
    }

    /// The camera has its first picture, or there is none any more.
    fn sees(&mut self, size: Option<Size>) {
        let Some((width, height)) = size else { return self.has_no_camera() };
        if self.film.is_none() && self.filming.is_none() {
            let source = NativeVideoSource::new(VideoResolution { width, height }, false);
            let track = LocalVideoTrack::create_video_track("camera", RtcVideoSource::Native(source.clone()));
            let options = TrackPublishOptions { source: TrackSource::Camera, ..Default::default() };
            let person = self.room.local_participant();
            self.filming = Some(tokio::spawn(async move {
                person.publish_track(LocalTrack::Video(track.clone()), options).await.ok()?;
                Some((source, track))
            }));
        }
        self.show();
    }

    fn is_sent(&mut self, film: Option<Film>) {
        self.film = film;
        if self.film.is_none() && self.camera.is_some() {
            return self.has_no_camera();
        }
        self.show();
    }

    fn has_no_camera(&mut self) {
        self.back.say(Heard::Trouble(Trouble::NoCamera));
        self.film(false);
    }

    /// The others see through the camera once it is open and they have its
    /// track, and never while it is off.
    fn show(&self) {
        let Some((source, film)) = &self.film else { return };
        let Some(camera) = self.camera.as_ref().filter(|camera| camera.is_open()) else { return film.mute() };
        camera.sends_to(source.clone());
        film.unmute();
        self.back.say(Heard::Camera(true));
    }

    /// Leaving may never come back, so it is done apart and not waited for
    /// much longer than the app waits.
    async fn leave(self) {
        let handle = tokio::runtime::Handle::current();
        let (done, over) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let Self { room, events, audio, microphone, camera, film, .. } = self;
            drop(camera);
            let _ = handle.block_on(room.close());
            drop((events, microphone, film, room, audio));
            let _ = done.send(());
        });
        let _ = tokio::time::timeout(PATIENCE / 2, over).await;
    }
}
