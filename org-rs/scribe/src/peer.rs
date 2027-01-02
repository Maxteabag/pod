//! Somebody in a call who is no person. It sends a quiet tone of its own, the noise of a room,
//! speech from a file and pictures that say whose they are, and counts what arrives of the other
//! one. The doctor and the simulated person of the tests are made of it.
use crate::tone::{loudness, Noise, Tone};
use crate::{goodbye, picture, two_connections, RATE};
use futures_util::StreamExt;
use livekit::options::TrackPublishOptions;
use livekit::prelude::*;
use livekit::webrtc::audio_frame::AudioFrame;
use livekit::webrtc::audio_source::native::NativeAudioSource;
use livekit::webrtc::audio_source::{AudioSourceOptions, RtcAudioSource};
use livekit::webrtc::audio_stream::native::NativeAudioStream;
use livekit::webrtc::stats::RtcStats;
use livekit::webrtc::video_frame::{I420Buffer, VideoFrame, VideoRotation};
use livekit::webrtc::video_source::native::NativeVideoSource;
use livekit::webrtc::video_source::{RtcVideoSource, VideoResolution};
use livekit::webrtc::video_stream::native::NativeVideoStream;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::task::JoinHandle;
use tokio::time::{interval, sleep_until, Instant, MissedTickBehavior};

/// How loud the tone is. Next to speech nobody notices it.
const TONE: f32 = 0.01;
/// Above this it is there, and below it is not.
const THERE: f32 = 0.004;
/// How much sound is looked at at once, in samples: a fifth of a second.
const LOOK: usize = RATE as usize / 5;
const TEN_MS: usize = RATE as usize / 100;
/// So much of what a microphone hears waits for an app that stands still. Of a longer time the rest
/// is lost.
const WAITS: Duration = Duration::from_millis(200);

/// What arrived of the other person since somebody asked last.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Arrived {
    /// Fifths of a second of sound, how many of them had the tone of the other person, and how
    /// many had one's own.
    pub sounds: u32,
    pub theirs: u32,
    pub own: u32,
    pub pictures: u32,
    /// Those that do not say who sent them.
    pub unclear: u32,
    /// By whom the pictures were, with the first and the last number of each.
    pub senders: HashMap<u8, (u32, u32)>,
    /// Whether one ever came after a later one.
    pub backwards: bool,
}

/// How much it sent since it came in: hundredths of a second of sound, and pictures.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Sent {
    pub sounds: u64,
    pub pictures: u64,
}

/// The tones that somebody sends and listens for, and how loud the room is that their microphone
/// hears.
#[derive(Debug, Clone, Copy)]
pub struct Tones {
    /// `None`: like an app it sends what is said, and next to nothing while nobody speaks.
    pub own: Option<f32>,
    pub theirs: f32,
    pub noise: f32,
}

/// Where somebody's words come from.
#[derive(Clone, Default)]
struct Script(Arc<Mutex<VecDeque<i16>>>);

impl Script {
    /// The next hundredth of a second. Silence, where there is nothing to say.
    fn next(&self) -> Vec<i16> {
        let mut words = self.0.lock().expect("nobody panics with the words");
        let there = words.len().min(TEN_MS);
        let mut next: Vec<i16> = words.drain(..there).collect();
        next.resize(TEN_MS, 0);
        next
    }
}

/// How somebody is connected to the media server: what they send goes one way, and what they get
/// comes another one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    pub sends: Path,
    pub gets: Path,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Path {
    /// `host`, `srflx`, `prflx` or `relay`, which is every way through a relay.
    pub kind: String,
    /// `udp`, `tcp`, or `tls`, which a relay may be reached by.
    pub protocol: String,
    /// Whether the two have agreed on keys, as `connected`, and by what everything is encrypted.
    pub dtls: String,
    pub cipher: String,
}

struct Camera {
    publication: LocalTrackPublication,
    work: JoinHandle<()>,
}

pub struct Peer {
    room: Room,
    number: u8,
    microphone: LocalTrackPublication,
    script: Script,
    speaking: JoinHandle<()>,
    camera: Option<Camera>,
    arrived: Arc<Mutex<Arrived>>,
    sounds: Arc<AtomicU64>,
    pictures: Arc<AtomicU64>,
    /// What looks and listens to each track of the other one.
    ears: HashMap<TrackSid, JoinHandle<()>>,
    tones: Tones,
}

/// What the library says of a failure may hold the way in, so nobody repeats it.
fn failed(what: &'static str) -> impl Fn(RoomError) -> String {
    move |_| what.to_string()
}

impl Peer {
    /// Joins with this way in, and begins to send its tone. `number` is what its pictures say.
    pub async fn join(
        url: &str,
        token: &str,
        number: u8,
        tones: Tones,
    ) -> Result<(Self, UnboundedReceiver<RoomEvent>), String> {
        let (room, events) = Room::connect(url, token, two_connections())
            .await
            .map_err(failed("the media server does not let it in"))?;
        // With a queue of its own it would send silence for the time in which it stood still, and no
        // microphone does that.
        let source = NativeAudioSource::new(AudioSourceOptions::default(), RATE, 1, 0);
        let track = RtcAudioSource::Native(source.clone());
        let track = LocalAudioTrack::create_audio_track("microphone", track);
        let options = TrackPublishOptions {
            source: TrackSource::Microphone,
            // Now and then the library takes a tone in a noisy room for a room where nobody speaks.
            dtx: tones.own.is_none(),
            ..Default::default()
        };
        let local = room.local_participant();
        let microphone = local.publish_track(LocalTrack::Audio(track), options);
        let microphone = microphone.await.map_err(failed("it cannot send sound"))?;
        let script = Script::default();
        let words = script.clone();
        let sounds = Arc::new(AtomicU64::new(0));
        let sent = Arc::clone(&sounds);
        let tone = Tone::new(tones.own.unwrap_or_default(), TONE);
        let noise = Noise::new(number.into(), tones.noise);
        let mut besides = tone
            .zip(noise)
            .map(|(tone, noise)| tone.saturating_add(noise));
        let speaking = tokio::spawn(async move {
            let mut next = Instant::now();
            loop {
                sleep_until(next).await;
                next = (next + Duration::from_millis(10)).max(Instant::now() - WAITS);
                let mut data = words.next();
                for (sample, besides) in data.iter_mut().zip(&mut besides) {
                    *sample = sample.saturating_add(besides);
                }
                let frame = AudioFrame {
                    data: data.into(),
                    sample_rate: RATE,
                    num_channels: 1,
                    samples_per_channel: TEN_MS as u32,
                };
                if source.capture_frame(&frame).await.is_err() {
                    return;
                }
                sent.fetch_add(1, Ordering::Relaxed);
            }
        });
        let peer = Self {
            room,
            number,
            microphone,
            script,
            speaking,
            camera: None,
            arrived: Arc::default(),
            sounds,
            pictures: Arc::default(),
            ears: HashMap::new(),
            tones,
        };
        Ok((peer, events))
    }

    /// Looks and listens to what the other one sends.
    pub fn attend(&mut self, track: &RemoteTrack) {
        let arrived = Arc::clone(&self.arrived);
        let ear = match track {
            RemoteTrack::Audio(track) => {
                let mut stream = NativeAudioStream::new(track.rtc_track(), RATE as i32, 1);
                let tones = self.tones;
                tokio::spawn(async move {
                    let mut heard: Vec<i16> = Vec::with_capacity(LOOK);
                    while let Some(frame) = stream.next().await {
                        heard.extend_from_slice(&frame.data);
                        if heard.len() < LOOK {
                            continue;
                        }
                        let is_there = |hz| u32::from(loudness(&heard, hz) > THERE);
                        let (theirs, own) = (is_there(tones.theirs), tones.own.map_or(0, is_there));
                        let mut arrived = arrived.lock().expect("nobody panics while counting");
                        arrived.sounds += 1;
                        arrived.theirs += theirs;
                        arrived.own += own;
                        heard.clear();
                    }
                })
            }
            RemoteTrack::Video(track) => {
                let mut stream = NativeVideoStream::new(track.rtc_track());
                tokio::spawn(async move {
                    while let Some(frame) = stream.next().await {
                        let picture = frame.buffer.to_i420();
                        let size = (
                            frame.buffer.width() as usize,
                            frame.buffer.height() as usize,
                        );
                        let (stride, ..) = picture.strides();
                        let (points, ..) = picture.data();
                        let read = picture::read(points, stride as usize, size);
                        let mut arrived = arrived.lock().expect("nobody panics while counting");
                        arrived.see(read);
                    }
                })
            }
        };
        self.ears.insert(track.sid(), ear);
    }

    /// This track is no more. The library may use its place for the next one, and whoever listened
    /// on would hear that one twice.
    pub fn ignore(&mut self, track: &RemoteTrack) {
        if let Some(ear) = self.ears.remove(&track.sid()) {
            ear.abort();
        }
    }

    /// What arrived since this was asked last.
    pub fn arrived(&self) -> Arrived {
        std::mem::take(&mut *self.arrived.lock().expect("nobody panics while counting"))
    }

    /// Whether something of the other one arrived since then: a sound, and a picture.
    pub fn notices(&self) -> (bool, bool) {
        let arrived = self.arrived.lock().expect("nobody panics while counting");
        (arrived.theirs > 0, arrived.pictures > arrived.unclear)
    }

    pub fn sent(&self) -> Sent {
        Sent {
            sounds: self.sounds.load(Ordering::Relaxed),
            pictures: self.pictures.load(Ordering::Relaxed),
        }
    }

    /// Says this, after what it is saying already.
    pub fn say(&self, words: &[i16]) {
        let mut script = self.script.0.lock().expect("nobody panics with the words");
        script.extend(words);
    }

    pub fn mute(&self, muted: bool) {
        if muted {
            self.microphone.mute();
        } else {
            self.microphone.unmute();
        }
    }

    /// Turns the camera on or off. The first time that it goes on it is a new track.
    pub async fn camera(&mut self, on: bool) -> Result<(), String> {
        if let Some(camera) = &self.camera {
            if on {
                camera.publication.unmute();
            } else {
                camera.publication.mute();
            }
            return Ok(());
        }
        if !on {
            return Ok(());
        }
        let size = VideoResolution {
            width: picture::WIDTH as u32,
            height: picture::HEIGHT as u32,
        };
        let source = NativeVideoSource::new(size, false);
        let track = RtcVideoSource::Native(source.clone());
        let track = LocalVideoTrack::create_video_track("camera", track);
        let options = TrackPublishOptions {
            source: TrackSource::Camera,
            simulcast: false,
            ..Default::default()
        };
        let local = self.room.local_participant();
        let publication = local.publish_track(LocalTrack::Video(track), options);
        let publication = publication
            .await
            .map_err(failed("it cannot send pictures"))?;
        let number = self.number;
        let sent = Arc::clone(&self.pictures);
        let work = tokio::spawn(async move {
            let mut next = interval(Duration::from_micros(1_000_000 / picture::A_SECOND));
            next.set_missed_tick_behavior(MissedTickBehavior::Skip);
            let mut count = 0;
            loop {
                next.tick().await;
                let mut buffer = I420Buffer::new(picture::WIDTH as u32, picture::HEIGHT as u32);
                let stride = buffer.strides().0 as usize;
                let (points, u, v) = buffer.data_mut();
                let rows = picture::draw(number, count);
                for (to, from) in points.chunks_mut(stride).zip(rows.chunks(picture::WIDTH)) {
                    to[..from.len()].copy_from_slice(from);
                }
                u.fill(128);
                v.fill(128);
                source.capture_frame(&VideoFrame::new(VideoRotation::VideoRotation0, buffer));
                count += 1;
                sent.fetch_add(1, Ordering::Relaxed);
            }
        });
        self.camera = Some(Camera { publication, work });
        Ok(())
    }

    /// How many packets of sound it has sent.
    pub async fn packets(&self) -> Option<u64> {
        let stats = self.room.get_stats().await.ok()?;
        stats.publisher_stats.iter().find_map(|one| match one {
            RtcStats::OutboundRtp(one) if one.stream.kind == "audio" => Some(one.sent.packets_sent),
            _ => None,
        })
    }

    /// How it is connected right now. `None`: it is not, or only for one of the two.
    pub async fn paths(&self) -> Option<Paths> {
        let stats = self.room.get_stats().await.ok()?;
        Some(Paths {
            sends: path(&stats.publisher_stats)?,
            gets: path(&stats.subscriber_stats)?,
        })
    }

    pub fn room(&self) -> &Room {
        &self.room
    }

    /// `false`: the library did not come back from it.
    pub async fn leave(self, events: UnboundedReceiver<RoomEvent>) -> bool {
        self.speaking.abort();
        self.ears.values().for_each(JoinHandle::abort);
        if let Some(camera) = &self.camera {
            camera.work.abort();
        }
        goodbye::leave(self.room, (events, self.microphone, self.camera)).await
    }
}

impl Arrived {
    fn see(&mut self, picture: Option<(u8, u32)>) {
        self.pictures += 1;
        let Some((whose, number)) = picture else {
            self.unclear += 1;
            return;
        };
        let (_, last) = self.senders.entry(whose).or_insert((number, number));
        self.backwards |= number < *last;
        *last = number;
    }
}

/// Finds the pair of addresses that is in use.
fn path(stats: &[RtcStats]) -> Option<Path> {
    let said = |word: Option<String>| word.unwrap_or_default().to_lowercase();
    let transport = stats.iter().find_map(|one| match one {
        RtcStats::Transport(one) if !one.transport.selected_candidate_pair_id.is_empty() => {
            Some(&one.transport)
        }
        _ => None,
    })?;
    let local = stats.iter().find_map(|one| match one {
        RtcStats::CandidatePair(one) if one.rtc.id == transport.selected_candidate_pair_id => {
            Some(&one.candidate_pair.local_candidate_id)
        }
        _ => None,
    })?;
    stats.iter().find_map(|one| match one {
        RtcStats::LocalCandidate(one) if one.rtc.id == *local => {
            let candidate = &one.local_candidate;
            let kind = candidate.candidate_type.map(|kind| format!("{kind:?}"));
            // Behind a relay there may be another address that the library learnt of on the way.
            let (kind, protocol) = match candidate.relay_protocol {
                Some(by) => ("relay".to_string(), said(Some(format!("{by:?}")))),
                None => (said(kind), candidate.protocol.clone()),
            };
            Some(Path {
                kind,
                protocol,
                dtls: said(transport.dtls_state.map(|state| format!("{state:?}"))),
                cipher: transport.srtp_cipher.clone(),
            })
        }
        _ => None,
    })
}
