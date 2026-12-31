//! Looks whether everything that the transcriber needs is there, for the operator to ask before
//! anybody calls. Two who are no persons meet in a room that is no call, and hear each other: once
//! the way that most do, and then the ways that are left where a network lets little through.
use crate::engine::Engine;
use crate::peer::{Path as Way, Paths, Peer, Tones};
use crate::recording::{begin, forget};
use crate::server::{Join, Server};
use crate::speech::Clip;
use crate::tone::Tone;
use crate::RATE;
use livekit::prelude::RoomEvent;
use livekit::SimulateScenario;
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::{sleep, timeout};

/// What the two are known by.
const HIGH: f32 = 660.0;
const LOW: f32 = 440.0;
const PATIENCE: Duration = Duration::from_secs(20);
/// The engine may be at a call, and slow. Whoever asks the doctor does not wait for hours.
const ENGINE_PATIENCE: Duration = Duration::from_secs(300);

/// What was found, part by part.
#[derive(Default)]
struct Findings(Vec<Value>);

impl Findings {
    fn note(&mut self, part: &str, found: Result<Value, String>) {
        self.0.push(match found {
            Ok(Value::Null) => json!({"part": part, "ok": true}),
            Ok(by) => json!({"part": part, "ok": true, "by": by}),
            Err(why) => json!({"part": part, "ok": false, "why": why}),
        });
    }

    fn answer(self) -> Value {
        let ok = self.0.iter().all(|part| part["ok"] == true);
        json!({"ok": ok, "parts": self.0})
    }
}

/// The answer has `ok`, and says of each part how it is.
pub async fn examine(
    server: &Server,
    audio: &Path,
    media_url: Option<&str>,
    engine_key: Option<&str>,
) -> Value {
    let mut found = Findings::default();
    found.note("recordings", keeps(audio).map(|()| Value::Null));
    let probe = match server.probe().await {
        Ok(probe) => probe,
        Err(err) => {
            found.note("server", Err(err.to_string()));
            return found.answer();
        }
    };
    found.note("server", Ok(Value::Null));
    let engine = async {
        // It says nothing, and the engine has to be able to say so.
        let samples = Tone::new(LOW, 0.05).take(RATE as usize * 2).collect();
        let clip = Clip {
            start_ms: 0,
            samples,
        };
        let engine = Engine::new(&probe.engine, engine_key)?;
        match timeout(ENGINE_PATIENCE, engine.hear("nobody", &clip)).await {
            Ok(Ok(_)) => Ok(Value::Null),
            Ok(Err(err)) => Err(err.why().to_string()),
            Err(_) => Err("it has not answered for five minutes".to_string()),
        }
    };
    found.note("engine", engine.await);
    meet(&mut found, &probe.join, media_url).await;
    found.answer()
}

/// Whether there is a place for recordings.
fn keeps(audio: &Path) -> Result<(), String> {
    let dir = audio.join("doctor");
    let kept = begin(&dir)
        .and_then(|()| std::fs::write(dir.join("doctor"), "doctor"))
        .and_then(|()| forget(&dir));
    kept.map_err(|err| format!("{}: {err}", audio.display()))
}

struct Guest {
    peer: Peer,
    events: UnboundedReceiver<RoomEvent>,
}

impl Guest {
    async fn join(way: &Join, media_url: Option<&str>, tones: Tones) -> Result<Self, String> {
        let url = media_url.unwrap_or(&way.url);
        let (peer, events) = Peer::join(url, &way.token, 0, tones)
            .await
            .map_err(|why| format!("{url}: {why}"))?;
        Ok(Self { peer, events })
    }

    /// Waits until it hears the other one, and says by which ways it is connected then.
    async fn hears(&mut self, is_way: impl Fn(&Way) -> bool) -> Result<Paths, String> {
        let _ = self.peer.arrived();
        let heard = timeout(PATIENCE, async {
            loop {
                tokio::select! {
                    event = self.events.recv() => match event {
                        Some(RoomEvent::TrackSubscribed { track, .. }) => self.peer.attend(&track),
                        Some(_) => {}
                        None => return None,
                    },
                    () = sleep(Duration::from_millis(500)) => {
                        let arrived = self.peer.arrived();
                        let ways = self.peer.paths().await;
                        let ways = ways.filter(|ways| is_way(&ways.sends) && is_way(&ways.gets));
                        if let Some(ways) = ways.filter(|_| arrived.theirs >= 2 && arrived.own == 0) {
                            return Some(ways);
                        }
                    }
                }
            }
        });
        match heard.await {
            Ok(Some(ways)) => Ok(ways),
            _ => Err("no sound comes through this way".to_string()),
        }
    }
}

async fn meet(found: &mut Findings, ways: &[Join; 2], media_url: Option<&str>) {
    let tones = |own, theirs| Tones {
        own: Some(own),
        theirs,
        noise: 0.0,
    };
    let (one, other) = tokio::join!(
        Guest::join(&ways[0], media_url, tones(HIGH, LOW)),
        Guest::join(&ways[1], media_url, tones(LOW, HIGH)),
    );
    let (mut one, mut other) = match (one, other) {
        (Ok(one), Ok(other)) => (one, other),
        (Err(why), _) | (_, Err(why)) => return found.note("sound", Err(why)),
    };
    found.note("sound", both_hear(&mut one, &mut other, |_| true).await);
    let is_tcp = |way: &Way| way.kind != "relay" && way.protocol == "tcp";
    found.note(
        "sound_over_tcp",
        after(SimulateScenario::ForceTcp, &mut one, &mut other, is_tcp).await,
    );
    let is_tls = |way: &Way| way.kind == "relay" && way.protocol == "tls";
    found.note(
        "sound_over_tls",
        after(SimulateScenario::ForceTls, &mut one, &mut other, is_tls).await,
    );
    // Whatever becomes of that, the program ends now.
    tokio::join!(one.peer.leave(one.events), other.peer.leave(other.events));
}

async fn both_hear(
    one: &mut Guest,
    other: &mut Guest,
    is_way: impl Fn(&Way) -> bool,
) -> Result<Value, String> {
    let (one, other) = tokio::join!(one.hears(&is_way), other.hears(&is_way));
    let way = one.and(other)?.gets;
    Ok(json!(format!("{} {}", way.kind, way.protocol)))
}

/// Asks the media server to let both of them in by this way only.
async fn after(
    way: SimulateScenario,
    one: &mut Guest,
    other: &mut Guest,
    is_way: impl Fn(&Way) -> bool,
) -> Result<Value, String> {
    for guest in [&mut *one, &mut *other] {
        let asked = guest.peer.room().simulate_scenario(way).await;
        asked.map_err(|_| "the media server cannot be asked for it".to_string())?;
    }
    both_hear(one, other, is_way).await
}
