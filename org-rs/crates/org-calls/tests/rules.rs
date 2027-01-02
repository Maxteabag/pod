//! Everything that can happen to a call, with a clock that a test sets. That the routes keep to
//! this, and that the database holds it, is in `org-server/tests/calls.rs`.
use org_calls::consent::{Consent, Rule, Source, Terms};
use org_calls::rules::*;

const START: i64 = 1_000_000;
const PHONE: &str = "dev_bob_phone";
const DESKTOP: &str = "dev_bob_desktop";
const HERS: &str = "dev_alice_phone";
const ASKED: Around = Around {
    rules: [Rule::Ask, Rule::Ask],
    terms: Some(Terms::CURRENT),
    scribe: Scribe::Away(None),
    keeps: Keeps::All,
};
const READY: Around = Around {
    scribe: Scribe::Ready,
    ..ASKED
};
const BOTH: [&str; 2] = ["alice", "bob"];

fn ringing() -> Call {
    let caller = ("alice", HERS);
    Call::new(
        "call_example",
        "room_example",
        Media::Audio,
        caller,
        "bob",
        START,
    )
}

fn connecting() -> Call {
    let mut call = ringing();
    call.answer("bob", PHONE, START + 1_000).unwrap();
    call
}

fn active() -> Call {
    let mut call = connecting();
    call.seen(&BOTH, START + 2_000);
    call
}

/// Both agreed in the call, and both apps show it.
fn agreed() -> Call {
    let mut call = active();
    for (who, device) in [("alice", HERS), ("bob", PHONE)] {
        call.agree(who, device, &ASKED, START + 3_000).unwrap();
        call.settle(&ASKED, START + 3_000);
    }
    for (who, device) in [("alice", HERS), ("bob", PHONE)] {
        call.sign(who, device, true, START + 4_000).unwrap();
        call.settle(&ASKED, START + 4_000);
    }
    call
}

fn recorded() -> Call {
    let mut call = agreed();
    call.settle(&READY, START + 5_000);
    call
}

fn transcript(call: &Call) -> (TranscriptState, Option<Detail>) {
    (call.transcript.state, call.transcript.detail)
}

#[test]
fn it_rings_for_45_seconds_and_is_then_missed_at_that_very_moment() {
    let mut call = ringing();
    call.tick(START + 44_999);
    assert_eq!(call.state, State::Ringing);
    // The server was stopped, and looks again long after.
    assert!(call.is_due(START + 3_600_000));
    call.tick(START + 3_600_000);
    assert_eq!(call.state, State::Missed);
    assert_eq!((call.reason, call.ended_at), (None, Some(START + 45_000)));
    assert!(!call.is_due(START + 9_600_000));
}

#[test]
fn the_first_device_that_answers_has_the_call() {
    let mut call = ringing();
    call.answer("bob", PHONE, START + 5_000).unwrap();
    assert_eq!(call.state, State::Connecting);
    assert_eq!(call.answered_at, Some(START + 5_000));
    let before = call.clone();
    assert_eq!(
        call.answer("bob", DESKTOP, START + 5_001),
        Err(Refusal::Elsewhere)
    );
    // The answer to its answer got lost, so it asks again.
    assert_eq!(call.answer("bob", PHONE, START + 6_000), Ok(()));
    assert_eq!(call, before);
    call.seen(&BOTH, START + 7_000);
    assert_eq!(
        call.answer("bob", DESKTOP, START + 7_001),
        Err(Refusal::Elsewhere)
    );
}

#[test]
fn who_calls_cannot_answer_for_the_other() {
    for mut call in [ringing(), connecting(), active()] {
        let before = call.clone();
        assert_eq!(
            call.answer("alice", HERS, START + 3_000),
            Err(Refusal::OwnCall)
        );
        assert_eq!(call, before);
    }
}

#[test]
fn what_leaving_means_depends_on_who_leaves_and_when() {
    for (mut call, who, device, state, reason) in [
        (ringing(), "alice", HERS, State::Cancelled, None),
        (ringing(), "bob", DESKTOP, State::Declined, None),
        (
            connecting(),
            "alice",
            HERS,
            State::Ended,
            Some(Reason::Hangup),
        ),
        (
            connecting(),
            "bob",
            PHONE,
            State::Ended,
            Some(Reason::Hangup),
        ),
        (active(), "alice", HERS, State::Ended, Some(Reason::Hangup)),
        (active(), "bob", PHONE, State::Ended, Some(Reason::Hangup)),
    ] {
        call.leave(who, device, START + 9_000).unwrap();
        assert_eq!((call.state, call.reason), (state, reason), "{who}");
        assert_eq!(call.ended_at, Some(START + 9_000));
        assert!(!call.people.iter().any(Person::is_connected));
        // Once it is over, nothing that anybody does makes it anything else.
        let over = call.clone();
        call.leave("alice", HERS, START + 10_000).unwrap();
        call.leave("bob", DESKTOP, START + 10_000).unwrap();
        assert_eq!(
            call.answer("bob", PHONE, START + 10_000),
            Err(Refusal::Over)
        );
        assert_eq!(call.rejoin("alice", HERS), Err(Refusal::Over));
        assert_eq!(
            call.agree("alice", HERS, &ASKED, START + 10_000),
            Err(Refusal::Over)
        );
        assert_eq!(
            call.object("bob", Consent::No, START + 10_000),
            Err(Refusal::Over)
        );
        assert_eq!(
            call.sign("bob", PHONE, true, START + 10_000),
            Err(Refusal::Over)
        );
        call.seen(&BOTH, START + 10_000);
        call.lost(START + 10_000);
        call.stop(Reason::Security, START + 10_000);
        call.settle(&READY, START + 10_000);
        call.tick(START + 99_000_000);
        assert_eq!(call, over);
    }
}

#[test]
fn a_device_that_is_not_in_the_call_does_not_end_it() {
    for mut call in [connecting(), active()] {
        let before = call.clone();
        assert_eq!(
            call.leave("bob", DESKTOP, START + 9_000),
            Err(Refusal::Elsewhere)
        );
        assert_eq!(
            call.leave("alice", "dev_alice_desktop", START + 9_000),
            Err(Refusal::Elsewhere)
        );
        assert_eq!(call, before);
    }
}

#[test]
fn it_fails_when_they_do_not_get_through_to_each_other_in_20_seconds() {
    for present in [&[][..], &["alice"], &["bob"]] {
        let mut call = connecting();
        call.seen(present, START + 2_000);
        call.tick(START + 20_999);
        assert_eq!(call.state, State::Connecting);
        call.tick(START + 30_000);
        assert_eq!(
            (call.state, call.reason),
            (State::Failed, Some(Reason::NoMedia))
        );
        assert_eq!(call.ended_at, Some(START + 21_000));
    }
}

#[test]
fn it_is_active_from_when_both_are_there() {
    let mut call = connecting();
    call.seen(&["alice"], START + 1_500);
    assert_eq!(call.state, State::Connecting);
    call.seen(&BOTH, START + 2_500);
    assert_eq!(
        (call.state, call.active_at),
        (State::Active, Some(START + 2_500))
    );
    assert_eq!(call.caller().joined_at, Some(START + 1_500));
    // The one who calls may be there before anybody answers, and that makes it nothing more.
    let mut call = ringing();
    call.seen(&["alice"], START + 500);
    assert_eq!(call.state, State::Ringing);
}

#[test]
fn whoever_is_cut_off_has_30_seconds_to_come_back() {
    // Noticed 21 seconds after it happened.
    let cut = START + 60_000;
    let mut call = active();
    call.seen(&["alice"], cut + 21_000);
    call.cut_off("bob", cut);
    assert_eq!(call.callee().left_at, Some(cut));
    call.tick(cut + 29_999);
    assert_eq!(call.state, State::Active);
    let mut back = call.clone();
    back.seen(&BOTH, cut + 29_000);
    back.tick(cut + 90_000);
    assert_eq!(back.state, State::Active);
    assert!(back.callee().is_connected());
    let away = Absence {
        user_id: "bob".to_string(),
        start_ms: cut,
        end_ms: Some(cut + 29_000),
    };
    assert_eq!(back.absences, [away]);
    call.tick(cut + 31_000);
    assert_eq!(
        (call.state, call.reason),
        (State::Ended, Some(Reason::ConnectionLost))
    );
    assert_eq!(call.ended_at, Some(cut + 30_000));
}

#[test]
fn when_both_are_cut_off_the_same_clock_runs_from_the_first() {
    let mut call = active();
    call.seen(&["alice"], START + 81_000);
    call.cut_off("bob", START + 60_000);
    call.seen(&[], START + 85_000);
    call.cut_off("alice", START + 70_000);
    call.tick(START + 89_999);
    assert_eq!(call.state, State::Active);
    call.tick(START + 90_000);
    assert_eq!(
        (call.state, call.reason),
        (State::Ended, Some(Reason::ConnectionLost))
    );
}

#[test]
fn nobody_is_said_to_have_been_gone_while_they_were_there() {
    let gone = |call: &Call| {
        let since = call
            .absences
            .iter()
            .map(|away| (away.start_ms, away.end_ms));
        (call.callee().left_at, since.collect::<Vec<_>>())
    };
    let mut call = active();
    // Whoever is there is not gone, whatever is said of them.
    call.cut_off("bob", START + 5_000);
    assert_eq!(gone(&call), (None, vec![]));
    let mut early = call.clone();
    early.seen(&["alice"], START + 12_000);
    early.cut_off("bob", START - 9_000);
    let joined_at = early.callee().joined_at;
    assert_eq!(gone(&early), (joined_at, vec![(joined_at.unwrap(), None)]));

    call.seen(&["alice"], START + 40_000);
    call.seen(&BOTH, START + 50_000);
    call.seen(&["alice"], START + 60_000);
    let first = (START + 40_000, Some(START + 50_000));
    // Later than what is known already.
    call.cut_off("bob", START + 61_000);
    let known = (Some(START + 60_000), vec![first, (START + 60_000, None)]);
    assert_eq!(gone(&call), known);
    call.cut_off("bob", START + 39_000);
    let known = (Some(START + 50_000), vec![first, (START + 50_000, None)]);
    assert_eq!(gone(&call), known);
    call.stop(Reason::Hangup, START + 62_000);
    let over = call.clone();
    call.cut_off("bob", START + 45_000);
    assert_eq!(call, over);
}

#[test]
fn a_media_server_that_forgot_the_call_gives_them_the_same_time() {
    let mut call = active();
    call.lost(START + 60_000);
    call.lost(START + 65_000);
    let mut back = call.clone();
    back.seen(&["bob"], START + 70_000);
    assert_eq!(back.lost_at, Some(START + 60_000));
    back.seen(&BOTH, START + 75_000);
    back.tick(START + 200_000);
    assert_eq!((back.state, back.lost_at), (State::Active, None));
    call.tick(START + 90_000);
    assert_eq!(
        (call.state, call.reason),
        (State::Failed, Some(Reason::ServerLost))
    );
}

#[test]
fn only_somebody_who_answered_or_calls_is_in_a_call() {
    assert!(ringing().holds("alice") && !ringing().holds("bob"));
    assert!(active().holds("alice") && active().holds("bob"));
    let mut over = active();
    over.leave("bob", PHONE, START + 9_000).unwrap();
    assert!(!over.holds("alice") && !over.holds("bob"));
}

#[test]
fn a_way_back_in_is_for_the_device_that_is_in_the_call() {
    let mut call = ringing();
    assert_eq!(call.rejoin("alice", HERS), Ok(()));
    assert_eq!(call.rejoin("bob", PHONE), Err(Refusal::NotAnswered));
    let mut call = recorded();
    assert_eq!(call.rejoin("bob", DESKTOP), Err(Refusal::Elsewhere));
    assert_eq!(call.rejoin("bob", PHONE), Ok(()));
    // The app has begun anew, so nobody knows whether it shows the sign.
    call.settle(&READY, START + 10_000);
    assert_eq!(
        transcript(&call),
        (TranscriptState::Waiting, Some(Detail::WaitingForSign))
    );
    assert_eq!(call.windows[0].end, Some((START + 10_000, Pause::Paused)));
    call.sign("bob", PHONE, true, START + 11_000).unwrap();
    call.settle(&READY, START + 11_000);
    assert_eq!(call.windows.len(), 2);
}

#[test]
fn it_is_recorded_once_both_agreed_both_show_it_and_the_recorder_is_there() {
    let mut call = active();
    call.agree("alice", HERS, &ASKED, START + 3_000).unwrap();
    call.settle(&READY, START + 3_000);
    assert_eq!(transcript(&call), (TranscriptState::Off, None));
    assert!(!call.admits_scribe());
    call.agree("bob", PHONE, &ASKED, START + 4_000).unwrap();
    call.settle(&READY, START + 4_000);
    assert_eq!(
        transcript(&call),
        (TranscriptState::Waiting, Some(Detail::WaitingForSign))
    );
    assert!(call.admits_scribe());
    call.sign("alice", HERS, true, START + 5_000).unwrap();
    call.settle(&READY, START + 5_000);
    assert_eq!(transcript(&call).0, TranscriptState::Waiting);
    call.sign("bob", PHONE, true, START + 6_000).unwrap();
    call.settle(&ASKED, START + 6_000);
    assert_eq!(
        transcript(&call),
        (TranscriptState::Waiting, Some(Detail::WaitingForScribe))
    );
    assert!(call.windows.is_empty());
    call.settle(&READY, START + 7_000);
    assert_eq!(transcript(&call), (TranscriptState::Recording, None));
    let open = Window {
        start_ms: START + 7_000,
        end: None,
    };
    assert_eq!(call.windows, [open]);
    let source = Source::Call;
    let yes = Consent::Yes {
        source,
        terms: Terms::CURRENT,
    };
    assert_eq!([call.caller().consent, call.callee().consent], [yes, yes]);
    call.leave("alice", HERS, START + 9_000).unwrap();
    assert_eq!(transcript(&call), (TranscriptState::NoText, None));
    assert_eq!(call.windows[0].end, Some((START + 9_000, Pause::Ended)));
}

#[test]
fn whoever_stops_it_stops_it_at_once_and_may_begin_again() {
    let mut call = recorded();
    call.object("bob", Consent::Withdrawn, START + 9_000)
        .unwrap();
    assert!(!call.admits_scribe());
    call.settle(&READY, START + 9_000);
    assert_eq!(
        transcript(&call),
        (TranscriptState::Off, Some(Detail::Withdrawn))
    );
    assert_eq!(call.windows[0].end, Some((START + 9_000, Pause::Paused)));
    assert!(!call.caller().sign_shown && !call.callee().sign_shown);
    // What was said before is still theirs to hear.
    let mut ended = call.clone();
    ended.leave("bob", PHONE, START + 12_000).unwrap();
    assert_eq!(transcript(&ended), (TranscriptState::NoText, None));
    assert_eq!(ended.windows, call.windows);
    // A yes of the other one does not bring it back.
    call.agree("alice", HERS, &ASKED, START + 10_000).unwrap();
    call.settle(&READY, START + 10_000);
    assert_eq!(
        transcript(&call),
        (TranscriptState::Off, Some(Detail::Withdrawn))
    );
    call.agree("bob", PHONE, &ASKED, START + 11_000).unwrap();
    call.settle(&READY, START + 11_000);
    assert_eq!(
        transcript(&call),
        (TranscriptState::Waiting, Some(Detail::WaitingForSign))
    );
}

#[test]
fn a_no_leaves_the_call_as_it_is() {
    let mut call = active();
    call.object("bob", Consent::No, START + 3_000).unwrap();
    call.agree("alice", HERS, &ASKED, START + 3_000).unwrap();
    call.settle(&READY, START + 4_000);
    assert_eq!(call.state, State::Active);
    assert_eq!(
        transcript(&call),
        (TranscriptState::Off, Some(Detail::Declined))
    );
    call.leave("bob", PHONE, START + 9_000).unwrap();
    assert_eq!(
        transcript(&call),
        (TranscriptState::Off, Some(Detail::Declined))
    );
    assert!(call.windows.is_empty());
}

#[test]
fn what_both_said_beforehand_starts_it_without_a_word() {
    let mut around = READY;
    around.rules = [
        Rule::Agreed(Source::Standing),
        Rule::Agreed(Source::ChatSetting),
    ];
    let mut call = ringing();
    call.settle(&around, START);
    // Nothing is agreed to for a call that nobody has answered.
    assert_eq!(call.caller().consent, Consent::Unasked);
    call.answer("bob", PHONE, START + 1_000).unwrap();
    call.settle(&around, START + 1_000);
    assert_eq!(
        transcript(&call),
        (TranscriptState::Waiting, Some(Detail::WaitingForSign))
    );
    let source = Source::Standing;
    assert_eq!(
        call.caller().consent,
        Consent::Yes {
            source,
            terms: Terms::CURRENT
        }
    );
    let source = Source::ChatSetting;
    assert_eq!(
        call.callee().consent,
        Consent::Yes {
            source,
            terms: Terms::CURRENT
        }
    );
    call.sign("alice", HERS, true, START + 1_500).unwrap();
    call.sign("bob", PHONE, true, START + 1_500).unwrap();
    call.settle(&around, START + 1_500);
    assert_eq!(
        transcript(&call),
        (TranscriptState::Waiting, Some(Detail::WaitingForScribe))
    );
    call.seen(&BOTH, START + 2_000);
    call.settle(&around, START + 2_000);
    assert_eq!(transcript(&call), (TranscriptState::Recording, None));
    // From now on she wants to be asked. That is no yes to this call.
    around.rules[0] = Rule::Ask;
    call.settle(&around, START + 3_000);
    assert_eq!(call.caller().consent, Consent::Unasked);
    assert_eq!(transcript(&call), (TranscriptState::Off, None));
    assert_eq!(call.windows[0].end, Some((START + 3_000, Pause::Paused)));
}

#[test]
fn a_yes_is_only_taken_from_somebody_who_was_told_what_it_is() {
    for (rule, refusal) in [
        (Rule::Unanswered, Refusal::ConsentUnanswered),
        (Rule::Outdated, Refusal::ConsentOutdated),
        (Rule::Never, Refusal::TranscriptionOff),
    ] {
        let mut call = active();
        let around = Around {
            rules: [rule, Rule::Ask],
            ..READY
        };
        assert_eq!(
            call.agree("alice", HERS, &around, START + 3_000),
            Err(refusal)
        );
        assert_eq!(call.agree("bob", PHONE, &around, START + 3_000), Ok(()));
        call.settle(&around, START + 3_000);
        assert_eq!(call.caller().consent, Consent::Unasked);
    }
    let mut call = active();
    let around = Around {
        terms: None,
        ..READY
    };
    let refusal = Err(Refusal::TranscriptionUnavailable);
    assert_eq!(call.agree("alice", HERS, &around, START + 3_000), refusal);
    assert_eq!(
        call.agree("bob", DESKTOP, &ASKED, START + 3_000),
        Err(Refusal::Elsewhere)
    );
}

#[test]
fn saying_never_anywhere_ends_it_in_the_call_too() {
    for (rule, consent) in [
        (Rule::Never, Consent::Withdrawn),
        // Another text, or another place where it happens: they have to be asked again.
        (Rule::Unanswered, Consent::Unasked),
    ] {
        let mut call = recorded();
        let around = Around {
            rules: [Rule::Ask, rule],
            ..READY
        };
        call.settle(&around, START + 9_000);
        assert_eq!(call.callee().consent, consent);
        assert_eq!(call.transcript.state, TranscriptState::Off);
        assert!(!call.admits_scribe());
    }
}

#[test]
fn an_app_that_does_not_show_the_sign_stops_it_and_not_the_call() {
    let mut call = active();
    call.agree("alice", HERS, &ASKED, START + 3_000).unwrap();
    call.agree("bob", PHONE, &ASKED, START + 3_000).unwrap();
    call.settle(&READY, START + 3_000);
    call.sign("alice", HERS, true, START + 4_000).unwrap();
    call.settle(&READY, START + 12_999);
    assert_eq!(
        transcript(&call),
        (TranscriptState::Waiting, Some(Detail::WaitingForSign))
    );
    call.settle(&READY, START + 13_000);
    let off = (TranscriptState::Off, Some(Detail::SignNotShown));
    assert_eq!(transcript(&call), off);
    assert!(!call.admits_scribe());
    call.settle(&READY, START + 14_000);
    assert_eq!((transcript(&call), call.state), (off, State::Active));
    // It shows it after all.
    call.sign("bob", PHONE, true, START + 15_000).unwrap();
    call.settle(&READY, START + 15_000);
    assert_eq!(transcript(&call), (TranscriptState::Recording, None));
    // And one that cannot any more says so.
    call.sign("bob", PHONE, false, START + 16_000).unwrap();
    call.settle(&READY, START + 16_000);
    assert_eq!(transcript(&call), off);
    assert_eq!(call.windows[0].end, Some((START + 16_000, Pause::Paused)));
}

#[test]
fn a_recorder_that_goes_away_leaves_a_gap_from_when_it_was_last_heard() {
    let mut call = recorded();
    let away = Around {
        scribe: Scribe::Away(Some(START + 20_000)),
        ..ASKED
    };
    call.settle(&away, START + 30_000);
    assert_eq!(
        transcript(&call),
        (TranscriptState::Waiting, Some(Detail::WaitingForScribe))
    );
    assert_eq!(
        call.windows[0].end,
        Some((START + 20_000, Pause::TranscriberRestarted))
    );
    call.settle(&READY, START + 33_000);
    assert_eq!(transcript(&call), (TranscriptState::Recording, None));
    assert_eq!(call.windows[1].start_ms, START + 33_000);
}

#[test]
fn a_call_that_was_never_recorded_says_why() {
    let mut call = agreed();
    call.leave("alice", HERS, START + 9_000).unwrap();
    let missing = Some(Detail::Unavailable);
    assert_eq!(transcript(&call), (TranscriptState::Off, missing));
    let mut call = active();
    call.leave("alice", HERS, START + 9_000).unwrap();
    assert_eq!(transcript(&call), (TranscriptState::Off, None));
}

#[test]
fn turning_it_off_for_everybody_ends_it() {
    let mut call = recorded();
    let around = Around {
        terms: None,
        ..READY
    };
    call.settle(&around, START + 9_000);
    assert_eq!(
        transcript(&call),
        (TranscriptState::Off, Some(Detail::Unavailable))
    );
    assert!(!call.admits_scribe());
}

#[test]
fn a_call_that_there_is_no_room_for_goes_on_and_is_not_recorded() {
    for keeps in [Keeps::Begun, Keeps::Nothing] {
        let full = Around { keeps, ..READY };
        let mut call = active();
        for (who, device) in [("alice", HERS), ("bob", PHONE)] {
            call.agree(who, device, &full, START + 3_000).unwrap();
        }
        call.settle(&full, START + 3_000);
        let no_room = (TranscriptState::Off, Some(Detail::NoRoom));
        assert_eq!((transcript(&call), call.state), (no_room, State::Active));
        assert!(!call.admits_scribe());
        call.leave("alice", HERS, START + 9_000).unwrap();
        assert_eq!(transcript(&call), no_room);
    }
}

#[test]
fn a_recording_that_has_to_stop_begins_again_by_itself_with_a_sign() {
    let with = |keeps| Around { keeps, ..READY };
    for (keeps, detail, pause) in [
        (Keeps::Nothing, Detail::NoRoom, Pause::NoRoom),
        (
            Keeps::Broken,
            Detail::Unavailable,
            Pause::TranscriberRestarted,
        ),
    ] {
        let mut call = recorded();
        call.settle(&with(Keeps::Begun), START + 6_000);
        assert_eq!(transcript(&call), (TranscriptState::Recording, None));
        call.settle(&with(keeps), START + 7_000);
        let off = (TranscriptState::Off, Some(detail));
        assert_eq!((transcript(&call), call.state), (off, State::Active));
        assert_eq!(call.windows[0].end, Some((START + 7_000, pause)));
        assert!(!call.admits_scribe());
        call.settle(&with(keeps), START + 60_000);
        assert_eq!(
            (transcript(&call), call.transcript.since),
            (off, START + 7_000)
        );
        call.settle(&READY, START + 61_000);
        let waits = (TranscriptState::Waiting, Some(Detail::WaitingForSign));
        assert_eq!(transcript(&call), waits);
        for (who, device) in [("alice", HERS), ("bob", PHONE)] {
            call.sign(who, device, true, START + 62_000).unwrap();
        }
        call.settle(&READY, START + 62_000);
        assert_eq!(transcript(&call), (TranscriptState::Recording, None));
    }
}

/// Where there is only just enough room, a little more of it comes and goes all the time.
#[test]
fn a_little_room_does_not_begin_again_what_it_ended() {
    let with = |keeps| Around { keeps, ..READY };
    let mut call = recorded();
    call.settle(&with(Keeps::Nothing), START + 7_000);
    call.settle(&with(Keeps::Begun), START + 8_000);
    let no_room = (TranscriptState::Off, Some(Detail::NoRoom));
    assert_eq!(transcript(&call), no_room);
    // An app that took its sign away meanwhile is not what it waits for.
    call.sign("bob", PHONE, false, START + 9_000).unwrap();
    assert_eq!(transcript(&call), no_room);
    call.settle(&READY, START + 10_000);
    let waits = (TranscriptState::Waiting, Some(Detail::WaitingForSign));
    assert_eq!(transcript(&call), waits);
}

#[test]
fn a_stranger_or_somebody_who_left_ends_it() {
    for reason in [Reason::Security, Reason::PersonRemoved] {
        for mut call in [ringing(), connecting(), recorded()] {
            call.stop(reason, START + 9_000);
            assert_eq!((call.state, call.reason), (State::Ended, Some(reason)));
            assert!(call.windows.iter().all(|window| window.end.is_some()));
        }
    }
}
