//! What the model of a finding is told of a call, and what it may answer there.

use clarp_kernel::fluid::{Fluid, Heard};
use clarp_kernel::spoken::Aloud;

use super::super::call::{Bound, Moment, Step, Talk, Try, When, call_told, finding_told};
use super::super::together::{Answer, joined, ripe, sorted};
use super::*;
use crate::calls::InCall;
use crate::calls::floor::Floor;
use crate::calls::stream::{Over, Stream};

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
    let tell = |moment: Moment| call_told(NOW, &in_clips(moment), &[], &[], false);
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
    let words = [words];
    let call = call_told(NOW, &talk, &[], &words, true);
    assert!(call.contains("They may talk over you, and what plays then stops."));
    assert!(call.ends_with("What you answer now is done as you say."));
    let text = finding_told(NOW, &finding, &Moment::default(), &words).join("\n");
    for part in [
        "You found this 6 min 10 s ago.",
        "You put it off to the next pause 2 times.",
        "none of it was played, so they have not heard it",
        "- Not played: \"The ferry leaves at nine.\"",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert!(!text.contains("Another."), "{text}");
    // While no pause came since, it was put off once, however often it was judged.
    let talks = Moment {
        floor: floor(true, NOW),
        ..Moment::default()
    };
    let text = finding_told(NOW, &finding, &talks, &words).join("\n");
    assert!(
        text.contains("and none is known to have come since."),
        "{text}"
    );
    assert!(!text.contains("2 times"), "{text}");
    // All of it is kept over a restart, and what an older Host held is bound to no call.
    let kept = serde_json::to_vec(&finding).unwrap();
    assert_eq!(serde_json::from_slice::<Held>(&kept).unwrap(), finding);
    let older = serde_json::from_value::<Held>(json!({"agent_id": "a", "turn": 1})).unwrap();
    assert!(older.bound.is_none() && older.tries.is_empty());
}

/// A stream is told as the sign it is: how long, whether it is still open, and that it may be wrong.
#[test]
fn a_live_audio_stream_is_told_with_how_sure_it_is() {
    let tell = |stream: Stream| {
        let moment = Moment {
            stream: Some(stream),
            ..Moment::default()
        };
        assert!(!moment.pause() && moment.maybe_a_pause() && !moment.user_speaks());
        let told = call_told(NOW, &in_clips(moment), &[], &[], false);
        told.lines().next().unwrap().to_owned()
    };
    let stream = Stream {
        first_ms: NOW - 95_000,
        opened_ms: NOW - 95_000,
        over: None,
    };
    let opened = "Their app does not say whether the user is talking, but it opened a live audio \
                  stream 1 min 35 s ago, as it does when it hears them begin";
    let unheard = "What you say now is sent at once: where they do talk, their phone throws it away \
                   unheard, and only its text is left in the chat.";
    assert_eq!(
        tell(stream),
        format!(
            "{opened}. It is still open, and no words of theirs have come since: they are most \
             likely talking, which may take them many minutes, and what they say is not known before \
             they are done. Now and then a \
             stream opens on background noise alone. {unheard}"
        )
    );
    let broke = tell(Stream {
        first_ms: NOW - 200_000,
        over: Some((Over::BrokeOff, NOW - 44_000)),
        ..stream
    });
    assert_eq!(
        broke,
        format!(
            "{opened}, and one 3 min 20 s ago that broke off. It broke off on this side 44 s ago, \
             as many do after a minute however long they talk, and no words of theirs have come since: \
             they may well be talking still, which may take them many minutes, and what they say is not \
             known before they are done. Now and \
             then a stream opens on background noise alone. {unheard}"
        )
    );
    let ended = tell(Stream {
        over: Some((Over::Ended, NOW - 2_000)),
        ..stream
    });
    assert!(ended.ends_with(
        "It ended 2 s ago, as it does when they are done, and their words are on the way."
    ));
}

fn waits(turn: u64, step: Step) -> Held {
    let mut held = finding(turn, &format!("Number {turn}."));
    held.note = format!("note {turn}");
    let mut bound = Bound::new(&InCall::Clips("gcl_1".into()), &turn.to_string());
    bound.step = step;
    held.bound = Some(bound);
    held
}

/// Each finding goes one way, one message at most is said now, and what is in none is let go.
#[test]
fn an_answer_about_several_findings_takes_each_once_and_says_one_thing_now() {
    let read = |answer: Value| Answer::read(&answer.to_string()).unwrap();
    let findings: Vec<Held> = (1..=5).map(|turn| waits(turn, Step::New)).collect();
    let said = |ids: &[u64], delivery: &str| json!({ "findings": ids, "delivery": delivery, "message": "Listen.", "language": "no" });
    let answer = read(json!({ "messages": [
        said(&[2, 1, 2], "now"), said(&[1, 3], "now"), said(&[9, 0], "now"), said(&[4], "shout"),
    ], "private_note": "why" }));
    let (messages, let_go) = sorted(&answer, &findings);
    let turns = |all: &[Held]| all.iter().map(|one| one.turn).collect::<Vec<_>>();
    let went: Vec<_> = messages
        .iter()
        .map(|(message, about)| (message.when, turns(about)))
        .collect();
    assert_eq!(
        went,
        [
            (When::Now, vec![2, 1]),
            (When::NextPause, vec![3]),
            (When::ChatOnly, vec![4]),
        ]
    );
    assert_eq!(turns(&let_go), [5]);
    let nothing = read(json!({ "messages": [], "private_note": "settled" }));
    assert_eq!(sorted(&nothing, &findings).1.len(), 5);
    assert!(Answer::read("{\"speak\": true}").is_none());

    // One row has them all: that of one that has none yet, and with it what the others were about.
    let mut tried = waits(1, Step::Pause);
    tried.tries = vec![Try {
        at_ms: 1,
        heard: Aloud::Cut,
        clips: vec![],
    }];
    let (lead, others) = joined(vec![tried, waits(2, Step::New), waits(3, Step::New)]).unwrap();
    assert_eq!(
        (lead.turn, turns(&lead.with), turns(&others)),
        (2, vec![1, 3], vec![1, 3])
    );
    for turn in 1..=3 {
        assert!(lead.note.contains(&format!("note {turn}")), "{}", lead.note);
    }
}

/// When the model is asked: at once of what is new, in a pause it has not seen of what it put off,
/// and of what is to be said now as soon as the user is done. A mere sign that they talk holds what
/// was put off up for a while, and not for ever.
#[test]
fn what_waits_for_a_call_is_judged_when_its_moment_is_there() {
    let quiet = Moment::default();
    let talks = Moment {
        floor: floor(true, NOW),
        ..Moment::default()
    };
    let sign = Moment {
        stream: Some(Stream {
            first_ms: NOW,
            opened_ms: NOW,
            over: None,
        }),
        ..Moment::default()
    };
    let is = |moment: &Moment, finding: &Held| ripe(NOW, moment, std::slice::from_ref(finding));
    let new = waits(1, Step::New);
    assert!(
        [&quiet, &talks, &sign]
            .iter()
            .all(|moment| is(moment, &new))
    );
    let later = Held {
        not_before_ms: NOW + 1,
        ..new
    };
    assert!(!is(&quiet, &later));
    let floor = waits(1, Step::Floor);
    assert!(is(&quiet, &floor) && is(&sign, &floor) && !is(&talks, &floor));
    let mut put_off = waits(1, Step::Pause);
    let bound = put_off.bound.as_mut().unwrap();
    (bound.seen, bound.said_ms) = (talks.clone(), NOW - 60_000);
    assert!(is(&quiet, &put_off) && !is(&talks, &put_off) && !is(&sign, &put_off));
    put_off.bound.as_mut().unwrap().said_ms = NOW - 300_000;
    assert!(is(&sign, &put_off) && !is(&talks, &put_off));
    put_off.bound.as_mut().unwrap().seen = quiet.clone();
    assert!(!is(&quiet, &put_off), "it knew this pause");
    for step in [Step::Playing, Step::Answer] {
        assert!(!is(&quiet, &waits(1, step)));
    }
}
