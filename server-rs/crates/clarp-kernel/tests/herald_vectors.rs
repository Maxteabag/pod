//! The herald, against the Python Host's own manager and classifier.
//!
//! `fixtures/herald-vectors.json` is written by `server-rs/tools/herald-vectors.py`: what
//! the Python Host's herald did, step by step, in scripts of what happens (clips arrive, the
//! user opens an agent, sends, speaks, time passes, settings change, the herald's voice
//! fails). The same must come of the same here.
//!
//! What the user's words meant to who waits is taken from the record: here a model reads them
//! (`clarp-host`, `voice/herald_answer.rs`).
//!
//! One thing is each Host's own and is compared without it: when the user lets two agents
//! speak in one breath, which of the two is played first. The Python Host keeps the raised
//! hands in a set, whose order is another in every process; here it is the sessions' order.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;

use clarp_kernel::herald::{AWAITING_MS, Herald, Moment, Play, SHORT_MOST, Settings, Taken, words};
use serde_json::{Value, json};

fn vectors() -> Value {
    serde_json::from_str(include_str!("fixtures/herald-vectors.json")).unwrap()
}

fn texts(list: &Value) -> Vec<String> {
    let items = list.as_array().unwrap().iter();
    items
        .map(|item| item.as_str().unwrap().to_string())
        .collect()
}

#[test]
fn the_herald_hands_an_empty_provider_map_to_the_voice_engine_as_no_voice() {
    for row in vectors()["voice_inputs"].as_array().unwrap() {
        assert_eq!(
            clarp_kernel::herald::voice_input(row["stored"].as_str().unwrap()),
            row["engine"],
            "{row}"
        );
    }
}

#[test]
fn the_heralds_words_and_settings_are_the_python_hosts() {
    let vectors = vectors();
    assert_eq!(words("Rachel", "rachel"), vectors["words"]);
    assert_eq!(Settings::default().told(), vectors["defaults"]);
    assert_eq!(
        AWAITING_MS as f64,
        vectors["awaiting_s"].as_f64().unwrap() * 1000.0
    );
    assert_eq!(vectors["most_short"], SHORT_MOST);
    // Kept and read back; what the Python Host kept is read as it reads it.
    let set = Settings {
        disabled: true,
        short: 7,
        bypass: false,
    };
    let kept: BTreeMap<String, String> = set.kept().into_iter().collect();
    let read = |key: &str| kept.get(key).map(String::as_str);
    assert_eq!(
        Settings::stored(
            read("herald.disabled"),
            read("herald.speak_if_short_chars"),
            read("herald.short_reply_bypass_enabled")
        ),
        set
    );
    assert_eq!(Settings::stored(None, None, None), Settings::default());
    assert_eq!(
        Settings::stored(Some(" ON "), Some("9000"), Some("no")),
        Settings {
            disabled: true,
            short: SHORT_MOST,
            bypass: false
        }
    );
    assert_eq!(
        Settings::stored(Some("off"), Some("many"), Some("1")),
        Settings::default()
    );
    // A change an app asks for, and what is no change.
    let usual = Settings::default();
    assert_eq!(usual.changed(&json!({})), Ok(usual));
    assert_eq!(
        usual.changed(&json!({ "disabled": true, "speak_if_short_chars": 0, "short_reply_bypass_enabled": false })),
        Ok(Settings {
            disabled: true,
            short: 0,
            bypass: false
        })
    );
    for (asked, why) in [
        (json!([]), "herald settings must be an object"),
        (json!({ "disabled": 1 }), "disabled must be a boolean"),
        (
            json!({ "speak_if_short_chars": true }),
            "speak_if_short_chars must be an integer",
        ),
        (
            json!({ "speak_if_short_chars": 5.0 }),
            "speak_if_short_chars must be an integer",
        ),
        (
            json!({ "speak_if_short_chars": "5" }),
            "speak_if_short_chars must be an integer",
        ),
        (
            json!({ "speak_if_short_chars": -1 }),
            "speak_if_short_chars must be between 0 and 2000",
        ),
        (
            json!({ "speak_if_short_chars": 2001 }),
            "speak_if_short_chars must be between 0 and 2000",
        ),
        (
            json!({ "short_reply_bypass_enabled": "yes" }),
            "short_reply_bypass_enabled must be a boolean",
        ),
        // The first thing that is wrong is said, and nothing is changed.
        (
            json!({ "disabled": true, "speak_if_short_chars": 9999 }),
            "speak_if_short_chars must be between 0 and 2000",
        ),
    ] {
        assert_eq!(usual.changed(&asked), Err(why.to_string()), "{asked}");
    }
}

/// Something that was played, as both Hosts' records are compared: which clip (`None`: the
/// herald's own), whose, and whether across agents; or that the herald's clip was made.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Heard {
    Made(String),
    Clip(String, Option<u64>, bool),
}

fn heard_here(plays: Vec<Play<u64>>) -> Vec<Heard> {
    let each = plays.into_iter().map(|play| match play {
        Play::Clip {
            session,
            clip,
            across,
        } => Heard::Clip(session, Some(clip), across),
        Play::Herald { session } => Heard::Clip(session, None, true),
    });
    each.collect()
}

fn heard_there(events: &Value) -> Vec<Heard> {
    let each = events.as_array().unwrap().iter().map(|event| {
        let session = event["session"].as_str().unwrap().to_string();
        if event["type"] == "herald-made" {
            return Heard::Made(session);
        }
        assert_eq!(event["type"], "audio");
        Heard::Clip(session, event["clip_id"].as_u64(), event["herald"] == true)
    });
    each.collect()
}

struct Room {
    herald: Herald<u64>,
    open: String,
    now_ms: i64,
    settings: Settings,
    voice_works: bool,
    names: BTreeMap<String, String>,
}

impl Room {
    /// Does one step; gives what was played and what the Python Host's record calls the result.
    /// `answer`: that result, of which whom the user let speak and whom they put off is taken.
    fn act(&mut self, step: &Value, answer: &Value) -> (Vec<Heard>, Value) {
        let said = |key: &str| step[key].as_str().unwrap().to_string();
        match step["do"].as_str().unwrap() {
            "focus" => {
                self.open = said("sid");
                let open = self.open.clone();
                (heard_here(self.herald.opened(&open)), Value::Null)
            }
            "open" => {
                self.open = said("sid");
                (Vec::new(), Value::Null)
            }
            "awaiting" => (
                heard_here(self.herald.sent(&said("sid"), self.now_ms)),
                Value::Null,
            ),
            "tick" => {
                self.now_ms += step["s"].as_i64().unwrap() * 1000;
                (Vec::new(), Value::Null)
            }
            "settings" => {
                let mut asked = step.clone();
                asked.as_object_mut().unwrap().remove("do");
                self.settings = self.settings.changed(&asked).unwrap();
                (Vec::new(), Value::Null)
            }
            "voice" => {
                self.voice_works = step["works"].as_bool().unwrap();
                (Vec::new(), Value::Null)
            }
            "say" => {
                let (play, dismiss) = (texts(&answer["granted"]), texts(&answer["declined"]));
                let plays = self.herald.answered(&play, &dismiss, self.now_ms);
                (heard_here(plays), answer.clone())
            }
            "clip" => {
                let (session, n) = (said("session"), step["n"].as_u64().unwrap());
                let interrupt = step["interrupt"] == true;
                let known = self.names.contains_key(&session);
                let open = self.open.clone();
                let at = Moment {
                    open: &open,
                    now_ms: self.now_ms,
                };
                let taken =
                    self.herald
                        .ingest((&session, n), (interrupt, known), at, self.settings);
                let mut heard = Vec::new();
                match taken {
                    Taken::Decided(plays) => heard.extend(heard_here(plays)),
                    Taken::Raise(attempt) => {
                        // What happens while the herald's clip is being made.
                        if let Some(during) = step.get("during") {
                            heard.extend(self.act(during, &Value::Null).0);
                        }
                        if self.voice_works {
                            heard.push(Heard::Made(session.clone()));
                        }
                        let open = self.open.clone();
                        let at = Moment {
                            open: &open,
                            now_ms: self.now_ms,
                        };
                        heard.extend(heard_here(self.herald.made(&attempt, self.voice_works, at)));
                    }
                }
                let herald_emitted = heard.contains(&Heard::Clip(session.clone(), None, true));
                let broadcast = heard
                    .iter()
                    .any(|one| matches!(one, Heard::Clip(whose, Some(clip), _) if *whose == session && *clip == n));
                (
                    heard,
                    json!({ "broadcast": broadcast, "herald_emitted": herald_emitted }),
                )
            }
            other => panic!("a step this test does not know: {other}"),
        }
    }
}

#[test]
fn the_herald_does_what_the_python_hosts_does_step_by_step() {
    let vectors = vectors();
    let names: BTreeMap<String, String> = vectors["agents"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(session, name)| (session.clone(), name.as_str().unwrap().to_string()))
        .collect();
    let scripts = vectors["scripts"].as_array().unwrap();
    let (mut steps, mut raised, mut let_speak) = (0, 0, 0);
    for script in scripts {
        let name = script["name"].as_str().unwrap();
        let mut room = Room {
            herald: Herald::default(),
            open: String::new(),
            now_ms: 1_000_000,
            settings: Settings::default(),
            voice_works: true,
            names: names.clone(),
        };
        for (place, row) in script["steps"].as_array().unwrap().iter().enumerate() {
            let step = &row["step"];
            let (heard, result) = room.act(step, &row["result"]);
            steps += 1;
            let there = heard_there(&row["heard"]);
            raised += usize::from(
                there
                    .iter()
                    .any(|one| matches!(one, Heard::Clip(_, None, _))),
            );
            // The herald's words are the agent's name, or its session when it has none.
            for event in row["heard"].as_array().unwrap() {
                if event["type"] == "herald-made" {
                    let session = event["session"].as_str().unwrap();
                    assert_eq!(event["text"], words(&names[session], session), "{name}");
                }
            }
            assert_eq!(heard, there, "{name}, step {place}: {step}");
            if step["do"] == "say" {
                let_speak += usize::from(!texts(&row["result"]["granted"]).is_empty());
            }
            assert_eq!(result, row["result"], "{name}, step {place}: {step}");
            // Python reports pending membership as a set. Grant and playback order are above.
            let mut pending = room.herald.pending();
            pending.sort_unstable();
            assert_eq!(
                json!(pending),
                row["pending"],
                "{name}, step {place}: whose hand is up"
            );
            // What is held, by the number of each clip in the name it has there.
            let held = row["held"].as_object().unwrap();
            for session in names.keys().map(String::as_str).chain(["stranger", ""]) {
                let there: Vec<u64> = held.get(session).map_or_else(Vec::new, |urls| {
                    let numbers = texts(urls).into_iter().map(|url| {
                        let file = url.rsplit('/').next().unwrap().to_string();
                        file.split("__").next().unwrap().parse::<u64>().unwrap() - 1000
                    });
                    numbers.collect()
                });
                assert_eq!(
                    room.herald.held(session),
                    there,
                    "{name}, step {place}: held of {session:?}"
                );
            }
        }
    }
    assert!(
        scripts.len() >= 15 && steps >= 120,
        "{} scripts, {steps} steps",
        scripts.len()
    );
    assert!(
        raised >= 18 && let_speak >= 5,
        "{raised} hands raised, {let_speak} let speak"
    );
}

#[test]
fn focused_session_suppresses_herald_even_while_awaiting_another_agent() {
    let mut herald: Herald<u64> = Herald::default();
    let settings = Settings::default();
    let now = 1_000_000;

    // User is in Rachel's chat and recently sent a message to Mike.
    assert!(herald.opened("rachel").is_empty());
    assert!(herald.sent("mike", now).is_empty());

    // Rachel replies with a long message while Rachel is still the focused session:
    // she must speak directly and never raise a herald ("Rachel here, ready for an update.").
    let at = Moment {
        open: "rachel",
        now_ms: now + 5_000,
    };
    let taken = herald.ingest(("rachel", 1), (false, true), at, settings);
    assert_eq!(
        taken,
        Taken::Decided(vec![Play::Clip {
            session: "rachel".to_string(),
            clip: 1,
            across: false,
        }])
    );
    assert!(herald.pending().is_empty());
    assert!(herald.held("rachel").is_empty());

    // A third agent (Bella) that is neither focused nor awaited still raises a herald.
    let taken = herald.ingest(("bella", 2), (false, true), at, settings);
    let Taken::Raise(attempt) = taken else {
        panic!("expected Bella to raise a herald");
    };

    // If the user switches focus to Bella while her herald clip is being generated,
    // made() suppresses the herald and flushes her clip directly.
    let at_bella = Moment {
        open: "bella",
        now_ms: now + 6_000,
    };
    let plays = herald.made(&attempt, true, at_bella);
    assert_eq!(
        plays,
        vec![Play::Clip {
            session: "bella".to_string(),
            clip: 2,
            across: true,
        }]
    );
    assert!(herald.pending().is_empty());
}

#[test]
fn who_is_put_off_keeps_the_hand_up_and_can_be_heard_later() {
    let mut herald: Herald<u64> = Herald::default();
    let at = Moment {
        open: "rachel",
        now_ms: 1_000_000,
    };
    for (session, clip) in [("mike", 1), ("bella", 2)] {
        let taken = herald.ingest((session, clip), (false, true), at, Settings::default());
        let Taken::Raise(attempt) = taken else {
            panic!("expected {session} to raise a hand");
        };
        assert_eq!(herald.made(&attempt, true, at).len(), 1);
    }
    let (mike, bella) = ("mike".to_string(), "bella".to_string());
    // Bella may speak and Mike is to wait: he does, and it is known since when.
    let plays = herald.answered(
        std::slice::from_ref(&bella),
        std::slice::from_ref(&mike),
        1_005_000,
    );
    assert_eq!(
        plays,
        [Play::Clip {
            session: bella.clone(),
            clip: 2,
            across: true
        }]
    );
    let waiting = herald.waiting();
    assert_eq!(waiting.len(), 1);
    assert_eq!(
        (
            waiting[0].session.as_str(),
            waiting[0].held.as_slice(),
            waiting[0].since_ms,
            waiting[0].put_off_ms
        ),
        ("mike", [1].as_slice(), 1_000_000, Some(1_005_000))
    );
    // One who was opened while the user's words were read is not played again.
    assert!(herald.answered(&[bella], &[], 1_006_000).is_empty());
    assert_eq!(herald.answered(&[mike], &[], 1_007_000).len(), 1);
    assert!(herald.waiting().is_empty());
}

#[test]
fn the_speaker_marks_interruptions_independently_of_length() {
    use clarp_kernel::spoken::lines_of;
    let text = format!(
        r#"<speak>Hi.</speak><speak interrupt="true" lang="en">{}</speak>"#,
        "Urgent. ".repeat(500)
    );
    let lines = lines_of("r-1", 1, &text, None, 0);
    assert!(!lines[0].interrupt);
    assert!(lines.len() > 1);
    assert!(
        lines[1..]
            .iter()
            .all(|l| l.interrupt && l.lang.as_deref() == Some("en"))
    );
}
