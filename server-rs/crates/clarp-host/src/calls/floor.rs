//! Who has the floor of a call now (feature `call_floor_state`): whether the user is talking, as
//! their phone says it (`POST /calls/floor`), and in a call a voice holds live, as that voice
//! hears it. It is a fact for whoever judges when something is worth saying, and a clip is not
//! made while the phone could not play it. It is kept in memory alone: a Host that starts again
//! does not know it until it is told, and says so.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use clarp_kernel::calls::{ADMINISTRATOR, Refused};
use clarp_kernel::live_call::answers::{QUIET_AFTER_USER_S, QUIET_AFTER_VOICE_S};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Desk, InCall};
use crate::agent::Unavailable;
use crate::edge::App;

/// A phone says every 20 s that its user still talks. One that has not for so long is gone, and
/// what it said last is not known to hold.
const TALKING_HOLDS_MS: i64 = 60 * 1_000;
/// Floors and sounds of calls that nothing was heard of for so long are forgotten.
const FORGOTTEN_AFTER_MS: i64 = 12 * 60 * 60 * 1_000;

/// Whether the user is talking, and since when that is so.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Floor {
    pub user_speaking: bool,
    pub since_ms: i64,
}

/// What a phone said of the floor, and when it reached this Host.
#[derive(Debug, Clone, Copy)]
struct Told {
    floor: Floor,
    at_ms: i64,
}

#[derive(Default)]
pub(super) struct Floors {
    told: Mutex<HashMap<String, Told>>,
    sounds: Mutex<HashMap<String, Arc<Sound>>>,
}

/// What a request says of the floor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FloorRequest {
    pub call_id: String,
    pub user_speaking: bool,
    /// For how long that has been so, by the phone's own clock.
    pub for_ms: i64,
}

impl FloorRequest {
    pub(super) fn read(said: &Value) -> Result<Self, &'static str> {
        let call_id = super::text(said, "call_id").trim().to_owned();
        if call_id.is_empty() {
            return Err("call_id is required");
        }
        let Some(user_speaking) = said["user_speaking"].as_bool() else {
            return Err("user_speaking must be true or false");
        };
        let for_ms = match &said["for_ms"] {
            Value::Null => 0,
            told => told
                .as_i64()
                .filter(|ms| (0..=FORGOTTEN_AFTER_MS).contains(ms))
                .ok_or("for_ms must be a number of milliseconds")?,
        };
        Ok(Self {
            call_id,
            user_speaking,
            for_ms,
        })
    }
}

/// What is heard in a call a voice holds live: when each side was heard last, and what became of
/// the words the voice was handed.
#[derive(Default)]
pub(super) struct Sound(Mutex<Heard>);

#[derive(Default)]
struct Heard {
    user_ms: Option<i64>,
    voice_ms: Option<i64>,
    /// The words handed over whole, and when.
    handed: Vec<(String, i64)>,
    /// Those after which the voice was heard.
    said: Vec<String>,
}

impl Sound {
    fn heard(&self) -> std::sync::MutexGuard<'_, Heard> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn user(&self, now_ms: i64) {
        self.heard().user_ms = Some(now_ms);
    }

    pub(super) fn voice(&self, now_ms: i64) {
        let mut heard = self.heard();
        heard.voice_ms = Some(now_ms);
        let said: Vec<String> = heard.handed.drain(..).map(|(id, _)| id).collect();
        heard.said.extend(said);
    }

    /// The voice took all of the words with this id.
    pub(super) fn handed(&self, id: &str, now_ms: i64) {
        self.heard().handed.push((id.to_owned(), now_ms));
    }

    /// Whether words were handed over that the voice was not heard after yet.
    pub(super) fn awaits_the_voice(&self) -> bool {
        !self.heard().handed.is_empty()
    }
}

/// What is known of the sound of a call, by whichever way it is held.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Sounding {
    /// `None`: not known.
    pub floor: Option<Floor>,
    /// The voice of a live call is talking.
    pub voice_speaks: bool,
    /// When that voice was heard last.
    pub voice_ms: Option<i64>,
}

fn ms(seconds: f64) -> i64 {
    std::time::Duration::from_secs_f64(seconds)
        .as_millis()
        .try_into()
        .unwrap_or(i64::MAX)
}

impl Desk {
    /// Takes what the phone of a call says of its floor. Refused as any change of a call is that
    /// is not up, or not theirs.
    pub(super) async fn floor_said(
        &self,
        app: &App,
        caller: &str,
        said: FloorRequest,
    ) -> Result<Result<Value, Refused>, Unavailable> {
        let now_ms = app.clock.now_ms();
        let theirs = {
            let mut held = self.books.lock().await;
            let books = Self::read(&mut held, app).await?;
            let call = books.calls.record(&said.call_id);
            call.is_some_and(|(owner, call)| {
                call.is_live() && (caller == ADMINISTRATOR || owner == caller)
            })
        };
        if !theirs {
            return Ok(Err(Refused {
                status: 404,
                body: json!({ "ok": false, "error": "no live call" }),
            }));
        }
        let floor = Floor {
            user_speaking: said.user_speaking,
            since_ms: now_ms - said.for_ms,
        };
        let mut told = self
            .floors
            .told
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        told.retain(|_, told| now_ms - told.at_ms <= FORGOTTEN_AFTER_MS);
        let known = told.get(&said.call_id).map(|told| told.floor);
        // The same said again is the same floor, however its phone counts the time.
        let floor = known
            .filter(|known| known.user_speaking == floor.user_speaking)
            .unwrap_or(floor);
        told.insert(
            said.call_id,
            Told {
                floor,
                at_ms: now_ms,
            },
        );
        Ok(Ok(json!({ "ok": true })))
    }

    /// The sound of a call a voice holds live, from its beginning.
    pub(super) fn sound_of(&self, call_id: &str, now_ms: i64) -> Arc<Sound> {
        let mut sounds = self
            .floors
            .sounds
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        sounds.retain(|_, sound| {
            let heard = sound.heard();
            let last = heard.user_ms.max(heard.voice_ms);
            Arc::strong_count(sound) > 1 || last.is_some_and(|at| now_ms - at <= FORGOTTEN_AFTER_MS)
        });
        sounds.entry(call_id.to_owned()).or_default().clone()
    }

    fn sound(&self, call_id: &str) -> Option<Arc<Sound>> {
        let sounds = self.floors.sounds.lock();
        let sounds = sounds.unwrap_or_else(PoisonError::into_inner);
        sounds.get(call_id).cloned()
    }

    /// Who is heard in this call now.
    pub(crate) fn sounding(&self, call: &InCall, now_ms: i64) -> Sounding {
        match call {
            InCall::Clips(call_id) => {
                let told = self.floors.told.lock();
                let told = told.unwrap_or_else(PoisonError::into_inner);
                let told = told.get(call_id).filter(|told| {
                    !told.floor.user_speaking || now_ms - told.at_ms <= TALKING_HOLDS_MS
                });
                Sounding {
                    floor: told.map(|told| told.floor),
                    ..Sounding::default()
                }
            }
            InCall::Live(call_id) => {
                let Some(sound) = self.sound(call_id) else {
                    return Sounding::default();
                };
                let heard = sound.heard();
                Sounding {
                    floor: heard.user_ms.map(|at| Floor {
                        user_speaking: now_ms - at < ms(QUIET_AFTER_USER_S),
                        since_ms: at,
                    }),
                    voice_speaks: heard
                        .voice_ms
                        .is_some_and(|at| now_ms - at < ms(QUIET_AFTER_VOICE_S)),
                    voice_ms: heard.voice_ms,
                }
            }
        }
    }

    /// Whether the voice of a live call was heard after it was handed the words with this id: as
    /// near as can be known to their being said.
    pub(crate) fn voice_said(&self, call_id: &str, id: &str) -> bool {
        self.sound(call_id)
            .is_some_and(|sound| sound.heard().said.iter().any(|said| said == id))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_request_names_its_call_and_says_who_talks() {
        let read = |said: Value| FloorRequest::read(&said);
        let said = json!({"call_id": "gcl_1", "user_speaking": true, "for_ms": 1200});
        assert_eq!(
            read(said).unwrap(),
            FloorRequest {
                call_id: "gcl_1".into(),
                user_speaking: true,
                for_ms: 1200
            }
        );
        let said = json!({"call_id": "gcl_1", "user_speaking": false});
        assert_eq!(read(said).unwrap().for_ms, 0);
        for bad in [
            json!(null),
            json!({"user_speaking": true}),
            json!({"call_id": "gcl_1"}),
            json!({"call_id": "gcl_1", "user_speaking": "yes"}),
            json!({"call_id": "gcl_1", "user_speaking": true, "for_ms": -1}),
            json!({"call_id": "gcl_1", "user_speaking": true, "for_ms": "long"}),
        ] {
            assert!(read(bad.clone()).is_err(), "{bad}");
        }
    }

    /// A phone that went away in the middle of a word does not hold the floor for ever; one that
    /// said its user is done is believed until it says otherwise.
    #[test]
    fn what_a_phone_said_of_a_talking_user_holds_for_a_minute() {
        let desk = Desk::default();
        let call = InCall::Clips("gcl_1".into());
        assert_eq!(desk.sounding(&call, 0), Sounding::default());
        for (user_speaking, later, known) in [
            (true, TALKING_HOLDS_MS, true),
            (true, TALKING_HOLDS_MS + 1, false),
            (false, TALKING_HOLDS_MS * 9, true),
        ] {
            let floor = Floor {
                user_speaking,
                since_ms: 0,
            };
            let told = Told { floor, at_ms: 0 };
            desk.floors
                .told
                .lock()
                .unwrap()
                .insert("gcl_1".into(), told);
            assert_eq!(desk.sounding(&call, later).floor.is_some(), known);
        }
    }

    /// The voice counts as having said what it was handed once it is heard after that.
    #[test]
    fn words_are_said_once_the_voice_is_heard_after_it_took_them() {
        let desk = Desk::default();
        let sound = desk.sound_of("call-1", 0);
        sound.voice(500);
        sound.handed("a", 1_000);
        assert!(sound.awaits_the_voice() && !desk.voice_said("call-1", "a"));
        sound.user(1_200);
        assert!(!desk.voice_said("call-1", "a"));
        sound.voice(1_400);
        assert!(desk.voice_said("call-1", "a") && !sound.awaits_the_voice());
        let call = InCall::Live("call-1".into());
        let now = desk.sounding(&call, 1_500);
        assert!(now.voice_speaks && now.floor.unwrap().user_speaking);
        let later = desk.sounding(&call, 10_000);
        assert!(!later.voice_speaks && !later.floor.unwrap().user_speaking);
    }
}
