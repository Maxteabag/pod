//! Looks whether everything that the transcriber needs is there, for the operator to ask before
//! anybody calls. Two who are no persons meet in a room that is no call, and hear each other: once
//! the way that most do, and then the ways that are left where a network lets little through.
use crate::engine::Engine;
use crate::peer::{Arrived, Path as Way, Paths, Peer, Tones};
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
use tokio::time::{interval_at, timeout, Instant, MissedTickBehavior};

/// What the two are known by.
const HIGH: f32 = 660.0;
const LOW: f32 = 440.0;
const PATIENCE: Duration = Duration::from_secs(20);
/// How long a guest listens before it looks by which way it is connected.
const LOOK: Duration = Duration::from_millis(500);
/// The engine may be at a call, and slow. Whoever asks the doctor does not wait for hours.
const ENGINE_PATIENCE: Duration = Duration::from_secs(300);

/// A way in that the media server is asked for, and how to know it.
struct Only {
    wish: SimulateScenario,
    is_it: fn(&Way) -> bool,
}

const TCP: Only = Only {
    wish: SimulateScenario::ForceTcp,
    is_it: |way| way.kind != "relay" && way.protocol == "tcp",
};
const TLS: Only = Only {
    wish: SimulateScenario::ForceTls,
    is_it: |way| way.kind == "relay" && way.protocol == "tls",
};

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

    /// Asks the media server to let it in by this way only. The library leaves with that, and
    /// comes back at once.
    async fn ask(&self, only: Option<&Only>) -> Result<(), String> {
        let Some(only) = only else { return Ok(()) };
        let asked = self.peer.room().simulate_scenario(only.wish).await;
        asked.map_err(|_| "the media server cannot be asked for it".to_string())
    }

    /// Waits until it hears the other one, and says by which ways it is connected then.
    ///
    /// The wish and the guest who comes back reach the media server by two connections. When it is
    /// busy it may read the second one first, and lets the guest in as if nothing had been wished
    /// for. So who hears the other one by another way asks again.
    async fn hears(&mut self, only: Option<&Only>) -> Result<Paths, String> {
        let mut detour = String::new();
        let heard = timeout(PATIENCE, async {
            self.ask(only).await?;
            let _ = self.peer.arrived();
            let mut next = interval_at(Instant::now() + LOOK, LOOK);
            next.set_missed_tick_behavior(MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    event = self.events.recv() => match event {
                        Some(RoomEvent::TrackSubscribed { track, .. }) => self.peer.attend(&track),
                        Some(_) => {}
                        None => return Ok(None),
                    },
                    _ = next.tick() => {
                        let arrived = self.peer.arrived();
                        match look(&arrived, self.peer.paths().await, only) {
                            None => {}
                            Some(Ok(ways)) => return Ok(Some(ways)),
                            Some(Err(way)) => {
                                detour = format!(", only through {} {}", way.kind, way.protocol);
                                self.ask(only).await?;
                            }
                        }
                    }
                }
            }
        });
        match heard.await {
            Ok(Ok(Some(ways))) => Ok(ways),
            Ok(Err(why)) => Err(why),
            Ok(Ok(None)) | Err(_) => Err(format!("no sound comes through this way{detour}")),
        }
    }
}

/// By which ways a guest hears the other one. `None`: it does not. `Err`: one of them is not the
/// way that it asked for.
fn look(arrived: &Arrived, ways: Option<Paths>, only: Option<&Only>) -> Option<Result<Paths, Way>> {
    let ways = ways.filter(|_| arrived.theirs >= 2 && arrived.own == 0)?;
    let is_other = |way: &&Way| only.is_some_and(|only| !(only.is_it)(way));
    let other = [&ways.sends, &ways.gets].into_iter().find(is_other);
    Some(other.cloned().map_or(Ok(ways), Err))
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
    let ways_in = [
        ("sound", None),
        ("sound_over_tcp", Some(&TCP)),
        ("sound_over_tls", Some(&TLS)),
    ];
    for (part, only) in ways_in {
        found.note(part, both_hear(&mut one, &mut other, only).await);
    }
    // Whatever becomes of that, the program ends now.
    tokio::join!(one.peer.leave(one.events), other.peer.leave(other.events));
}

async fn both_hear(
    one: &mut Guest,
    other: &mut Guest,
    only: Option<&Only>,
) -> Result<Value, String> {
    let (one, other) = tokio::join!(one.hears(only), other.hears(only));
    let way = one.and(other)?.gets;
    Ok(json!(format!("{} {}", way.kind, way.protocol)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn way(kind: &str, protocol: &str) -> Way {
        Way {
            kind: kind.to_string(),
            protocol: protocol.to_string(),
            dtls: "connected".to_string(),
            cipher: String::new(),
        }
    }

    /// Hears the other one while it is connected so.
    fn hears(sends: &Way, gets: &Way, only: Option<&Only>) -> Option<Result<Paths, Way>> {
        let sound = Arrived {
            theirs: 2,
            ..Arrived::default()
        };
        look(&sound, Some(paths(sends, gets)), only)
    }

    fn paths(sends: &Way, gets: &Way) -> Paths {
        Paths {
            sends: sends.clone(),
            gets: gets.clone(),
        }
    }

    #[test]
    fn a_guest_has_to_send_and_get_by_the_way_that_it_asked_for() {
        let (udp, tcp, tls) = (way("host", "udp"), way("prflx", "tcp"), way("relay", "tls"));
        let there = |way: &Way| Some(Ok(paths(way, way)));
        assert_eq!(hears(&udp, &udp, None), there(&udp));
        assert_eq!(hears(&tcp, &tcp, Some(&TCP)), there(&tcp));
        assert_eq!(hears(&tls, &tls, Some(&TLS)), there(&tls));
        let detour = Some(Err(udp.clone()));
        assert_eq!(hears(&udp, &udp, Some(&TCP)), detour);
        assert_eq!(hears(&udp, &tcp, Some(&TCP)), detour);
        assert_eq!(hears(&tcp, &udp, Some(&TCP)), detour);
        // A relay is a way of its own, whatever it is reached by.
        let relay = way("relay", "tcp");
        assert_eq!(hears(&relay, &relay, Some(&TCP)), Some(Err(relay.clone())));
        assert_eq!(hears(&relay, &relay, Some(&TLS)), Some(Err(relay.clone())));
    }

    #[test]
    fn a_guest_who_hears_nothing_has_not_come_back_yet() {
        let udp = way("host", "udp");
        let ways = Some(paths(&udp, &udp));
        let silence = Arrived::default();
        assert_eq!(look(&silence, ways.clone(), Some(&TCP)), None);
        // To hear itself is no proof that the other one gets through.
        let itself = Arrived {
            theirs: 2,
            own: 1,
            ..Arrived::default()
        };
        assert_eq!(look(&itself, ways, None), None);
    }
}
