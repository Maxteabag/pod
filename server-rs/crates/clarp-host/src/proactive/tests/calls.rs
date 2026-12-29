//! What the model of a finding is told of a call, and what it may answer there.

use clarp_kernel::fluid::{Fluid, Heard};
use clarp_kernel::spoken::Aloud;

use super::super::call::{Bound, Moment, Step, Talk, Try, When, told, with_delivery};
use super::*;
use crate::calls::InCall;
use crate::calls::floor::Floor;

const NOW: i64 = 1_000_000;

fn in_clips(moment: Moment) -> Talk {
    Talk {
        call: InCall::Clips("gcl_1".into()),
        moment,
    }
}

fn floor(user_speaking: bool, since_ms: i64) -> Option<Floor> {
    Some(Floor {
        user_speaking,
        since_ms,
    })
}

/// The sentences `evals/afterthought_delivery` is written in: change them together.
#[test]
fn the_call_is_told_as_it_stands() {
    let tell = |moment: Moment| told(NOW, &in_clips(moment), &Held::default(), &[], false);
    let talks = Moment {
        floor: floor(true, NOW - 517_000),
        answering: true,
        to_play: 1,
        last_sound_ms: Some(NOW - 9_000),
        ..Moment::default()
    };
    assert!(!talks.pause());
    assert_eq!(
        tell(talks),
        "The user is talking right now, and has been for 8 min 37 s. What they say is not known \
         before they are done.\n\
         Your session is at work on an answer to them, which they get when it is done. What \
         it will say is not known yet, and it cannot be told of this, or of what you say now.\n\
         Of what your session said aloud, 1 clip is still to be played or playing."
    );
    let quiet = Moment {
        floor: floor(false, NOW - 14_000),
        last_sound_ms: Some(NOW - 4_000),
        ..Moment::default()
    };
    assert!(quiet.pause());
    assert_eq!(
        tell(quiet),
        "The user is not talking, and has not been for 14 s.\n\
         Your session is not at work on an answer to them.\n\
         Nothing your session said aloud is left to be played.\n\
         You were last heard, or cut off, 4 s ago."
    );
    let unknown = Moment::default();
    assert!(unknown.pause(), "an app that says nothing holds nothing up");
    assert!(tell(unknown).starts_with(
        "Whether the user is talking right now is not known: their app does not say."
    ));
}

/// What was tried and not heard is a fact the model gets, with what the phone measured of it.
#[test]
fn what_was_said_and_not_heard_is_told_with_its_measurements() {
    let mut finding = finding(1, "The ferry leaves at nine.");
    finding.found_at_ms = NOW - 370_000;
    finding.tries = vec![Try {
        at_ms: NOW - 360_000,
        heard: Aloud::NotPlayed,
        clips: vec![7],
    }];
    finding.bound = Some(Bound {
        call_id: "gcl_1".into(),
        live: false,
        step: Step::Pause,
        name: "1".into(),
        language: None,
        wake: false,
        seen: Moment::default(),
        put_off: 2,
        said_ms: 0,
    });
    let clip = |id: u64, text: &str| Heard {
        clip_id: Some(id),
        text: text.into(),
        ..Heard::default()
    };
    let mut words = said("m2", "So we take the first one.", 2);
    if let Entry::Message(message) = &mut words.entry {
        message.fluid = Some(Fluid {
            heard: vec![clip(6, "Another."), clip(7, "The ferry leaves at nine.")],
            ..Fluid::default()
        });
    }
    let talk = in_clips(Moment::default());
    let text = told(NOW, &talk, &finding, &[words], true);
    for part in [
        "They may talk over you, and what plays then stops.",
        "You found this 6 min 10 s ago.",
        "You put it off to the next pause 2 times.",
        "none of it was played, so they have not heard it",
        "- Not played: \"The ferry leaves at nine.\"",
        "What you answer now is done as you say.",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert!(!text.contains("Another."), "{text}");
    // All of it is kept over a restart, and what an older Host held is bound to no call.
    let kept = serde_json::to_vec(&finding).unwrap();
    assert_eq!(serde_json::from_slice::<Held>(&kept).unwrap(), finding);
    let older = serde_json::from_value::<Held>(json!({"agent_id": "a", "turn": 1})).unwrap();
    assert!(older.bound.is_none() && older.tries.is_empty());
}

/// A call adds one field to what is asked, and nothing else changes. What was not answered is no
/// reason to be heard.
#[test]
fn a_call_adds_the_choice_of_how_it_is_heard() {
    let plain = second_thought::SCHEMA;
    let read = |text: &str| serde_json::from_str::<Value>(text).unwrap();
    let (before, mut after) = (read(plain), read(&with_delivery(plain)));
    let choices = after["properties"]["delivery"]["enum"].clone();
    assert_eq!(
        choices,
        json!(["now", "next_pause", "with_next_reply", "chat_only"])
    );
    let required = after["required"].as_array_mut().unwrap();
    assert_eq!(required.pop(), Some(json!("delivery")));
    after["properties"]
        .as_object_mut()
        .unwrap()
        .remove("delivery");
    assert_eq!(before, after);
    let chose = |answer: Value| Thought::read(&answer.to_string()).unwrap().when;
    assert_eq!(chose(json!({"speak": true, "delivery": "now"})), When::Now);
    assert_eq!(
        chose(json!({"speak": true, "delivery": "with_next_reply"})),
        When::WithNextReply
    );
    for answer in [json!({"speak": true}), json!({"delivery": "shout"})] {
        assert_eq!(chose(answer), When::ChatOnly);
    }
}
